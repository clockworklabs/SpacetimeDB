use std::time::Duration;

use axum::extract::State;
use axum::response::{ErrorResponse, IntoResponse, Response};
use axum::{Extension, Json};
use http::StatusCode;
use serde::Deserialize;
use serde_json::{json, Value};
use spacetimedb::auth::identity::ConnectionAuthCtx;
use spacetimedb::host::{FunctionArgs, ReducerOutcome};
use spacetimedb::identity::Identity;
use spacetimedb::messages::control_db::Database;
use spacetimedb_lib::db::raw_def::v10::{
    RawHttpRouteDefV10, RawModuleDefV10, RawProcedureDefV10, RawReducerDefV10, RawTableDefV10, RawTypeDefV10,
    RawViewDefV10,
};
use spacetimedb_lib::environment::EnvironmentDeclaration;
use spacetimedb_lib::sats;
use spacetimedb_schema::auto_migrate::PrettyPrintStyle;
use spacetimedb_schema::def::{HttpRouteDef, ModuleDef};
use spacetimedb_schema::describe::{
    all_named_types, describe_env_var, describe_env_vars, describe_http_route, describe_http_routes, describe_module,
    describe_procedure, describe_procedures, describe_reducer, describe_reducers, describe_table, describe_tables,
    describe_type, describe_types, describe_view, describe_views, sorted_procedures, sorted_reducers, sorted_tables,
    sorted_types, sorted_views,
};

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
    let mut get_schema_properties = json!({
        "kind": {
            "type": "string",
            "enum": ["tables", "views", "reducers", "procedures", "routes", "env", "types"],
            "description": "Describe only this kind of entity. A route is named by its path and an environment variable by its key."
        },
        "name": { "type": "string", "description": "With kind, describe only the entity with this name." },
        "json": { "type": "boolean", "description": "Return the raw module definition instead of the describe listing." }
    });
    let mut sql_properties = json!({
        "sql": { "type": "string", "description": "The SQL statement to execute." },
        "confirmed": { "type": "boolean", "description": "Wait for the read to be durably confirmed." }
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
        "description": "Describe the database like `spacetime describe`: tables, views, reducers, procedures, routes, \
                        environment variables and types with resolved type names. Pass kind, or kind and name, for \
                        part of it. Functions tagged [private] are callable only by the owner and lifecycle reducers \
                        are not callable.",
        "inputSchema": input_schema(get_schema_properties, get_schema_required),
        "annotations": { "title": "Get schema", "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false }
    }));
    tools.push(json!({
        "name": "sql",
        "description": "Run a SQL query against the database and return the rows as JSON. \
                        Write queries require ownership of the database.",
        "inputSchema": input_schema(sql_properties, sql_required),
        "annotations": { "title": "Run SQL", "readOnlyHint": false, "destructiveHint": true, "openWorldHint": false }
    }));
    tools.push(json!({
        "name": "call",
        "description": "Invoke a reducer with positional JSON arguments, for example [\"alice\"] or [42]. \
                        The reducer runs with your identity and is the standard way to write. Procedures \
                        cannot be invoked this way.",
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
    let arguments = tool_arguments(params);

    let outcome: axum::response::Result<String> = match name {
        "ping" => Ok(match arguments.and_then(|a| a.get("message")).and_then(Value::as_str) {
            Some(message) => format!("pong: {message}"),
            None => "pong".to_owned(),
        }),
        // offered only host-wide
        "list_databases" if scope.is_none() => tool_list_databases(ctx, auth.claims.identity).await,
        "get_schema" => {
            let target = target_database(&scope, arguments)?;
            let selection = schema_arguments(arguments)?;
            tool_get_schema(ctx, target, selection, addressed).await
        }
        "sql" => {
            let target = target_database(&scope, arguments)?;
            let Some(sql) = arguments.and_then(|a| a.get("sql")).and_then(Value::as_str) else {
                return Err((INVALID_PARAMS, "sql argument must be a string".to_owned()));
            };
            let confirmed = arguments.and_then(|a| a.get("confirmed")).and_then(Value::as_bool);
            tool_sql(ctx, target, auth, sql.to_owned(), confirmed, addressed).await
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

/// some clients send arguments: null for no arguments
fn tool_arguments(params: &Value) -> Option<&Value> {
    params.get("arguments").filter(|arguments| !arguments.is_null())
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

/// the kinds spacetime describe accepts, singular or plural
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum SchemaKind {
    #[serde(alias = "table")]
    Tables,
    #[serde(alias = "view")]
    Views,
    #[serde(alias = "reducer")]
    Reducers,
    #[serde(alias = "procedure")]
    Procedures,
    #[serde(alias = "route")]
    Routes,
    #[serde(alias = "environment")]
    Env,
    #[serde(alias = "type")]
    Types,
}

#[derive(Debug, Default, Deserialize)]
struct SchemaArguments {
    kind: Option<SchemaKind>,
    name: Option<String>,
    json: Option<bool>,
}

fn schema_arguments(arguments: Option<&Value>) -> Result<SchemaArguments, RpcError> {
    let Some(arguments) = arguments else {
        return Ok(SchemaArguments::default());
    };
    let selection = SchemaArguments::deserialize(arguments)
        .map_err(|e| (INVALID_PARAMS, format!("invalid get_schema arguments: {e}")))?;

    if selection.name.is_some() && selection.kind.is_none() {
        return Err((INVALID_PARAMS, "name requires kind".to_owned()));
    }

    Ok(selection)
}

fn sats_json<T: sats::Serialize>(value: &T) -> axum::response::Result<String> {
    serde_json::to_string(sats::serde::SerdeWrapper::from_ref(value)).map_err(log_and_500)
}

fn no_such(kind: &str, name: &str) -> ErrorResponse {
    (StatusCode::NOT_FOUND, format!("no such {kind}: {name}")).into()
}

async fn tool_get_schema<S>(
    ctx: &S,
    target: Target,
    selection: SchemaArguments,
    addressed: &mut Option<Identity>,
) -> axum::response::Result<String>
where
    S: ControlStateDelegate + NodeDelegate,
{
    let database = target.resolve(ctx, addressed).await?;
    let leader = find_database_leader(ctx, &database).await?;
    let module = leader.wait_for_module(MODULE_WAIT_TIMEOUT).await.map_err(log_and_500)?;
    describe_schema(&module.info.module_def, selection)
}

/// same output as spacetime describe
fn describe_schema(def: &ModuleDef, selection: SchemaArguments) -> axum::response::Result<String> {
    let SchemaArguments { kind, name, json } = selection;
    let json = json.unwrap_or(false);
    let style = PrettyPrintStyle::NoColor;

    Ok(match (kind, name) {
        (None, _) if json => sats_json(&RawModuleDefV10::from(def.clone()))?,
        (None, _) => describe_module(def, style),
        (Some(SchemaKind::Tables), None) if json => {
            let tables: Vec<RawTableDefV10> = sorted_tables(def)
                .into_iter()
                .map(|(_, _, table)| table.clone().into())
                .collect();
            sats_json(&tables)?
        }
        (Some(SchemaKind::Tables), None) => describe_tables(def, style),
        (Some(SchemaKind::Tables), Some(name)) => {
            let (prefix, owning, table) = def
                .all_tables_with_prefix()
                .into_iter()
                .find(|(prefix, _, table)| format!("{prefix}{}", table.name) == name)
                .ok_or_else(|| no_such("table", &name))?;
            if json {
                sats_json(&RawTableDefV10::from(table.clone()))?
            } else {
                describe_table(&prefix, owning, table, style)
            }
        }
        (Some(SchemaKind::Views), None) if json => {
            let views: Vec<RawViewDefV10> = sorted_views(def)
                .into_iter()
                .map(|(_, _, view)| view.clone().into())
                .collect();
            sats_json(&views)?
        }
        (Some(SchemaKind::Views), None) => describe_views(def, style),
        (Some(SchemaKind::Views), Some(name)) => {
            let (prefix, owning, view) = def
                .all_views_with_prefix()
                .into_iter()
                .find(|(prefix, _, view)| format!("{prefix}{}", view.name) == name)
                .ok_or_else(|| no_such("view", &name))?;
            if json {
                sats_json(&RawViewDefV10::from(view.clone()))?
            } else {
                describe_view(&prefix, owning, view, style)
            }
        }
        (Some(SchemaKind::Reducers), None) if json => {
            let reducers: Vec<RawReducerDefV10> = sorted_reducers(def)
                .into_iter()
                .map(|(_, _, reducer)| reducer.clone().into())
                .collect();
            sats_json(&reducers)?
        }
        (Some(SchemaKind::Reducers), None) => describe_reducers(def, style),
        (Some(SchemaKind::Reducers), Some(name)) => {
            let (_, reducer, owning) = def
                .reducer_by_name_with_module(&name)
                .ok_or_else(|| no_such("reducer", &name))?;
            if json {
                sats_json(&RawReducerDefV10::from(reducer.clone()))?
            } else {
                describe_reducer(owning, reducer, style)
            }
        }
        (Some(SchemaKind::Procedures), None) if json => {
            let procedures: Vec<RawProcedureDefV10> = sorted_procedures(def)
                .into_iter()
                .map(|(_, _, procedure)| procedure.clone().into())
                .collect();
            sats_json(&procedures)?
        }
        (Some(SchemaKind::Procedures), None) => describe_procedures(def, style),
        (Some(SchemaKind::Procedures), Some(name)) => {
            let (prefix, owning, procedure) = def
                .all_procedures_with_prefix()
                .into_iter()
                .find(|(prefix, _, procedure)| format!("{prefix}{}", procedure.name) == name)
                .ok_or_else(|| no_such("procedure", &name))?;
            if json {
                sats_json(&RawProcedureDefV10::from(procedure.clone()))?
            } else {
                describe_procedure(&prefix, owning, procedure, style)
            }
        }
        (Some(SchemaKind::Routes), None) if json => {
            let routes: Vec<RawHttpRouteDefV10> = def.http_routes().iter().cloned().map(Into::into).collect();
            sats_json(&routes)?
        }
        (Some(SchemaKind::Routes), None) => describe_http_routes(def, style),
        (Some(SchemaKind::Routes), Some(path)) => {
            // a path can have one route per method, so several can match
            let routes: Vec<&HttpRouteDef> = def.http_routes().iter().filter(|route| *route.path == *path).collect();
            if routes.is_empty() {
                return Err(no_such("route", &path));
            }
            if json {
                let routes: Vec<RawHttpRouteDefV10> = routes.into_iter().cloned().map(Into::into).collect();
                sats_json(&routes)?
            } else {
                routes
                    .into_iter()
                    .map(|route| describe_http_route(route, style))
                    .collect()
            }
        }
        (Some(SchemaKind::Env), None) if json => {
            let declarations: Vec<&EnvironmentDeclaration> = def.environment().declarations().collect();
            sats_json(&declarations)?
        }
        (Some(SchemaKind::Env), None) => describe_env_vars(def, style),
        (Some(SchemaKind::Env), Some(key)) => {
            let declaration = def
                .environment()
                .get(&key)
                .ok_or_else(|| no_such("environment variable", &key))?;
            if json {
                sats_json(declaration)?
            } else {
                describe_env_var(declaration, style)
            }
        }
        (Some(SchemaKind::Types), None) if json => {
            let types: Vec<RawTypeDefV10> = sorted_types(def)
                .into_iter()
                .map(|named| named.def.clone().into())
                .collect();
            sats_json(&types)?
        }
        (Some(SchemaKind::Types), None) => describe_types(def, style),
        (Some(SchemaKind::Types), Some(name)) => {
            // row types are not listed but can be looked up
            let named = all_named_types(def)
                .into_iter()
                .find(|named| named.qualified == name)
                .ok_or_else(|| no_such("type", &name))?;
            if json {
                sats_json(&RawTypeDefV10::from(named.def.clone()))?
            } else {
                describe_type(&named, style)
            }
        }
    })
}

async fn tool_sql<S>(
    ctx: &S,
    target: Target,
    auth: SpacetimeAuth,
    sql: String,
    confirmed: Option<bool>,
    addressed: &mut Option<Identity>,
) -> axum::response::Result<String>
where
    S: ControlStateDelegate + NodeDelegate + Authorization + Clone + 'static,
{
    let caller_identity = auth.claims.identity;
    let caller_auth: ConnectionAuthCtx = auth.into();
    let database = target.resolve(ctx, addressed).await?;
    let rows = sql_direct(
        ctx.clone(),
        database,
        SqlQueryParams { confirmed },
        caller_identity,
        caller_auth,
        sql,
    )
    .await?;
    let json = serde_json::to_string(&rows).map_err(log_and_500)?;
    Ok(json)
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

        let get_schema = listed["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "get_schema")
            .unwrap();
        assert_eq!(
            get_schema["inputSchema"]["properties"]["kind"]["enum"],
            json!(["tables", "views", "reducers", "procedures", "routes", "env", "types"])
        );
        assert_eq!(get_schema["inputSchema"]["properties"]["json"]["type"], "boolean");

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
    fn schema_arguments_follow_spacetime_describe() {
        let selection = schema_arguments(None).unwrap();
        assert!(selection.kind.is_none() && selection.name.is_none() && selection.json.is_none());

        let selection = schema_arguments(Some(&json!({ "database": "mydb" }))).unwrap();
        assert!(selection.kind.is_none());

        let selection = schema_arguments(Some(&json!({ "kind": "reducers", "name": "add", "json": true }))).unwrap();
        assert_eq!(selection.kind, Some(SchemaKind::Reducers));
        assert_eq!(selection.name.as_deref(), Some("add"));
        assert_eq!(selection.json, Some(true));

        for (kind, expected) in [
            ("table", SchemaKind::Tables),
            ("view", SchemaKind::Views),
            ("reducer", SchemaKind::Reducers),
            ("procedure", SchemaKind::Procedures),
            ("routes", SchemaKind::Routes),
            ("route", SchemaKind::Routes),
            ("env", SchemaKind::Env),
            ("environment", SchemaKind::Env),
            ("type", SchemaKind::Types),
        ] {
            let selection = schema_arguments(Some(&json!({ "kind": kind }))).unwrap();
            assert_eq!(selection.kind, Some(expected), "{kind} is a describe kind");
        }

        let selection = schema_arguments(Some(&json!({ "kind": null, "name": null }))).unwrap();
        assert!(selection.kind.is_none() && selection.name.is_none());

        let params = json!({ "name": "get_schema", "arguments": null });
        assert!(schema_arguments(tool_arguments(&params)).unwrap().kind.is_none());
        let params = json!({ "name": "get_schema", "arguments": { "kind": "tables" } });
        assert_eq!(
            schema_arguments(tool_arguments(&params)).unwrap().kind,
            Some(SchemaKind::Tables)
        );

        let (code, message) = schema_arguments(Some(&json!({ "kind": "columns" }))).unwrap_err();
        assert_eq!(code, INVALID_PARAMS);
        assert!(message.contains("tables"), "the error must list the kinds: {message}");

        let (code, _) = schema_arguments(Some(&json!({ "name": "player" }))).unwrap_err();
        assert_eq!(code, INVALID_PARAMS);

        let (code, _) = schema_arguments(Some(&json!({ "kind": "tables", "name": 7 }))).unwrap_err();
        assert_eq!(code, INVALID_PARAMS);
    }

    fn test_module_def() -> ModuleDef {
        use spacetimedb_lib::db::raw_def::v10::{
            MethodOrAny, RawEnvVarTypeV10, RawEnvironmentDeclarationV10, RawModuleDefV10Builder,
        };
        use spacetimedb_lib::db::raw_def::v9::{Lifecycle, TableAccess};
        use spacetimedb_lib::http::Method;
        use spacetimedb_lib::{AlgebraicType, ProductType};

        let mut builder = RawModuleDefV10Builder::new();
        builder
            .build_table_with_new_type(
                "player",
                ProductType::from([("id", AlgebraicType::U64), ("name", AlgebraicType::String)]),
                true,
            )
            .with_access(TableAccess::Public)
            .finish();
        builder.add_reducer("add_player", ProductType::from([("name", AlgebraicType::String)]));
        builder.add_lifecycle_reducer(Lifecycle::Init, "init", ProductType::unit());
        builder.add_procedure("count_players", ProductType::unit(), AlgebraicType::U64);
        builder.add_http_handler("hello");
        builder.add_http_route("hello", MethodOrAny::Method(Method::Get), "/hello");
        builder.add_environment(vec![RawEnvironmentDeclarationV10 {
            name: "API_KEY".into(),
            ty: RawEnvVarTypeV10::String,
            optional: true,
        }]);
        builder.finish().try_into().expect("test module should validate")
    }

    fn selection(kind: Option<SchemaKind>, name: Option<&str>, json: bool) -> SchemaArguments {
        SchemaArguments {
            kind,
            name: name.map(str::to_owned),
            json: Some(json),
        }
    }

    #[test]
    fn describe_schema_renders_the_describe_selections() {
        let def = test_module_def();

        let module = describe_schema(&def, selection(None, None, false)).unwrap();
        for expected in [
            "player",
            "add_player",
            "count_players",
            "[lifecycle: init]",
            "[private]",
        ] {
            assert!(
                module.contains(expected),
                "whole module listing lacks {expected}:\n{module}"
            );
        }

        let tables = describe_schema(&def, selection(Some(SchemaKind::Tables), None, false)).unwrap();
        assert!(tables.contains("player") && !tables.contains("add_player"));

        let reducer = describe_schema(&def, selection(Some(SchemaKind::Reducers), Some("add_player"), false)).unwrap();
        assert!(reducer.contains("add_player") && !reducer.contains("init"));

        let procedure = describe_schema(
            &def,
            selection(Some(SchemaKind::Procedures), Some("count_players"), false),
        )
        .unwrap();
        assert!(procedure.contains("count_players"));

        let route = describe_schema(&def, selection(Some(SchemaKind::Routes), Some("/hello"), false)).unwrap();
        assert!(route.contains("GET /hello") && route.contains("hello"), "{route}");

        let env = describe_schema(&def, selection(Some(SchemaKind::Env), None, false)).unwrap();
        assert!(env.contains("API_KEY"), "{env}");

        // the row type carries the PascalCase table name
        let ty = describe_schema(&def, selection(Some(SchemaKind::Types), Some("Player"), false)).unwrap();
        assert!(ty.starts_with("Player = ") && ty.contains("id: U64"), "{ty}");

        assert!(describe_schema(&def, selection(Some(SchemaKind::Views), None, false))
            .unwrap()
            .is_empty());
    }

    #[test]
    fn describe_schema_json_is_the_raw_v10_definition() {
        let def = test_module_def();

        let module: Value = serde_json::from_str(&describe_schema(&def, selection(None, None, true)).unwrap()).unwrap();
        assert!(
            module["sections"].is_array(),
            "whole module json must be a v10 definition"
        );

        let reducers: Value =
            serde_json::from_str(&describe_schema(&def, selection(Some(SchemaKind::Reducers), None, true)).unwrap())
                .unwrap();
        let names: Vec<&str> = reducers
            .as_array()
            .unwrap()
            .iter()
            .map(|reducer| reducer["source_name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["add_player", "init"]);

        let table: Value = serde_json::from_str(
            &describe_schema(&def, selection(Some(SchemaKind::Tables), Some("player"), true)).unwrap(),
        )
        .unwrap();
        assert_eq!(table["source_name"], "player");

        let routes: Value =
            serde_json::from_str(&describe_schema(&def, selection(Some(SchemaKind::Routes), None, true)).unwrap())
                .unwrap();
        assert_eq!(routes[0]["path"], "/hello");

        let env: Value = serde_json::from_str(
            &describe_schema(&def, selection(Some(SchemaKind::Env), Some("API_KEY"), true)).unwrap(),
        )
        .unwrap();
        assert_eq!(env["name"], "API_KEY");
    }

    #[tokio::test]
    async fn describe_schema_reports_a_missing_entity_in_band() {
        let def = test_module_def();

        let err = describe_schema(&def, selection(Some(SchemaKind::Tables), Some("nope"), false)).unwrap_err();
        let result = execution_error_to_tool_result(err).await;
        assert_eq!(result["isError"], true);
        assert_eq!(result["content"][0]["text"], "no such table: nope");

        assert!(describe_schema(&def, selection(Some(SchemaKind::Reducers), Some("nope"), false)).is_err());
        assert!(describe_schema(&def, selection(Some(SchemaKind::Types), Some("nope"), false)).is_err());
        assert!(describe_schema(&def, selection(Some(SchemaKind::Routes), Some("/nope"), false)).is_err());
        assert!(describe_schema(&def, selection(Some(SchemaKind::Env), Some("NOPE"), false)).is_err());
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
