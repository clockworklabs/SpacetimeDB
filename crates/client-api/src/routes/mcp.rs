use std::time::Duration;

use axum::extract::State;
use axum::response::{ErrorResponse, IntoResponse, Response};
use axum::{Extension, Json};
use http::StatusCode;
use serde::Serialize;
use serde_json::{json, Value};
use spacetimedb::auth::identity::ConnectionAuthCtx;
use spacetimedb::host::{FunctionArgs, ReducerOutcome};
use spacetimedb::identity::Identity;
use spacetimedb::messages::control_db::Database;
use spacetimedb_client_api_messages::http::SqlStmtResult;
use spacetimedb_lib::db::raw_def::v9::RawModuleDefV9;
use spacetimedb_lib::{sats, ProductValue};

use super::database::{
    client_connected_error_to_response, client_disconnected_error_to_response, count_response_egress,
    find_database_leader, find_database_module, find_database_or_404, map_reducer_error, sql_direct, ResolvedDatabase,
    SqlQueryParams,
};
use crate::auth::SpacetimeAuth;
use crate::routes::subscribe::generate_random_connection_id;
use crate::util::NameOrIdentity;
use crate::{log_and_500, Authorization, ControlStateDelegate, NodeDelegate};

const PROTOCOL_VERSION: &str = "2025-06-18";

const JSONRPC_VERSION: &str = "2.0";

const INVALID_REQUEST: i64 = -32600;

const METHOD_NOT_FOUND: i64 = -32601;

const INVALID_PARAMS: i64 = -32602;

const MODULE_WAIT_TIMEOUT: Duration = Duration::from_secs(10);

const MAX_ERROR_BODY_BYTES: usize = 64 * 1024;

/// tool results feed a model's context, so bytes are capped as well as counts
const MAX_RESULT_BYTES: usize = 256 * 1024;

const DEFAULT_ROW_LIMIT: usize = 100;

const MAX_ROW_LIMIT: usize = 1000;

type RpcError = (i64, String);

/// handle MCP JSON-RPC request for the database named in the URL
pub async fn mcp<S>(
    State(ctx): State<S>,
    Extension(ResolvedDatabase(database)): Extension<ResolvedDatabase>,
    Extension(auth): Extension<SpacetimeAuth>,
    Json(request): Json<Value>,
) -> axum::response::Result<Response>
where
    S: ControlStateDelegate + NodeDelegate + Authorization + Clone + 'static,
{
    // the middleware counts this route, so the addressed database is discarded
    let mut discarded = None;

    handle_mcp(&ctx, Some(database), auth, request, &mut discarded).await
}

pub async fn mcp_root<S>(
    State(ctx): State<S>,
    Extension(auth): Extension<SpacetimeAuth>,
    Json(request): Json<Value>,
) -> axum::response::Result<Response>
where
    S: ControlStateDelegate + NodeDelegate + Authorization + Clone + 'static,
{
    let mut addressed = None;
    let response = handle_mcp(&ctx, None, auth, request, &mut addressed).await?;

    // no path middleware can attribute this route, its database is named in the request body
    Ok(match addressed {
        Some(database_identity) => count_response_egress(database_identity, response),
        None => response,
    })
}

async fn handle_mcp<S>(
    ctx: &S,
    scope: Option<Database>,
    auth: SpacetimeAuth,
    request: Value,
    // set to the database a tool addressed, so mcp_root can attribute its egress
    addressed: &mut Option<Identity>,
) -> axum::response::Result<Response>
where
    S: ControlStateDelegate + NodeDelegate + Authorization + Clone + 'static,
{
    // a notification has no id, so it gets no response
    let Some(id) = request.get("id").cloned() else {
        return Ok(StatusCode::ACCEPTED.into_response());
    };

    let Some(method) = request.get("method").and_then(Value::as_str) else {
        return Ok(Json(jsonrpc_error(&id, INVALID_REQUEST, "invalid request: missing method")).into_response());
    };

    let host_wide = scope.is_none();
    let body = match method {
        "initialize" => jsonrpc_result(&id, initialize_result(host_wide)),
        // protocol ping, distinct from the ping tool
        "ping" => jsonrpc_result(&id, json!({})),
        "tools/list" => jsonrpc_result(&id, tools_list(host_wide)),
        "tools/call" => match tools_call(ctx, scope, auth, request.get("params"), addressed).await {
            Ok(result) => jsonrpc_result(&id, result),
            Err((code, message)) => jsonrpc_error(&id, code, message),
        },
        other => jsonrpc_error(&id, METHOD_NOT_FOUND, format!("method not found: {other}")),
    };
    Ok(Json(body).into_response())
}

fn jsonrpc_result(id: &Value, result: Value) -> Value {
    json!({ "jsonrpc": JSONRPC_VERSION, "id": id, "result": result })
}

fn jsonrpc_error(id: &Value, code: i64, message: impl Into<String>) -> Value {
    json!({ "jsonrpc": JSONRPC_VERSION, "id": id, "error": { "code": code, "message": message.into() } })
}

fn initialize_result(host_wide: bool) -> Value {
    let instructions = if host_wide {
        "Tools for the SpacetimeDB databases you can reach on this host. Every data tool takes a \
         `database` argument, either a name or an identity. Use list_databases to see the ones you \
         own, get_schema to see a database's tables and reducers, sql to query data, and call to \
         invoke a reducer. Reducers are the usual way to write, and SQL writes require ownership. \
         Everything runs with your identity, exactly as over the HTTP API."
    } else {
        "Tools for the addressed SpacetimeDB database: ping, get_schema, sql, and call. \
         Use get_schema to see its tables and reducers, sql to query data, and call to \
         invoke a reducer. Reducers are the usual way to write, and SQL writes require \
         ownership. Everything runs with your identity, exactly as over the HTTP API."
    };
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "capabilities": { "tools": {} },
        "serverInfo": { "name": "spacetimedb", "version": env!("CARGO_PKG_VERSION") },
        "instructions": instructions,
    })
}

fn database_property() -> Value {
    json!({ "type": "string", "description": "The name or identity of the target database." })
}

fn input_schema(properties: Value, required: Vec<&str>) -> Value {
    let mut schema = json!({ "type": "object", "properties": properties });
    if !required.is_empty() {
        schema["required"] = json!(required);
    }
    schema
}

fn tools_list(host_wide: bool) -> Value {
    let mut get_schema_properties = json!({});
    let mut sql_properties = json!({
        "sql": { "type": "string", "description": "The SQL statement to execute." },
        "confirmed": { "type": "boolean", "description": "Wait for the read to be durably confirmed." },
        "limit": {
            "type": "integer",
            "minimum": 1,
            "maximum": MAX_ROW_LIMIT,
            "description": format!("Maximum rows to return per statement, default {DEFAULT_ROW_LIMIT}.")
        }
    });
    let mut call_properties = json!({
        "reducer": { "type": "string", "description": "The name of the reducer to invoke." },
        "args": { "type": "array", "description": "A JSON array of arguments to the reducer, in order. Omit or pass [] for none." }
    });
    let mut get_schema_required = vec![];
    let mut sql_required = vec!["sql"];
    let mut call_required = vec!["reducer"];

    if host_wide {
        get_schema_properties["database"] = database_property();
        sql_properties["database"] = database_property();
        call_properties["database"] = database_property();
        get_schema_required.push("database");
        sql_required.insert(0, "database");
        call_required.insert(0, "database");
    }

    let mut tools = vec![];
    if host_wide {
        tools.push(json!({
            "name": "list_databases",
            "description": "List the databases you own on this host, with their identity and names.",
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": { "title": "List databases", "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false }
        }));
    }
    tools.push(json!({
        "name": "ping",
        "description": "Health check that echoes an optional message back.",
        "inputSchema": { "type": "object", "properties": { "message": { "type": "string" } } },
        "annotations": { "title": "Ping", "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false }
    }));
    tools.push(json!({
        "name": "get_schema",
        "description": "Get the schema for the database as JSON, including its typespace, tables, and reducers.",
        "inputSchema": input_schema(get_schema_properties, get_schema_required),
        "annotations": { "title": "Get schema", "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false }
    }));
    tools.push(json!({
        "name": "sql",
        "description": format!("Run a SQL query against the database and return the rows as JSON. \
                                Write queries require ownership of the database. A statement returns at most \
                                limit rows within {} KiB, and a cut off result carries truncated: true \
                                and total_rows.", MAX_RESULT_BYTES / 1024),
        "inputSchema": input_schema(sql_properties, sql_required),
        "annotations": { "title": "Run SQL", "readOnlyHint": false, "destructiveHint": true, "openWorldHint": false }
    }));
    tools.push(json!({
        "name": "call",
        "description": "Invoke a reducer with positional JSON arguments, for example [\"alice\"] or [42]. \
                        The reducer runs with your identity and is the standard way to write.",
        "inputSchema": input_schema(call_properties, call_required),
        "annotations": { "title": "Call reducer", "readOnlyHint": false, "destructiveHint": true, "openWorldHint": false }
    }));

    json!({ "tools": tools })
}

async fn tools_call<S>(
    ctx: &S,
    scope: Option<Database>,
    auth: SpacetimeAuth,
    params: Option<&Value>,
    addressed: &mut Option<Identity>,
) -> Result<Value, RpcError>
where
    S: ControlStateDelegate + NodeDelegate + Authorization + Clone + 'static,
{
    let Some(params) = params else {
        return Err((INVALID_PARAMS, "missing params".to_owned()));
    };
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return Err((INVALID_PARAMS, "missing tool name".to_owned()));
    };
    let arguments = params.get("arguments");

    let outcome: axum::response::Result<String> = match name {
        "ping" => Ok(match arguments.and_then(|a| a.get("message")).and_then(Value::as_str) {
            Some(message) => format!("pong: {message}"),
            None => "pong".to_owned(),
        }),
        // offered only host-wide
        "list_databases" if scope.is_none() => tool_list_databases(ctx, auth.claims.identity).await,
        "get_schema" => tool_get_schema(ctx, target_database(&scope, arguments)?, addressed).await,
        "sql" => {
            let target = target_database(&scope, arguments)?;
            let Some(sql) = arguments.and_then(|a| a.get("sql")).and_then(Value::as_str) else {
                return Err((INVALID_PARAMS, "sql argument must be a string".to_owned()));
            };
            let confirmed = arguments.and_then(|a| a.get("confirmed")).and_then(Value::as_bool);
            let limit = sql_row_limit(arguments)?;
            tool_sql(ctx, target, auth, sql.to_owned(), confirmed, limit, addressed).await
        }
        "call" => {
            let target = target_database(&scope, arguments)?;
            let Some(reducer) = arguments.and_then(|a| a.get("reducer")).and_then(Value::as_str) else {
                return Err((INVALID_PARAMS, "reducer argument must be a string".to_owned()));
            };
            let args_json = reducer_args_json(arguments)?;
            tool_call_reducer(ctx, target, auth, reducer.to_owned(), args_json, addressed).await
        }
        other => return Err((INVALID_PARAMS, format!("unknown tool: {other}"))),
    };

    Ok(match outcome {
        Ok(text) => json!({ "content": [ { "type": "text", "text": text } ], "isError": false }),
        Err(err) => execution_error_to_tool_result(err).await,
    })
}

enum Target {
    Resolved(Database),
    Named(NameOrIdentity),
}

impl Target {
    /// an ErrorResponse here becomes an in-band tool error, an RpcError would be a protocol error
    async fn resolve(
        self,
        ctx: &(impl ControlStateDelegate + ?Sized),
        addressed: &mut Option<Identity>,
    ) -> axum::response::Result<Database> {
        let database = match self {
            Target::Resolved(database) => database,
            Target::Named(name_or_identity) => find_database_or_404(ctx, name_or_identity).await?,
        };
        *addressed = Some(database.database_identity);

        Ok(database)
    }
}

fn target_database(scope: &Option<Database>, arguments: Option<&Value>) -> Result<Target, RpcError> {
    if let Some(database) = scope {
        return Ok(Target::Resolved(database.clone()));
    }
    let Some(database) = arguments.and_then(|a| a.get("database")).and_then(Value::as_str) else {
        return Err((INVALID_PARAMS, "database argument must be a string".to_owned()));
    };
    serde_json::from_value(Value::String(database.to_owned()))
        .map(Target::Named)
        .map_err(|e| (INVALID_PARAMS, format!("invalid database '{database}': {e}")))
}

fn reducer_args_json(arguments: Option<&Value>) -> Result<String, RpcError> {
    match arguments.and_then(|a| a.get("args")) {
        None | Some(Value::Null) => Ok("[]".to_owned()),
        Some(args @ Value::Array(_)) => Ok(args.to_string()),
        Some(_) => Err((INVALID_PARAMS, "args must be a JSON array".to_owned())),
    }
}

fn sql_row_limit(arguments: Option<&Value>) -> Result<usize, RpcError> {
    match arguments.and_then(|a| a.get("limit")) {
        None | Some(Value::Null) => Ok(DEFAULT_ROW_LIMIT),
        Some(limit) => limit
            .as_u64()
            .and_then(|limit| usize::try_from(limit).ok())
            .filter(|limit| (1..=MAX_ROW_LIMIT).contains(limit))
            .ok_or_else(|| {
                (
                    INVALID_PARAMS,
                    format!("limit must be an integer between 1 and {MAX_ROW_LIMIT}"),
                )
            }),
    }
}

async fn execution_error_to_tool_result(err: ErrorResponse) -> Value {
    let response = Err::<(), ErrorResponse>(err).into_response();
    let status = response.status();
    let text = axum::body::to_bytes(response.into_body(), MAX_ERROR_BODY_BYTES)
        .await
        .ok()
        .map(|bytes| String::from_utf8_lossy(&bytes).trim().to_owned())
        .filter(|body| !body.is_empty())
        .unwrap_or_else(|| format!("request failed with HTTP {status}"));
    json!({ "content": [ { "type": "text", "text": text } ], "isError": true })
}

fn owned_by(databases: Vec<Database>, caller: Identity) -> Vec<Database> {
    databases
        .into_iter()
        .filter(|database| database.owner_identity == caller)
        .collect()
}

/// list only caller own databases
async fn tool_list_databases<S>(ctx: &S, caller: Identity) -> axum::response::Result<String>
where
    S: ControlStateDelegate,
{
    let owned = owned_by(ctx.get_databases().await.map_err(log_and_500)?, caller);

    let mut databases = Vec::new();
    for database in owned {
        let names = ctx
            .reverse_lookup(&database.database_identity)
            .await
            .map_err(log_and_500)?;
        databases.push(json!({
            "identity": database.database_identity.to_hex().to_string(),
            "names": names.iter().map(ToString::to_string).collect::<Vec<_>>(),
        }));
    }
    serde_json::to_string(&json!({ "databases": databases })).map_err(log_and_500)
}

async fn tool_get_schema<S>(ctx: &S, target: Target, addressed: &mut Option<Identity>) -> axum::response::Result<String>
where
    S: ControlStateDelegate + NodeDelegate,
{
    let database = target.resolve(ctx, addressed).await?;
    let leader = find_database_leader(ctx, &database).await?;
    let module = leader.wait_for_module(MODULE_WAIT_TIMEOUT).await.map_err(log_and_500)?;
    let raw = RawModuleDefV9::from(module.info.module_def.as_ref().clone());
    let json = serde_json::to_string(&sats::serde::SerdeWrapper(raw)).map_err(log_and_500)?;
    Ok(json)
}

async fn tool_sql<S>(
    ctx: &S,
    target: Target,
    auth: SpacetimeAuth,
    sql: String,
    confirmed: Option<bool>,
    limit: usize,
    addressed: &mut Option<Identity>,
) -> axum::response::Result<String>
where
    S: ControlStateDelegate + NodeDelegate + Authorization + Clone + 'static,
{
    let caller_identity = auth.claims.identity;
    let caller_auth: ConnectionAuthCtx = auth.into();
    let database = target.resolve(ctx, addressed).await?;
    let results = sql_direct(
        ctx.clone(),
        database,
        SqlQueryParams { confirmed },
        caller_identity,
        caller_auth,
        sql,
    )
    .await?;
    sql_results_json(results, limit)
}

fn sql_results_json(results: Vec<SqlStmtResult<ProductValue>>, limit: usize) -> axum::response::Result<String> {
    let statements = results
        .into_iter()
        .map(|mut result| {
            let total_rows = result.rows.len();
            result.rows.truncate(limit);
            result.rows.truncate(rows_within_budget(&result.rows)?);
            let truncated = result.rows.len() < total_rows;
            Ok(CappedStmtResult {
                result,
                truncated,
                total_rows: truncated.then_some(total_rows),
            })
        })
        .collect::<axum::response::Result<Vec<_>>>()?;
    serde_json::to_string(&statements).map_err(log_and_500)
}

fn rows_within_budget(rows: &[ProductValue]) -> axum::response::Result<usize> {
    let mut bytes = 0;
    for (count, row) in rows.iter().enumerate() {
        bytes += serde_json::to_string(row).map_err(log_and_500)?.len();
        if bytes > MAX_RESULT_BYTES {
            return Ok(count);
        }
    }
    Ok(rows.len())
}

/// serialized directly because serde_json::Value cannot hold u128 columns
#[derive(Serialize)]
struct CappedStmtResult {
    #[serde(flatten)]
    result: SqlStmtResult<ProductValue>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    total_rows: Option<usize>,
}

async fn tool_call_reducer<S>(
    ctx: &S,
    target: Target,
    auth: SpacetimeAuth,
    reducer: String,
    args_json: String,
    addressed: &mut Option<Identity>,
) -> axum::response::Result<String>
where
    S: ControlStateDelegate + NodeDelegate + Authorization + Clone + 'static,
{
    let caller_identity = auth.claims.identity;
    let caller_auth: ConnectionAuthCtx = auth.into();
    let database = target.resolve(ctx, addressed).await?;
    let module = find_database_module(ctx, &database).await?;

    let connection_id = generate_random_connection_id();
    module
        .call_identity_connected(caller_auth, connection_id)
        .await
        .map_err(client_connected_error_to_response)?;
    let outcome = module
        .call_reducer(
            caller_identity,
            Some(connection_id),
            None,
            None,
            None,
            &reducer,
            FunctionArgs::Json(args_json.into()),
        )
        .await;
    module
        .call_identity_disconnected(caller_identity, connection_id)
        .await
        .map_err(client_disconnected_error_to_response)?;

    let result = outcome.map_err(|e| map_reducer_error(e, &reducer))?;
    reducer_outcome_text(&reducer, result.outcome)
}

fn reducer_outcome_text(reducer: &str, outcome: ReducerOutcome) -> axum::response::Result<String> {
    let failed = outcome.is_err();
    let text = match outcome {
        ReducerOutcome::Committed => format!("reducer '{reducer}' committed"),
        ReducerOutcome::Failed(err) => format!("reducer '{reducer}' failed: {err}"),
        ReducerOutcome::BudgetExceeded => format!("reducer '{reducer}' exceeded the energy budget"),
    };
    if failed {
        Err((StatusCode::INTERNAL_SERVER_ERROR, text).into())
    } else {
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initialize_advertises_tools_and_identity() {
        for host_wide in [false, true] {
            let info = initialize_result(host_wide);
            assert_eq!(info["serverInfo"]["name"], "spacetimedb");
            assert_eq!(info["protocolVersion"], PROTOCOL_VERSION);
            assert!(info["capabilities"]["tools"].is_object());
            assert!(info["instructions"].as_str().unwrap().contains("SpacetimeDB"));
        }

        let host_wide = initialize_result(true);
        assert!(host_wide["instructions"].as_str().unwrap().contains("database"));
    }

    #[test]
    fn tools_list_exposes_the_expected_tools() {
        let listed = tools_list(false);
        let names: Vec<&str> = listed["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["ping", "get_schema", "sql", "call"]);

        let sql_tool = listed["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "sql")
            .unwrap();
        assert_eq!(sql_tool["inputSchema"]["required"], json!(["sql"]));

        let call_tool = listed["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "call")
            .unwrap();
        assert_eq!(call_tool["inputSchema"]["required"], json!(["reducer"]));

        assert_eq!(sql_tool["annotations"]["readOnlyHint"], false);
        assert_eq!(call_tool["annotations"]["readOnlyHint"], false);
        assert_eq!(sql_tool["inputSchema"]["properties"]["limit"]["maximum"], MAX_ROW_LIMIT);

        // every tool carries human readable title so MCP clients can label it
        let every_tool = [tools_list(false), tools_list(true)];
        for tool in every_tool.iter().flat_map(|listed| listed["tools"].as_array().unwrap()) {
            let annotations = &tool["annotations"];
            assert!(
                annotations["title"].as_str().is_some(),
                "tool {} is missing annotations.title",
                tool["name"]
            );
            for hint in ["readOnlyHint", "destructiveHint", "openWorldHint"] {
                assert!(
                    annotations[hint].is_boolean(),
                    "tool {} is missing annotations.{hint}",
                    tool["name"]
                );
            }
            assert_eq!(
                annotations["openWorldHint"], false,
                "tool {} must set openWorldHint to false",
                tool["name"]
            );
            // read only tool cannot be destructive
            if annotations["readOnlyHint"] == true {
                assert_eq!(
                    annotations["destructiveHint"], false,
                    "read-only tool {} must set destructiveHint to false",
                    tool["name"]
                );
            }
        }
    }

    #[test]
    fn host_wide_tools_take_a_database_argument() {
        let listed = tools_list(true);
        let tools = listed["tools"].as_array().unwrap().clone();
        let names: Vec<&str> = tools.iter().map(|tool| tool["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["list_databases", "ping", "get_schema", "sql", "call"]);

        let tool = |name: &str| tools.iter().find(|tool| tool["name"] == name).unwrap().clone();

        for name in ["get_schema", "sql", "call"] {
            let schema = tool(name)["inputSchema"].clone();
            assert!(
                schema["properties"]["database"].is_object(),
                "{name} is missing the database property"
            );
            let required = schema["required"].as_array().unwrap();
            assert!(
                required.iter().any(|arg| arg == "database"),
                "{name} does not require database"
            );
        }
        assert_eq!(tool("sql")["inputSchema"]["required"], json!(["database", "sql"]));
        assert_eq!(tool("call")["inputSchema"]["required"], json!(["database", "reducer"]));

        assert!(tool("ping")["inputSchema"]["properties"]["database"].is_null());
        assert!(tool("list_databases")["inputSchema"]["properties"]["database"].is_null());

        for tool in &tools {
            assert!(tool["annotations"]["title"].as_str().is_some());
        }
    }

    #[test]
    fn scoped_tools_omit_the_database_argument_and_list_tool() {
        let listed = tools_list(false);
        for tool in listed["tools"].as_array().unwrap() {
            assert_ne!(tool["name"], "list_databases");
            assert!(tool["inputSchema"]["properties"]["database"].is_null());
        }

        let get_schema = listed["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "get_schema")
            .unwrap()
            .clone();
        assert!(get_schema["inputSchema"]["required"].is_null());
    }

    fn test_database() -> Database {
        use spacetimedb::messages::control_db::HostType;
        use spacetimedb_lib::Hash;

        Database {
            id: 1,
            database_identity: Identity::from_byte_array([7; 32]),
            owner_identity: Identity::from_byte_array([8; 32]),
            host_type: HostType::Wasm,
            initial_program: Hash::ZERO,
            bootstrap_generation: 0,
        }
    }

    #[test]
    fn target_database_prefers_the_url_scope_then_the_argument() {
        let scoped = test_database();

        let scope = Some(scoped.clone());
        let target = target_database(&scope, Some(&json!({ "database": "other" }))).unwrap();
        match target {
            Target::Resolved(database) => assert_eq!(database.database_identity, scoped.database_identity),
            Target::Named(_) => panic!("expected the database the middleware already resolved"),
        }

        let target = target_database(&None, Some(&json!({ "database": "mydb" }))).unwrap();
        match target {
            Target::Named(NameOrIdentity::Name(name)) => assert_eq!(name.as_ref(), "mydb"),
            _ => panic!("expected a name"),
        }

        let target = target_database(&None, Some(&json!({ "database": "0".repeat(64) }))).unwrap();
        assert!(matches!(target, Target::Named(NameOrIdentity::Identity(_))));

        assert!(target_database(&None, None).is_err());
        assert!(target_database(&None, Some(&json!({}))).is_err());
        assert!(target_database(&None, Some(&json!({ "database": 42 }))).is_err());
    }

    #[test]
    fn reducer_failures_report_as_errors() {
        assert!(reducer_outcome_text("add", ReducerOutcome::Committed).is_ok());
        assert!(reducer_outcome_text("add", ReducerOutcome::Failed(Box::new("boom".into()))).is_err());
        assert!(reducer_outcome_text("add", ReducerOutcome::BudgetExceeded).is_err());

        let committed = reducer_outcome_text("add", ReducerOutcome::Committed).unwrap();
        assert!(committed.contains("add") && committed.contains("committed"));
    }

    #[tokio::test]
    async fn failed_reducer_surfaces_in_band_with_message() {
        let err = reducer_outcome_text("add", ReducerOutcome::Failed(Box::new("boom".into()))).unwrap_err();
        let result = execution_error_to_tool_result(err).await;
        assert_eq!(result["isError"], true);
        assert!(result["content"][0]["text"].as_str().unwrap().contains("boom"));
    }

    #[tokio::test]
    async fn execution_errors_become_in_band_tool_results() {
        let err: ErrorResponse = (StatusCode::NOT_FOUND, "no such database").into();
        let result = execution_error_to_tool_result(err).await;
        assert_eq!(result["isError"], true);
        assert_eq!(result["content"][0]["type"], "text");
        assert!(result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("no such database"));
    }

    #[test]
    fn jsonrpc_envelopes_are_well_formed() {
        let id = json!(7);

        let ok = jsonrpc_result(&id, json!({ "x": 1 }));
        assert_eq!(ok["jsonrpc"], "2.0");
        assert_eq!(ok["id"], 7);
        assert_eq!(ok["result"]["x"], 1);

        let err = jsonrpc_error(&id, -32602, "bad");
        assert_eq!(err["jsonrpc"], "2.0");
        assert_eq!(err["id"], 7);
        assert_eq!(err["error"]["code"], -32602);
        assert_eq!(err["error"]["message"], "bad");
    }

    #[test]
    fn reducer_args_json_normalizes_and_rejects() {
        assert_eq!(reducer_args_json(None).unwrap(), "[]");
        assert_eq!(reducer_args_json(Some(&json!({}))).unwrap(), "[]");
        assert_eq!(reducer_args_json(Some(&json!({ "args": null }))).unwrap(), "[]");
        assert_eq!(
            reducer_args_json(Some(&json!({ "args": ["alice", 42] }))).unwrap(),
            "[\"alice\",42]"
        );
        assert!(reducer_args_json(Some(&json!({ "args": "nope" }))).is_err());
        assert!(reducer_args_json(Some(&json!({ "args": {} }))).is_err());
    }

    #[test]
    fn sql_row_limit_defaults_and_bounds() {
        assert_eq!(sql_row_limit(None).unwrap(), DEFAULT_ROW_LIMIT);
        assert_eq!(
            sql_row_limit(Some(&json!({ "sql": "SELECT 1" }))).unwrap(),
            DEFAULT_ROW_LIMIT
        );
        assert_eq!(
            sql_row_limit(Some(&json!({ "limit": null }))).unwrap(),
            DEFAULT_ROW_LIMIT
        );
        assert_eq!(sql_row_limit(Some(&json!({ "limit": 1 }))).unwrap(), 1);
        assert_eq!(
            sql_row_limit(Some(&json!({ "limit": MAX_ROW_LIMIT }))).unwrap(),
            MAX_ROW_LIMIT
        );

        for invalid in [json!(0), json!(MAX_ROW_LIMIT + 1), json!(-5), json!(2.5), json!("10")] {
            let (code, message) = sql_row_limit(Some(&json!({ "limit": invalid }))).unwrap_err();
            assert_eq!(code, INVALID_PARAMS, "limit {invalid} must be rejected");
            assert!(message.contains(&MAX_ROW_LIMIT.to_string()));
        }
    }

    #[test]
    fn sql_results_are_capped_per_statement() {
        use spacetimedb_lib::{AlgebraicValue, ProductType};

        let statement = |rows: usize| SqlStmtResult {
            schema: ProductType::from([("n", spacetimedb_lib::AlgebraicType::U64)]),
            rows: (0..rows)
                .map(|n| ProductValue::from_iter([AlgebraicValue::U64(n as u64)]))
                .collect(),
            total_duration_micros: 0,
            stats: Default::default(),
        };

        let json: Value =
            serde_json::from_str(&sql_results_json(vec![statement(5), statement(2)], 3).unwrap()).unwrap();
        let statements = json.as_array().unwrap();
        assert_eq!(statements.len(), 2);

        let capped = &statements[0];
        assert_eq!(capped["rows"].as_array().unwrap().len(), 3);
        assert_eq!(capped["truncated"], true);
        assert_eq!(capped["total_rows"], 5);

        let whole = &statements[1];
        assert_eq!(whole["rows"].as_array().unwrap().len(), 2);
        assert!(
            whole.get("truncated").is_none(),
            "an uncapped statement must not claim truncation"
        );
        assert!(whole.get("total_rows").is_none());
        assert!(whole["schema"].is_object() && whole["stats"].is_object());

        let exact: Value = serde_json::from_str(&sql_results_json(vec![statement(3)], 3).unwrap()).unwrap();
        assert!(
            exact[0].get("truncated").is_none(),
            "a result that fits exactly is not truncated"
        );

        let wide = SqlStmtResult {
            schema: ProductType::from([("id", spacetimedb_lib::AlgebraicType::U128)]),
            rows: vec![ProductValue::from_iter([AlgebraicValue::U128(u128::MAX.into())])],
            total_duration_micros: 0,
            stats: Default::default(),
        };
        let json = sql_results_json(vec![wide], 3).unwrap();
        assert!(
            json.contains(&u128::MAX.to_string()),
            "a u128 column must survive the cap: {json}"
        );
    }

    #[test]
    fn sql_results_are_capped_by_size() {
        use spacetimedb_lib::{AlgebraicValue, ProductType};

        let label = "x".repeat(100 * 1024);
        let wide = SqlStmtResult {
            schema: ProductType::from([("label", spacetimedb_lib::AlgebraicType::String)]),
            rows: (0..5)
                .map(|_| ProductValue::from_iter([AlgebraicValue::String(label.as_str().into())]))
                .collect(),
            total_duration_micros: 0,
            stats: Default::default(),
        };

        let json: Value = serde_json::from_str(&sql_results_json(vec![wide], 10).unwrap()).unwrap();
        let capped = &json[0];
        assert_eq!(
            capped["rows"].as_array().unwrap().len(),
            2,
            "two 100 KiB rows fit the budget"
        );
        assert_eq!(capped["truncated"], true);
        assert_eq!(capped["total_rows"], 5);
    }

    #[test]
    fn list_databases_shows_only_the_callers_own() {
        use spacetimedb::messages::control_db::HostType;
        use spacetimedb_lib::Hash;

        let caller = Identity::from_hex("11".repeat(32)).unwrap();
        let other = Identity::from_hex("22".repeat(32)).unwrap();
        let database = |owner, id| Database {
            id,
            database_identity: Default::default(),
            owner_identity: owner,
            host_type: HostType::Wasm,
            initial_program: Hash::ZERO,
            bootstrap_generation: 0,
        };

        let owned = owned_by(
            vec![database(caller, 1), database(other, 2), database(caller, 3)],
            caller,
        );
        let ids: Vec<u64> = owned.iter().map(|database| database.id).collect();
        assert_eq!(ids, [1, 3], "a listing must never include another owner's database");

        assert!(owned_by(vec![database(other, 2)], caller).is_empty());
    }
}
