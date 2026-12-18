use spacetimedb_client_api_messages::publish::{SpacetimeEnvironment, SpacetimeEnvironmentRemove};
use spacetimedb_lib::environment::{EnvironmentMap, EnvironmentRemove, EnvironmentUpdate};

use std::borrow::Cow;
use std::future::Future;
use std::num::NonZeroU8;
use std::str::FromStr;
use std::time::Duration;
use std::{env, io};

use crate::auth::{
    anon_auth_middleware, IdcCallerIdentity, SpacetimeAuth, SpacetimeEnergyUsed, SpacetimeExecutionDurationMicros,
    SpacetimeIdentity, SpacetimeIdentityToken,
};
use crate::routes::subscribe::generate_random_connection_id;
use crate::util::serde::humantime_duration;
pub use crate::util::{ByteStringBody, NameOrIdentity};
use crate::{
    log_and_500, Action, Authorization, ControlStateDelegate, DatabaseDef, DatabaseResetDef, Host, MaybeMisdirected,
    NodeDelegate, Unauthorized,
};
use axum::body::{Body, Bytes};
use axum::extract::{OriginalUri, Path, Query, Request, State};
use axum::response::{ErrorResponse, IntoResponse};
use axum::routing::MethodRouter;
use axum::Extension;
use axum_extra::TypedHeader;
use derive_more::From;
use futures::TryStreamExt;
use http::StatusCode;
use http_body_util::BodyExt;
use log::{debug, info, warn};
use serde::{Deserialize, Serialize};
use spacetimedb::auth::identity::ConnectionAuthCtx;
use spacetimedb::database_logger::DatabaseLogger;
use spacetimedb::host::module_host::{
    ClientConnectedError, DurabilityExited, DurableOffset, MigrationExecutionError, TransactionOffset,
    UpdateEnvironmentResult, TRANSACTION_CONFIRMATION_TIMEOUT,
};
use spacetimedb::host::{CallResult, UpdateDatabaseResult};
use spacetimedb::host::{FunctionArgs, MigratePlanResult};
use spacetimedb::host::{IdcDeliveryFailure, IdcReducerCallOutcome, ProcedureCallError, ReducerCallError};
use spacetimedb::host::{ModuleHost, ReducerCallResult, ReducerCallResultWithTxOffset, ReducerOutcome};
use spacetimedb::identity::Identity;
use spacetimedb::messages::control_db::{Database, HostType};
use spacetimedb_client_api_messages::http::SqlStmtResult;
use spacetimedb_client_api_messages::idc::{IdcDeliveryError, IdcResponse};
use spacetimedb_client_api_messages::name::{
    self, DatabaseName, DomainName, EnvironmentPublishError, EnvironmentVersionConflict, MigrationPolicy,
    PrePublishAutoMigrateResult, PrePublishManualMigrateResult, PrePublishResult, PrettyPrintStyle, PublishOp,
    PublishResult,
};
use spacetimedb_datastore::db_metrics::DB_METRICS;
use spacetimedb_datastore::system_tables::StInboundMsgResultStatus;
use spacetimedb_lib::db::raw_def::v10::RawModuleDefV10;
use spacetimedb_lib::db::raw_def::v9::RawModuleDefV9;
use spacetimedb_lib::{http as st_http, ConnectionId};
use spacetimedb_lib::{sats, AlgebraicValue, Hash, ProductValue, Timestamp};
use spacetimedb_schema::auto_migrate::{
    MigrationPolicy as SchemaMigrationPolicy, MigrationToken, PrettyPrintStyle as AutoMigratePrettyPrintStyle,
};
use tokio::sync::oneshot;
use tokio::time::error::Elapsed;
use tokio::time::timeout;

use super::subscribe::{handle_websocket, HasWebSocketOptions};

fn require_spacetime_auth_for_creation() -> Option<String> {
    // If the string is a non-empty value, return the string to be used as the required issuer
    // TODO(cloutiertyler): This env var replaces TEMP_REQUIRE_SPACETIME_AUTH,
    // we should remove that one in the future. We may eventually remove
    // the below restriction entirely as well in Maincloud.
    match env::var("TEMP_SPACETIMEAUTH_ISSUER_REQUIRED_TO_PUBLISH") {
        Ok(v) if !v.is_empty() => Some(v),
        _ => None,
    }
}

// A hacky function to let us restrict database creation on maincloud.
fn allow_creation(auth: &SpacetimeAuth) -> Result<(), ErrorResponse> {
    let Some(required_issuer) = require_spacetime_auth_for_creation() else {
        return Ok(());
    };
    let issuer = auth.claims.issuer.trim_end_matches('/');
    if issuer == required_issuer {
        Ok(())
    } else {
        log::trace!(
            "Rejecting creation request because auth issuer is {} and required issuer is {}",
            auth.claims.issuer,
            required_issuer
        );
        Err((
            StatusCode::UNAUTHORIZED,
            "To create a database, you must be logged in with a SpacetimeDB account.",
        )
            .into())
    }
}
#[derive(Deserialize)]
pub struct CallParams {
    reducer: String,
}

/// Query parameters for an async IDC request to another database.
#[derive(Deserialize)]
pub struct CallFromDatabaseQuery {
    /// Sender-assigned identifier for the (sender, receiver, outbox table) stream.
    /// Reused for every delivery on that stream.
    stream_id: u64,
    /// One-based sequence number within this stream.
    seq: u64,
    /// Signature hash computed by [`spacetimedb_schema::def::reducer_signature_hash`],
    /// encoded as [`Hash::to_hex()`] by the sender.
    #[serde(deserialize_with = "deserialize_signature_hash")]
    signature_hash: Hash,
    /// Highest contiguous sequence whose result the sender has already acknowledged.
    #[serde(default)]
    ack_prefix: u64,
}

fn deserialize_signature_hash<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Hash, D::Error> {
    // Hash's default serde representation is a U256, not digest-byte-order hex.
    Hash::from_hex(String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
}

pub const NO_SUCH_DATABASE: (StatusCode, &str) = (StatusCode::NOT_FOUND, "No such database.");
const MISDIRECTED: (StatusCode, &str) = (StatusCode::NOT_FOUND, "Database is not scheduled on this host");

pub(crate) fn map_reducer_error(e: ReducerCallError, reducer: &str) -> (StatusCode, String) {
    let status_code = match e {
        ReducerCallError::Args(_) => {
            log::debug!("Attempt to call reducer {reducer} with invalid arguments");
            StatusCode::BAD_REQUEST
        }
        ReducerCallError::NoSuchModule(_) | ReducerCallError::ScheduleReducerNotFound => StatusCode::NOT_FOUND,
        ReducerCallError::NoSuchReducer => {
            log::debug!("Attempt to call non-existent reducer {reducer}");
            StatusCode::NOT_FOUND
        }
        ReducerCallError::WorkerError(_) => StatusCode::INTERNAL_SERVER_ERROR,
        ReducerCallError::LifecycleReducer(lifecycle) => {
            log::debug!("Attempt to call {lifecycle:?} lifecycle reducer {reducer}");
            StatusCode::BAD_REQUEST
        }
    };

    log::debug!("Error while invoking reducer {e:#}");
    (status_code, format!("{:#}", anyhow::anyhow!(e)))
}

fn map_procedure_error(e: ProcedureCallError, procedure: &str) -> (StatusCode, String) {
    let status_code = match &e {
        ProcedureCallError::Args(_) => {
            // TODO: Remove this host log once the error is logged to the guest log instead.
            log::debug!("Attempt to call procedure {procedure} with invalid arguments");
            StatusCode::BAD_REQUEST
        }
        ProcedureCallError::NoSuchModule(_) => {
            log::debug!("Attempt to call procedure {procedure} on a module that is not available");
            StatusCode::NOT_FOUND
        }
        ProcedureCallError::NoSuchProcedure => {
            // TODO: Remove this host log once the error is logged to the guest log instead.
            log::debug!("Attempt to call non-existent procedure OR reducer {procedure}");
            StatusCode::NOT_FOUND
        }
        ProcedureCallError::OutOfEnergy => {
            // TODO: Remove this host log once the error is logged to the guest log instead.
            log::info!("Procedure {procedure} could not run because the module is out of energy");
            StatusCode::PAYMENT_REQUIRED
        }
        ProcedureCallError::InternalError(_) => {
            // TODO: May need to split this from module errors vs host errors
            log::info!("Internal error while invoking procedure {procedure}: {e:#}");
            StatusCode::INTERNAL_SERVER_ERROR
        }
    };
    (status_code, format!("{:#}", anyhow::anyhow!(e)))
}

/// Call a reducer or procedure on the specified database module.
pub async fn call<S: ControlStateDelegate + NodeDelegate>(
    State(worker_ctx): State<S>,
    Extension(auth): Extension<SpacetimeAuth>,
    Extension(ResolvedDatabase(database)): Extension<ResolvedDatabase>,
    Path(CallParams { reducer }): Path<CallParams>,
    Query(params): Query<SqlQueryParams>,
    TypedHeader(content_type): TypedHeader<headers::ContentType>,
    ByteStringBody(body): ByteStringBody,
) -> axum::response::Result<impl IntoResponse> {
    assert_content_type_json(content_type)?;

    let caller_identity = auth.claims.identity;

    let args = FunctionArgs::Json(body);
    let confirmed = params.confirmed.unwrap_or(crate::DEFAULT_CONFIRMED_READS);

    let caller_auth: ConnectionAuthCtx = auth.into();

    let owner_identity = database.owner_identity;
    let module = find_database_module(&worker_ctx, &database).await?;

    let fut = async move |module: ModuleHost, caller_identity: Identity, connection_id: ConnectionId| {
        let result = match module
            .call_reducer_with_offset(
                caller_identity,
                Some(connection_id),
                None,
                None,
                None,
                &reducer,
                args.clone(),
            )
            .await
        {
            Ok(res) => Ok(CallResult::Reducer(
                confirm_reducer_call(res, confirmed, module.durable_tx_offset()).await?,
            )),
            Err(ReducerCallError::NoSuchReducer | ReducerCallError::ScheduleReducerNotFound) => {
                // Not a reducer — try procedure instead
                let ret = module
                    .call_procedure(caller_identity, Some(connection_id), None, &reducer, args, confirmed)
                    .await;
                match ret.result {
                    Ok(res) => {
                        if confirmed {
                            confirm_call_offset(ret.tx_offset, module.durable_tx_offset()).await?;
                        }
                        Ok(CallResult::Procedure(res))
                    }
                    Err(e) => Err(map_procedure_error(e, &reducer)),
                }
            }
            Err(e) => Err(map_reducer_error(e, &reducer)),
        };

        match result {
            Ok(CallResult::Reducer(result)) => {
                let (status, body) = reducer_outcome_response(&owner_identity, &reducer, result.outcome);
                Ok((
                    status,
                    TypedHeader(SpacetimeEnergyUsed(result.execution_budget_used)),
                    TypedHeader(SpacetimeExecutionDurationMicros(result.execution_duration)),
                    body,
                )
                    .into_response())
            }
            Ok(CallResult::Procedure(result)) => {
                // Procedures don't assign a special meaning to error returns, unlike reducers,
                // as there's no transaction for them to automatically abort.
                // Instead, we just pass on their return value with the OK status so long as we successfully invoked the procedure.
                let (status, body) = procedure_outcome_response(result.return_val);
                Ok((
                    status,
                    TypedHeader(SpacetimeExecutionDurationMicros(result.execution_duration)),
                    body,
                )
                    .into_response())
            }
            Err(e) => Err((e.0, e.1).into()),
        }
    };

    with_connection(module, caller_auth, caller_identity, fut).await
}

/// If `confirmed`, waits for a committed reducer's transaction to be durable.
async fn confirm_reducer_call(
    res: ReducerCallResultWithTxOffset,
    confirmed: bool,
    durable: Option<DurableOffset>,
) -> axum::response::Result<ReducerCallResult> {
    if confirmed && matches!(res.result.outcome, ReducerOutcome::Committed) {
        confirm_call_offset(Some(res.tx_offset), durable).await?;
    }
    Ok(res.result)
}

async fn confirm_call_offset(
    offset: Option<spacetimedb::subscription::module_subscription_manager::TransactionOffset>,
    durable: Option<spacetimedb::host::module_host::DurableOffset>,
) -> axum::response::Result<()> {
    if let (Some(offset), Some(mut durable)) = (offset, durable) {
        timeout(TRANSACTION_CONFIRMATION_TIMEOUT, async {
            let offset = offset
                .await
                .map_err(|_| log_and_500("transaction offset unavailable; outcome unknown"))?;
            durable.wait_for(offset).await.map_err(|_| log_and_500(
                "transaction completed, but durability could not be confirmed; outcome unknown, do not retry without deduplication",
            ))?;
            Ok::<_, ErrorResponse>(())
        })
        .await
        .map_err(|_| {
            ErrorResponse::from((
                StatusCode::GATEWAY_TIMEOUT,
                "durability confirmation timed out; outcome unknown, do not retry without deduplication",
            ))
        })??;
    }
    Ok(())
}

/// Call a reducer on behalf of another database.
///
/// This is the host-side receiver transport for async IDC. It accepts delivery
/// metadata and waits for reducer durability before acknowledging the sender.
pub async fn call_from_database<S: ControlStateDelegate + NodeDelegate>(
    State(worker_ctx): State<S>,
    Extension(IdcCallerIdentity(caller_identity)): Extension<IdcCallerIdentity>,
    Extension(ResolvedDatabase(database)): Extension<ResolvedDatabase>,
    Path(CallParams { reducer }): Path<CallParams>,
    Query(query): Query<CallFromDatabaseQuery>,
    TypedHeader(content_type): TypedHeader<headers::ContentType>,
    body: Bytes,
) -> axum::response::Result<impl IntoResponse> {
    if content_type != headers::ContentType::octet_stream() {
        return Err((StatusCode::UNSUPPORTED_MEDIA_TYPE, "Expected application/octet-stream").into());
    }
    if query.seq == 0 {
        return Err((StatusCode::BAD_REQUEST, "IDC seq must start at 1").into());
    }

    let owner_identity = database.owner_identity;
    let module = find_database_module(&worker_ctx, &database).await?;

    // Run the normal connection lifecycle with the authenticated database identity,
    // but do not expose the host's transport credentials as a module JWT.
    let caller_auth = ConnectionAuthCtx {
        identity: caller_identity,
        jwt_payload: None,
    };
    let fut = async move |module: ModuleHost, caller_identity: Identity, connection_id: ConnectionId| {
        let durable_offset = module.durable_tx_offset();
        let result = module
            .call_idc_reducer(
                caller_identity,
                connection_id,
                &reducer,
                FunctionArgs::Bsatn(body),
                query.stream_id,
                query.seq,
                query.ack_prefix,
                query.signature_hash,
            )
            .await
            .map_err(|e| map_idc_call_error(e, &reducer).into_http_parts())?;

        debug!(
            "IDC delivery accepted: sender={}, receiver={}, stream_id={}, seq={}, ack_prefix={}, signature_hash={:?}",
            caller_identity, owner_identity, query.stream_id, query.seq, query.ack_prefix, query.signature_hash,
        );

        idc_call_response(&owner_identity, &reducer, result, durable_offset).await
    };

    with_connection(module, caller_auth, caller_identity, fut).await
}

// Return new and replayed results only after their transactions are durable.
async fn idc_call_response(
    owner_identity: &Identity,
    reducer: &str,
    result: IdcReducerCallOutcome,
    durable_offset: Option<DurableOffset>,
) -> axum::response::Result<axum::response::Response> {
    let (tx_offset, response) = match result {
        IdcReducerCallOutcome::Recorded(result) => {
            let tx_offset = if durable_offset.is_some() {
                Some(result.tx_offset.await.map_err(|_| log_and_500("transaction aborted"))?)
            } else {
                None
            };
            let (status, body) =
                idc_reducer_outcome_response(owner_identity, reducer, result.result.outcome).into_http_parts();
            let response = (
                status,
                TypedHeader(SpacetimeEnergyUsed(result.result.execution_budget_used)),
                TypedHeader(SpacetimeExecutionDurationMicros(result.result.execution_duration)),
                body,
            )
                .into_response();
            (tx_offset, response)
        }
        IdcReducerCallOutcome::Replayed(outcome) => {
            let (status, body) =
                idc_stored_outcome_response(outcome.result_status, outcome.result_payload).into_http_parts();
            (Some(outcome.tx_offset), (status, body).into_response())
        }
        IdcReducerCallOutcome::AlreadyAcked => {
            // A delayed delivery or retry can arrive after the sender has acknowledged
            // the outcome and we have removed it. The sender must ignore this response,
            // not treat it as a new reducer result or invoke on_result again.
            (None, IdcResponse::AlreadyAcked.into_http_parts().into_response())
        }
    };

    // A retry can observe a committed outcome before the original request's
    // durability wait finishes. New and replayed outcomes need the same barrier.
    if let (Some(mut durable_offset), Some(tx_offset)) = (durable_offset, tx_offset) {
        durable_offset.wait_for(tx_offset).await.map_err(log_and_500)?;
    }
    Ok(response)
}

#[derive(Deserialize)]
pub struct HttpRouteParams {
    path: String,
}

pub async fn handle_http_route_root<S: ControlStateDelegate + NodeDelegate>(
    State(worker_ctx): State<S>,
    Extension(ResolvedDatabase(database)): Extension<ResolvedDatabase>,
    OriginalUri(original_uri): OriginalUri,
    request: Request,
) -> axum::response::Result<impl IntoResponse> {
    handle_http_route_impl(worker_ctx, database, "".to_string(), original_uri, request).await
}

pub async fn handle_http_route_root_slash<S: ControlStateDelegate + NodeDelegate>(
    State(worker_ctx): State<S>,
    Extension(ResolvedDatabase(database)): Extension<ResolvedDatabase>,
    OriginalUri(original_uri): OriginalUri,
    request: Request,
) -> axum::response::Result<impl IntoResponse> {
    handle_http_route_impl(worker_ctx, database, "/".to_string(), original_uri, request).await
}

pub async fn handle_http_route<S: ControlStateDelegate + NodeDelegate>(
    State(worker_ctx): State<S>,
    Extension(ResolvedDatabase(database)): Extension<ResolvedDatabase>,
    Path(HttpRouteParams { path }): Path<HttpRouteParams>,
    OriginalUri(original_uri): OriginalUri,
    request: Request,
) -> axum::response::Result<impl IntoResponse> {
    handle_http_route_impl(worker_ctx, database, format!("/{path}"), original_uri, request).await
}

/// Error response body for unknown user-defined HTTP route.
const NO_SUCH_ROUTE: &str = "Database has not registered a handler for this route";

async fn handle_http_route_impl<S: ControlStateDelegate + NodeDelegate>(
    worker_ctx: S,
    database: Database,
    handler_path: String,
    original_uri: http::Uri,
    request: Request,
) -> axum::response::Result<impl IntoResponse> {
    let (parts, body) = request.into_parts();
    let st_method = http_method_to_st(&parts.method);

    let module = find_database_module(&worker_ctx, &database).await?;
    let module_def = &module.info().module_def;

    let Some((handler_id, _handler_def, _route_def)) = module_def.match_http_route(&st_method, &handler_path) else {
        return Ok((StatusCode::NOT_FOUND, NO_SUCH_ROUTE).into_response());
    };

    // TODO(streaming-http): stop collecting the full request body here once route dispatch can
    // hand Axum's body stream through the WASM handler ABI incrementally.
    let body = body.collect().await.map_err(log_and_500)?.to_bytes();
    let forwarded_uri = reconstruct_external_uri(&original_uri, &parts.headers);
    let request = st_http::Request {
        method: st_method.clone(),
        headers: headers_to_st(parts.headers),
        timeout: None,
        uri: forwarded_uri,
        version: http_version_to_st(parts.version),
    };

    // Each request gets a new identity, like a client that connects without a token.
    let caller_auth = SpacetimeAuth::alloc(&worker_ctx).await?;
    let response = match module
        .call_http_handler(caller_auth.into(), handler_id, request, body)
        .await
    {
        Ok(response) => response,
        Err(spacetimedb::host::module_host::HttpHandlerCallError::NoSuchHandler) => {
            return Ok((StatusCode::NOT_FOUND, NO_SUCH_ROUTE).into_response());
        }
        Err(spacetimedb::host::module_host::HttpHandlerCallError::NoSuchModule(_)) => {
            return Err(NO_SUCH_DATABASE.into());
        }
        Err(spacetimedb::host::module_host::HttpHandlerCallError::InternalError(err)) => {
            return Err((StatusCode::INTERNAL_SERVER_ERROR, err).into());
        }
    };

    let response = response_from_st(response.0, response.1)?;
    Ok(response.into_response())
}

/// Return the URI that would have been in the original request, including scheme, domain and full path.
///
/// This is necessary because Axum strips the URI as it processes routing,
/// causing the request seen by the handler function to contain only the suffix that participated in routing
/// for the last service involved.
///
/// We want to show the entire URI to the user-defined handler, so we reconstruct it based on X-Forwarded headers.
fn reconstruct_external_uri(original_uri: &http::Uri, headers: &http::HeaderMap) -> String {
    if original_uri.scheme().is_some() && original_uri.authority().is_some() {
        return original_uri.to_string();
    }

    let scheme = forwarded_header(headers, "x-forwarded-proto")
        .or_else(|| original_uri.scheme_str().map(str::to_owned))
        .unwrap_or_else(|| "http".to_string());
    let authority = forwarded_header(headers, "x-forwarded-host")
        .or_else(|| {
            headers
                .get(http::header::HOST)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned)
        })
        .or_else(|| original_uri.authority().map(|authority| authority.to_string()));
    let path_and_query = original_uri
        .path_and_query()
        .map(|pq| pq.as_str())
        .unwrap_or_else(|| original_uri.path());

    if let Some(authority) = authority {
        format!("{scheme}://{authority}{path_and_query}")
    } else {
        original_uri.to_string()
    }
}

fn forwarded_header(headers: &http::HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(',').next())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn assert_content_type_json(content_type: headers::ContentType) -> axum::response::Result<()> {
    if content_type != headers::ContentType::json() {
        Err(axum::extract::rejection::MissingJsonContentType::default().into())
    } else {
        Ok(())
    }
}

fn http_method_to_st(method: &http::Method) -> st_http::Method {
    match *method {
        http::Method::GET => st_http::Method::Get,
        http::Method::HEAD => st_http::Method::Head,
        http::Method::POST => st_http::Method::Post,
        http::Method::PUT => st_http::Method::Put,
        http::Method::DELETE => st_http::Method::Delete,
        http::Method::CONNECT => st_http::Method::Connect,
        http::Method::OPTIONS => st_http::Method::Options,
        http::Method::TRACE => st_http::Method::Trace,
        http::Method::PATCH => st_http::Method::Patch,
        _ => st_http::Method::Extension(method.to_string()),
    }
}

fn http_version_to_st(version: http::Version) -> st_http::Version {
    match version {
        http::Version::HTTP_09 => st_http::Version::Http09,
        http::Version::HTTP_10 => st_http::Version::Http10,
        http::Version::HTTP_11 => st_http::Version::Http11,
        http::Version::HTTP_2 => st_http::Version::Http2,
        http::Version::HTTP_3 => st_http::Version::Http3,
        _ => unreachable!("unknown HTTP version: {version:?}"),
    }
}

fn headers_to_st(headers: http::HeaderMap) -> st_http::Headers {
    headers
        .into_iter()
        .map(|(k, v)| (k.map(|k| k.as_str().into()), v.as_bytes().into()))
        .collect()
}

fn response_from_st(response: st_http::Response, body: Bytes) -> axum::response::Result<http::Response<Body>> {
    let st_http::Response { headers, version, code } = response;

    // TODO(streaming-http): stop materializing the whole response body before building the Axum
    // response once the handler ABI can stream directly into the outbound HTTP body.
    let mut response = http::Response::new(Body::from(body));
    *response.version_mut() = match version {
        st_http::Version::Http09 => http::Version::HTTP_09,
        st_http::Version::Http10 => http::Version::HTTP_10,
        st_http::Version::Http11 => http::Version::HTTP_11,
        st_http::Version::Http2 => http::Version::HTTP_2,
        st_http::Version::Http3 => http::Version::HTTP_3,
    };
    *response.status_mut() = http::StatusCode::from_u16(code).map_err(log_and_500)?;
    for (name, value) in headers.into_iter() {
        let name = http::HeaderName::from_bytes(name.as_bytes()).map_err(log_and_500)?;
        let value = http::HeaderValue::from_bytes(&value).map_err(log_and_500)?;
        response.headers_mut().append(name, value);
    }

    Ok(response)
}

fn reducer_outcome_response(
    owner_identity: &Identity,
    reducer: &str,
    outcome: ReducerOutcome,
) -> (StatusCode, Box<str>) {
    match outcome {
        ReducerOutcome::Committed => (StatusCode::OK, "".into()),
        ReducerOutcome::Failed(errmsg) => {
            // TODO: different status code? this is what cloudflare uses, sorta
            (StatusCode::from_u16(530).unwrap(), *errmsg)
        }
        ReducerOutcome::BudgetExceeded => {
            log::info!("Node's energy budget exceeded for identity: {owner_identity} while executing {reducer}");
            (StatusCode::PAYMENT_REQUIRED, "Module energy budget exhausted.".into())
        }
    }
}

// call_idc_reducer has already recorded these results. The route waits for
// durability before sending them back to the sender.
fn idc_reducer_outcome_response(owner_identity: &Identity, reducer: &str, outcome: ReducerOutcome) -> IdcResponse {
    match outcome {
        ReducerOutcome::Committed => IdcResponse::Success(Bytes::new()),
        ReducerOutcome::Failed(errmsg) => IdcResponse::TerminalError(Bytes::from((*errmsg).into_string())),
        ReducerOutcome::BudgetExceeded => {
            log::info!("Node's energy budget exceeded for identity: {owner_identity} while executing {reducer}");
            IdcResponse::BudgetExceeded(Bytes::from_static(b"Module energy budget exhausted."))
        }
    }
}

fn idc_stored_outcome_response(result_status: StInboundMsgResultStatus, result_payload: Bytes) -> IdcResponse {
    match result_status {
        StInboundMsgResultStatus::Ok => IdcResponse::Success(result_payload),
        StInboundMsgResultStatus::Err => IdcResponse::TerminalError(result_payload),
        StInboundMsgResultStatus::BudgetExceeded => IdcResponse::BudgetExceeded(result_payload),
    }
}

/// Builds a retryable HTTP response. Recorded terminal failures arrive as reducer outcomes.
fn map_idc_call_error(e: IdcDeliveryFailure, reducer: &str) -> IdcDeliveryError {
    let status = match &e {
        IdcDeliveryFailure::OutOfOrder { .. } => {
            // An earlier sequence did not arrive while this one waited.
            // The sender retries it after sending the missing message again.
            log::warn!("Retryable IDC delivery error for {reducer}: {e:#}");
            StatusCode::TOO_EARLY
        }
        IdcDeliveryFailure::NoSuchModule(_) | IdcDeliveryFailure::Datastore(_) | IdcDeliveryFailure::Internal(_) => {
            // No confirmed outcome is available. Leave the message pending for retry.
            log::debug!("Retryable IDC delivery error for {reducer}: {e:#}");
            StatusCode::INTERNAL_SERVER_ERROR
        }
    };

    IdcDeliveryError {
        status,
        body: Bytes::from(format!("{:#}", anyhow::anyhow!(e))),
    }
}

pub(crate) fn client_connected_error_to_response(err: ClientConnectedError) -> ErrorResponse {
    match err {
        // If `call_identity_connected` returns `Err(Rejected)`, then the `client_connected` reducer errored,
        // meaning the connection was refused. Return 403 forbidden.
        ClientConnectedError::Rejected(msg) => (StatusCode::FORBIDDEN, msg).into(),
        // If `call_identity_connected` returns `Err(OutOfEnergy)`,
        // then, well, the database is out of energy.
        // Return 503 service unavailable.
        ClientConnectedError::OutOfEnergy => (StatusCode::SERVICE_UNAVAILABLE, err.to_string()).into(),
        // If `call_identity_connected` returns `Err(ReducerCall)`,
        // something went wrong while invoking the `client_connected` reducer.
        // I (pgoldman 2025-03-27) am not really sure how this would happen,
        // but we returned 404 not found in this case prior to my editing this code,
        // so I guess let's keep doing that.
        ClientConnectedError::ReducerCall(e) => (StatusCode::NOT_FOUND, format!("{:#}", anyhow::anyhow!(e))).into(),
        // If `call_identity_connected` returns `Err(DBError)`,
        // then the module didn't define `client_connected`,
        // but something went wrong when we tried to insert into `st_client`.
        // That's weird and scary, so return 500 internal error.
        ClientConnectedError::DBError(_) => (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into(),
    }
}

/// If `call_identity_disconnected` errors, something is very wrong:
/// it means we tried to delete the `st_client` row but failed.
///
/// Note that `call_identity_disconnected` swallows errors from the `client_disconnected` reducer.
/// Slap a 500 on it and pray.
pub(crate) fn client_disconnected_error_to_response(err: ReducerCallError) -> ErrorResponse {
    (StatusCode::INTERNAL_SERVER_ERROR, format!("{:#}", anyhow::anyhow!(err))).into()
}

pub(crate) async fn find_database_leader<S: ControlStateDelegate + NodeDelegate>(
    worker_ctx: &S,
    database: &Database,
) -> axum::response::Result<Host> {
    let leader = worker_ctx.leader(database.id).await.map_err(Into::into)?;

    Ok(leader)
}

pub(crate) async fn find_database_module<S: ControlStateDelegate + NodeDelegate>(
    worker_ctx: &S,
    database: &Database,
) -> axum::response::Result<ModuleHost> {
    let leader = find_database_leader(worker_ctx, database).await?;
    let module = leader.module().await.map_err(log_and_500)?;

    Ok(module)
}

#[derive(Debug, derive_more::From)]
pub enum DBCallErr {
    HandlerError(ErrorResponse),
    NoSuchDatabase,
    InstanceNotScheduled,
}

fn procedure_outcome_response(return_val: AlgebraicValue) -> (StatusCode, axum::response::Response) {
    (
        StatusCode::OK,
        axum::Json(sats::serde::SerdeWrapper(return_val)).into_response(),
    )
}

#[derive(Deserialize)]
pub struct SchemaQueryParams {
    version: SchemaVersion,
}

#[derive(Deserialize)]
enum SchemaVersion {
    #[serde(rename = "9")]
    V9,
    #[serde(rename = "10")]
    V10,
}

pub async fn schema<S>(
    State(worker_ctx): State<S>,
    Extension(ResolvedDatabase(database)): Extension<ResolvedDatabase>,
    Query(SchemaQueryParams { version }): Query<SchemaQueryParams>,
    Extension(auth): Extension<SpacetimeAuth>,
) -> axum::response::Result<impl IntoResponse>
where
    S: ControlStateDelegate + NodeDelegate,
{
    let leader = find_database_leader(&worker_ctx, &database).await?;
    // Wait for the module to finish loading rather than returning an immediate
    // 500 error. The database may still be initializing (replaying the log,
    // running init reducers, etc.).
    let module = leader
        .wait_for_module(std::time::Duration::from_secs(10))
        .await
        .map_err(log_and_500)?;

    let module_def = &module.info.module_def;
    let response_json = match version {
        SchemaVersion::V9 => {
            let raw = RawModuleDefV9::from(module_def.as_ref().clone());
            axum::Json(sats::serde::SerdeWrapper(raw)).into_response()
        }
        SchemaVersion::V10 => {
            let raw = RawModuleDefV10::from(module_def.as_ref().clone());
            axum::Json(sats::serde::SerdeWrapper(raw)).into_response()
        }
    };

    Ok((
        TypedHeader(SpacetimeIdentity(auth.claims.identity)),
        TypedHeader(SpacetimeIdentityToken(auth.creds)),
        response_json,
    ))
}

#[derive(Deserialize)]
pub struct DatabaseParam {
    name_or_identity: NameOrIdentity,
}

#[derive(Clone)]
pub struct ResolvedDatabase(pub Database);

#[derive(sats::Serialize)]
struct DatabaseResponse {
    database_identity: Identity,
    owner_identity: Identity,
    host_type: HostType,
    initial_program: spacetimedb_lib::Hash,
}

impl From<Database> for DatabaseResponse {
    fn from(db: Database) -> Self {
        DatabaseResponse {
            database_identity: db.database_identity,
            owner_identity: db.owner_identity,
            host_type: db.host_type,
            initial_program: db.initial_program,
        }
    }
}

fn extract_environment_error(mut error: &anyhow::Error) -> Option<axum::response::Result<EnvironmentPublishError>> {
    // TODO(noa): clean up these errors my g-d this is bad
    use spacetimedb::host::module_host::InitDatabaseError;
    use spacetimedb_lib::environment::EnvironmentSchemaError;
    while let Some(InitDatabaseError::Other(e)) = error.downcast_ref::<InitDatabaseError>() {
        error = e;
    }
    let res = if let Some(error) = error.chain().find_map(|x| x.downcast_ref::<EnvironmentSchemaError>()) {
        // Only typed host validation can ask the caller for a secret. Never infer
        // missing keys from module failures or arbitrary diagnostic text.
        if let EnvironmentSchemaError::MissingRequired { key } = error {
            // TODO(noa): in the future, return multiple missing keys at once
            Ok(EnvironmentPublishError::MissingRequiredEnvironment { keys: vec![key.into()] })
        } else {
            Err((StatusCode::BAD_REQUEST, error.to_string()).into())
        }
    } else {
        let error = error.downcast_ref::<EnvironmentVersionConflict>()?;
        Ok(EnvironmentPublishError::VersionConflict(error.clone()))
    };
    Some(res)
}

/// Converts `error` into a response, using `wrap` to put an [`EnvironmentPublishError`]
/// into the body type that the endpoint's clients decode.
fn environment_error_response<T: Serialize>(
    error: anyhow::Error,
    wrap: impl FnOnce(EnvironmentPublishError) -> T,
    fallback: impl FnOnce(anyhow::Error) -> axum::response::ErrorResponse,
) -> axum::response::ErrorResponse {
    match extract_environment_error(&error) {
        Some(Ok(err)) => (err.status_code(), axum::Json(wrap(err))).into(),
        Some(Err(e)) => e,
        None => fallback(error),
    }
}

fn migration_error_fallback(error: anyhow::Error) -> axum::response::ErrorResponse {
    bad_request(format!("Failed to create or update the database: {error}").into())
}

fn publish_error(error: anyhow::Error) -> axum::response::ErrorResponse {
    environment_error_response(error, PublishResult::EnvironmentError, log_and_500)
}

fn publish_migration_error(error: MigrationExecutionError) -> axum::response::ErrorResponse {
    match error {
        MigrationExecutionError::User(error) => bad_request(error.to_string().into()),
        MigrationExecutionError::Other(error) => {
            environment_error_response(error, PublishResult::EnvironmentError, migration_error_fallback)
        }
    }
}

pub async fn environment_metadata<S>(
    State(ctx): State<S>,
    Extension(ResolvedDatabase(database)): Extension<ResolvedDatabase>,
    Extension(auth): Extension<SpacetimeAuth>,
) -> axum::response::Result<impl IntoResponse>
where
    S: ControlStateDelegate + NodeDelegate + Authorization,
{
    ctx.authorize_action(auth.claims.identity, database.database_identity, Action::UpdateDatabase)
        .await?;
    let leader = find_database_leader(&ctx, &database).await?;
    let metadata = leader.environment_metadata().await.map_err(log_and_500)?;
    Ok(([(http::header::CACHE_CONTROL, "no-store")], axum::Json(metadata)))
}

#[derive(Deserialize)]
pub struct EnvironmentUpdateQueryParams {
    expected_module_hash: Hash,
}

pub async fn environment_set<S>(
    State(ctx): State<S>,
    Extension(ResolvedDatabase(database)): Extension<ResolvedDatabase>,
    Extension(auth): Extension<SpacetimeAuth>,
    Query(EnvironmentUpdateQueryParams { expected_module_hash }): Query<EnvironmentUpdateQueryParams>,
    axum::Json(values): axum::Json<EnvironmentMap>,
) -> EnvironmentPublishResult
where
    S: ControlStateDelegate + NodeDelegate + Authorization,
{
    ctx.authorize_action(auth.claims.identity, database.database_identity, Action::UpdateDatabase)
        .await?;
    let remove = EnvironmentRemove::All;
    let update = EnvironmentUpdate { values, remove };
    update
        .validate()
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    let result = ctx
        .update_environment(
            &auth.claims.identity,
            &database.database_identity,
            update,
            expected_module_hash,
        )
        .await;

    environment_publish_result(result).await
}

pub async fn environment_patch<S>(
    State(ctx): State<S>,
    Extension(ResolvedDatabase(database)): Extension<ResolvedDatabase>,
    Extension(auth): Extension<SpacetimeAuth>,
    Query(EnvironmentUpdateQueryParams { expected_module_hash }): Query<EnvironmentUpdateQueryParams>,
    TypedHeader(SpacetimeEnvironmentRemove(remove)): TypedHeader<SpacetimeEnvironmentRemove>,
    axum::Json(values): axum::Json<EnvironmentMap>,
) -> EnvironmentPublishResult
where
    S: ControlStateDelegate + NodeDelegate + Authorization,
{
    if remove == EnvironmentRemove::All {
        return Err(bad_request(
            format!(
                "`{}: *` is not supported by PATCH. To replace the whole environment, use PUT instead.",
                <SpacetimeEnvironmentRemove as headers::Header>::name()
            )
            .into(),
        ));
    }
    ctx.authorize_action(auth.claims.identity, database.database_identity, Action::UpdateDatabase)
        .await?;
    let update = EnvironmentUpdate { values, remove };
    update
        .validate()
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    let result = ctx
        .update_environment(
            &auth.claims.identity,
            &database.database_identity,
            update,
            expected_module_hash,
        )
        .await;

    environment_publish_result(result).await
}

type EnvironmentPublishResult = axum::response::Result<(StatusCode, axum::Json<Result<(), EnvironmentPublishError>>)>;

async fn environment_publish_result(result: anyhow::Result<UpdateEnvironmentResult>) -> EnvironmentPublishResult {
    let result = match result {
        Ok(UpdateEnvironmentResult::ErrorExecutingMigration(e)) => {
            return Err(environment_error_response(
                e,
                Err::<(), EnvironmentPublishError>,
                migration_error_fallback,
            ))
        }
        Ok(UpdateEnvironmentResult::NoUpdateNeeded) => Ok(()),
        Ok(UpdateEnvironmentResult::UpdatePerformed {
            tx_offset,
            durable_offset,
        }) => {
            confirm_update(tx_offset, durable_offset, default_update_confirmation_timeout()).await?;
            Ok(())
        }
        Err(e) => match extract_environment_error(&e) {
            Some(Ok(e)) => Err(e),
            Some(Err(e)) => return Err(e),
            None => return Err(log_and_500(e)),
        },
    };
    let status = result.as_ref().err().map_or(StatusCode::OK, |e| e.status_code());
    Ok((status, axum::Json(result)))
}

pub async fn db_info<S: ControlStateDelegate>(
    Extension(ResolvedDatabase(database)): Extension<ResolvedDatabase>,
) -> axum::response::Result<impl IntoResponse> {
    let response = DatabaseResponse::from(database);
    Ok(axum::Json(sats::serde::SerdeWrapper(response)))
}

#[derive(Deserialize)]
pub struct LogsQuery {
    num_lines: Option<u32>,
    #[serde(default)]
    follow: bool,
}

pub async fn logs<S>(
    State(worker_ctx): State<S>,
    Extension(ResolvedDatabase(database)): Extension<ResolvedDatabase>,
    Query(LogsQuery { num_lines, follow }): Query<LogsQuery>,
    Extension(auth): Extension<SpacetimeAuth>,
) -> axum::response::Result<impl IntoResponse>
where
    S: ControlStateDelegate + NodeDelegate + Authorization,
{
    // You should not be able to read the logs from a database that you do not own
    // so, unless you are the owner, this will fail.

    let database_identity = database.database_identity;

    worker_ctx
        .authorize_action(auth.claims.identity, database.database_identity, Action::ViewModuleLogs)
        .await?;

    fn log_err(database: Identity) -> impl Fn(&io::Error) {
        move |e| warn!("error serving module logs for database {database}: {e:#}")
    }

    let body = match worker_ctx.leader(database.id).await {
        Ok(host) => {
            let module = host.module().await.map_err(log_and_500)?;
            let logs = module.database_logger().tail(num_lines, follow).await.map_err(|e| {
                warn!("database={database_identity} unable to tail logs: {e:#}");
                (StatusCode::SERVICE_UNAVAILABLE, "Logs are temporarily not available")
            })?;
            Body::from_stream(logs.inspect_err(log_err(database_identity)))
        }
        Err(e) if e.is_misdirected() => return Err(MISDIRECTED.into()),
        // If this is the right node for the current or last-known leader,
        // we may still be able to serve logs from disk,
        // even if we can't get hold of a running [ModuleHost].
        Err(e) => {
            warn!("could not obtain leader host for module logs: {e:#}");
            let Some(replica) = worker_ctx.get_leader_replica_by_database(database.id).await else {
                return Err(MISDIRECTED.into());
            };
            let logs_dir = worker_ctx.module_logs_dir(replica.id);
            if !logs_dir.0.try_exists().map_err(log_and_500)? {
                // Probably an in-memory database.
                // Logs may become available at a later time.
                return Err((
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Database is not running and doesn't have persistent logs",
                )
                    .into());
            }
            let logs = DatabaseLogger::read_latest_on_disk(logs_dir, num_lines);
            Body::from_stream(logs.inspect_err(log_err(database_identity)))
        }
    };

    Ok((
        TypedHeader(headers::CacheControl::new().with_no_cache()),
        TypedHeader(headers::ContentType::from(mime_ndjson())),
        body,
    ))
}

fn mime_ndjson() -> mime::Mime {
    "application/x-ndjson".parse().unwrap()
}

pub(crate) async fn worker_ctx_find_database(
    worker_ctx: &(impl ControlStateDelegate + ?Sized),
    database_identity: &Identity,
) -> axum::response::Result<Option<Database>> {
    worker_ctx
        .get_database_by_identity(database_identity)
        .await
        .map_err(log_and_500)
}

pub(crate) async fn find_database_or_404(
    worker_ctx: &(impl ControlStateDelegate + ?Sized),
    name_or_identity: NameOrIdentity,
) -> axum::response::Result<Database> {
    let identity = name_or_identity.resolve(worker_ctx).await?;
    let database = worker_ctx_find_database(worker_ctx, &identity).await?.ok_or_else(|| {
        log::debug!("Identity {identity} in HTTP request does not refer to a database");
        NO_SUCH_DATABASE
    })?;
    Ok(database)
}

#[derive(Deserialize)]
pub struct SqlQueryParams {
    /// If `true`, return the query result only after its transaction offset
    /// is confirmed to be durable.
    #[serde(default)]
    pub confirmed: Option<bool>,
}

/// Runs `fut` inside an HTTP client connection lifecycle.
///
/// The lifecycle is detached from the request task, so once `client_connected`
/// succeeds, `client_disconnected` still runs if the handler is dropped or
/// `fut` returns an error.
pub(crate) async fn with_connection<F, Fut, R>(
    module: ModuleHost,
    caller_auth: ConnectionAuthCtx,
    caller_identity: Identity,
    fut: F,
) -> axum::response::Result<R>
where
    F: FnOnce(ModuleHost, Identity, ConnectionId) -> Fut + Send + 'static,
    Fut: Future<Output = axum::response::Result<R>> + Send + 'static,
    R: Send + 'static,
{
    tokio::spawn(async move {
        let connection_id = generate_random_connection_id();

        // Run the module's client_connected reducer, if any.
        // If it rejects the connection, bail before executing `fut`
        module
            .call_identity_connected(caller_auth, connection_id)
            .await
            .map_err(client_connected_error_to_response)?;

        let result = fut(module.clone(), caller_identity, connection_id).await;

        // Always disconnect, even if authorization or execution failed.
        module
            .call_identity_disconnected(caller_identity, connection_id)
            .await
            .map_err(client_disconnected_error_to_response)?;

        result
    })
    .await
    .map_err(log_and_500)?
}

pub async fn sql_direct<S>(
    worker_ctx: S,
    database: Database,
    SqlQueryParams { confirmed }: SqlQueryParams,
    caller_identity: Identity,
    caller_auth: ConnectionAuthCtx,
    sql: String,
) -> axum::response::Result<Vec<SqlStmtResult<ProductValue>>>
where
    S: NodeDelegate + ControlStateDelegate + Authorization + 'static,
{
    let host = find_database_leader(&worker_ctx, &database).await?;

    let module = host.module().await.map_err(log_and_500)?;
    let fut = async move |_module: ModuleHost, caller_identity: Identity, _connection_id: ConnectionId| {
        let sql_auth = worker_ctx
            .authorize_sql(caller_identity, database.database_identity)
            .await?;

        host.exec_sql(
            sql_auth,
            database,
            confirmed.unwrap_or(crate::DEFAULT_CONFIRMED_READS),
            sql,
        )
        .await
    };

    with_connection(module, caller_auth, caller_identity, fut).await
}

pub async fn sql<S>(
    State(worker_ctx): State<S>,
    Extension(ResolvedDatabase(database)): Extension<ResolvedDatabase>,
    Query(params): Query<SqlQueryParams>,
    Extension(auth): Extension<SpacetimeAuth>,
    body: String,
) -> axum::response::Result<impl IntoResponse>
where
    S: NodeDelegate + ControlStateDelegate + Authorization + 'static,
{
    let caller_identity = auth.claims.identity;
    let caller_auth: ConnectionAuthCtx = auth.into();
    let json = sql_direct(worker_ctx, database, params, caller_identity, caller_auth, body).await?;

    let total_duration = json.iter().fold(0, |acc, x| acc + x.total_duration_micros);

    Ok((
        TypedHeader(SpacetimeExecutionDurationMicros(Duration::from_micros(total_duration))),
        axum::Json(json),
    ))
}

#[derive(Deserialize)]
pub struct DNSParams {
    name_or_identity: NameOrIdentity,
}

#[derive(Deserialize)]
pub struct DNSQueryParams {}

pub async fn get_identity<S: ControlStateDelegate>(
    State(ctx): State<S>,
    Path(DNSParams { name_or_identity }): Path<DNSParams>,
    Query(DNSQueryParams {}): Query<DNSQueryParams>,
) -> axum::response::Result<impl IntoResponse> {
    let identity = name_or_identity.resolve(&ctx).await?;
    Ok(identity.to_string())
}

pub async fn get_names<S: ControlStateDelegate>(
    State(ctx): State<S>,
    Extension(ResolvedDatabase(database)): Extension<ResolvedDatabase>,
) -> axum::response::Result<impl IntoResponse> {
    let database_identity = database.database_identity;

    let names = ctx
        .reverse_lookup(&database_identity)
        .await
        .map_err(log_and_500)?
        .into_iter()
        .filter_map(|x| String::from(x).try_into().ok())
        .collect();

    let response = name::GetNamesResponse { names };
    Ok(axum::Json(response))
}

#[derive(Deserialize)]
pub struct ResetDatabaseParams {
    name_or_identity: NameOrIdentity,
}

#[derive(Deserialize)]
pub struct ResetDatabaseQueryParams {
    num_replicas: Option<usize>,
    #[serde(default)]
    host_type: HostType,
}

pub async fn reset<S: NodeDelegate + ControlStateDelegate + Authorization>(
    State(ctx): State<S>,
    Extension(ResolvedDatabase(database)): Extension<ResolvedDatabase>,
    Path(ResetDatabaseParams { name_or_identity }): Path<ResetDatabaseParams>,
    Query(ResetDatabaseQueryParams {
        num_replicas,
        host_type,
    }): Query<ResetDatabaseQueryParams>,
    Extension(auth): Extension<SpacetimeAuth>,
    TypedHeader(SpacetimeEnvironment(environment)): TypedHeader<SpacetimeEnvironment>,
    program_bytes: Bytes,
) -> axum::response::Result<axum::Json<PublishResult>> {
    let database_identity = database.database_identity;

    ctx.authorize_action(auth.claims.identity, database.database_identity, Action::ResetDatabase)
        .await?;

    if ctx.is_database_locked(&database_identity).await.map_err(log_and_500)? {
        return Err((
            StatusCode::FORBIDDEN,
            "Database is locked and cannot be reset with --delete-data. Run `spacetime unlock` first.",
        )
            .into());
    }

    let num_replicas = num_replicas.map(validate_replication_factor).transpose()?.flatten();
    ctx.reset_database(
        &auth.claims.identity,
        DatabaseResetDef {
            database_identity,
            // An empty body resets the database but keeps the installed module.
            program_bytes: (!program_bytes.is_empty()).then_some(program_bytes),
            num_replicas,
            host_type: Some(host_type),
        },
        environment,
    )
    .await
    .map_err(publish_error)?;

    Ok(axum::Json(PublishResult::Success {
        domain: name_or_identity.name().cloned(),
        database_identity,
        op: PublishOp::Updated,
    }))
}

#[derive(Deserialize)]
pub struct PublishDatabaseParams {
    name_or_identity: Option<NameOrIdentity>,
}

#[derive(Deserialize)]
pub struct PublishDatabaseQueryParams {
    #[serde(default)]
    clear: bool,
    num_replicas: Option<usize>,
    /// [`Hash`] of [`MigrationToken`]` to be checked if `MigrationPolicy::BreakClients` is set.
    ///
    /// Users obtain such a hash via the `/database/:name_or_identity/pre-publish POST` route.
    /// This is a safeguard to require explicit approval for updates which will break clients.
    token: Option<Hash>,
    #[serde(default)]
    policy: MigrationPolicy,
    #[serde(default)]
    host_type: HostType,
    parent: Option<NameOrIdentity>,
    #[serde(alias = "org")]
    organization: Option<NameOrIdentity>,
    /// Duration to wait for a database update to become confirmed (i.e. durable).
    ///
    /// The value is parsed via the `humantime` crate, e.g. "1m", "23s", "5min".
    ///
    /// If not given, defaults to [default_update_confirmation_timeout].
    /// The maximum timeout is capped by [MAX_UPDATE_CONFIRMATION_TIMEOUT].
    ///
    /// The parameter has no effect when creating a new database.
    #[serde(with = "humantime_duration", default = "default_update_confirmation_timeout")]
    update_confirmation_timeout: Duration,
}

/// Default timeout for a database update to become confirmed / durable.
///
/// Currently, the value is 5s.
const fn default_update_confirmation_timeout() -> Duration {
    Duration::from_secs(5)
}

/// Maximum timeout for a database update to become confirmed / durable.
///
/// If a replication group doesn't converge within this time span, it is
/// probably not making progress at all.
///
/// Currently, the value is 5min.
const MAX_UPDATE_CONFIRMATION_TIMEOUT: Duration = Duration::from_secs(5 * 60);

pub async fn publish<S: NodeDelegate + ControlStateDelegate + Authorization>(
    State(ctx): State<S>,
    Path(PublishDatabaseParams { name_or_identity }): Path<PublishDatabaseParams>,
    Query(PublishDatabaseQueryParams {
        clear,
        num_replicas,
        token,
        policy,
        host_type,
        parent,
        organization,
        update_confirmation_timeout: confirmation_timeout,
    }): Query<PublishDatabaseQueryParams>,
    TypedHeader(SpacetimeEnvironment(environment)): TypedHeader<SpacetimeEnvironment>,
    TypedHeader(SpacetimeEnvironmentRemove(environment_remove)): TypedHeader<SpacetimeEnvironmentRemove>,
    Extension(auth): Extension<SpacetimeAuth>,
    program_bytes: Bytes,
) -> axum::response::Result<axum::Json<PublishResult>> {
    // If `clear`, check that the database exists and delegate to `reset`.
    // If it doesn't exist, ignore the `clear` parameter.
    // TODO: Replace with actual redirect at the next possible version bump.
    if clear {
        let name_or_identity = name_or_identity
            .as_ref()
            .ok_or_else(|| bad_request("Clear database requires database name or identity".into()))?;
        let database_identity = name_or_identity.try_resolve(&ctx).await.map_err(log_and_500)?;
        if let Ok(identity) = database_identity {
            let database = ctx.get_database_by_identity(&identity).await.map_err(log_and_500)?;
            if let Some(database) = database {
                if parent.is_some() {
                    return Err(bad_request(
                        "Setting the parent of an existing database is not supported".into(),
                    ));
                }

                return self::reset(
                    State(ctx),
                    Extension(ResolvedDatabase(database)),
                    Path(ResetDatabaseParams {
                        name_or_identity: name_or_identity.clone(),
                    }),
                    Query(ResetDatabaseQueryParams {
                        num_replicas,
                        host_type,
                    }),
                    Extension(auth),
                    TypedHeader(SpacetimeEnvironment(environment)),
                    program_bytes,
                )
                .await;
            }
        }
    }

    if name_or_identity.is_none() && environment_remove != EnvironmentRemove::No {
        return Err(bad_request(
            "cannot specify spacetime-environment-remove without an existing database".into(),
        ));
    }

    // Resolve the target, allocating an identity if needed. Defer name registration
    // until publication permissions have been checked.
    let (database_identity, name_to_register) = match name_or_identity.as_ref() {
        Some(target) => match target.try_resolve(&ctx).await.map_err(log_and_500)? {
            Ok(identity) => (identity, None),
            Err(name) => {
                allow_creation(&auth)?;
                let database_auth = SpacetimeAuth::alloc(&ctx).await?;
                (database_auth.claims.identity, Some(name))
            }
        },
        None => {
            let database_auth = SpacetimeAuth::alloc(&ctx).await?;
            (database_auth.claims.identity, None)
        }
    };
    let maybe_parent_database_identity = match parent.as_ref() {
        None => None,
        Some(parent) => parent.resolve(&ctx).await.map(Some)?,
    };
    let maybe_org_identity = match organization.as_ref() {
        None => None,
        Some(org) => org.resolve_namespace_owner(&ctx).await.map(Some)?,
    };

    // Check that the replication factor looks somewhat sane.
    let num_replicas = num_replicas.map(validate_replication_factor).transpose()?.flatten();

    log::trace!("Publishing to the identity: {}", database_identity.to_hex());

    // Check if the database already exists.
    let existing = ctx
        .get_database_by_identity(&database_identity)
        .await
        .map_err(log_and_500)?;
    match existing.as_ref() {
        None => {
            match name_or_identity.as_ref() {
                Some(NameOrIdentity::Identity(_)) => {
                    return Err(bad_request("Cannot create a database at a supplied identity".into()));
                }
                Some(NameOrIdentity::Name(name)) if name_to_register.is_none() => {
                    // Deleted databases retain their name and namespace owner.
                    // Reusing the identity requires that owner, not merely
                    // permission to create a new database.
                    let owner = ctx.lookup_namespace_owner(name.as_ref()).await.map_err(log_and_500)?;
                    if owner != Some(auth.claims.identity) {
                        return Err((StatusCode::FORBIDDEN, "Only the name owner can recreate this database").into());
                    }
                }
                Some(NameOrIdentity::Name(_)) | None => {}
            }
            allow_creation(&auth)?;
            ctx.authorize_action(
                auth.claims.identity,
                database_identity,
                Action::CreateDatabase {
                    parent: maybe_parent_database_identity,
                    organization: maybe_org_identity,
                },
            )
            .await?;
        }
        Some(database) => {
            ctx.authorize_action(auth.claims.identity, database.database_identity, Action::UpdateDatabase)
                .await?;
        }
    }

    // Reserve a new name only after checking publication permissions.
    if let Some(name) = name_to_register {
        create_name(&ctx, &auth, &database_identity, name).await?;
    }

    // Indicate in the response whether we created or updated the database.
    let publish_op = if existing.is_some() {
        PublishOp::Updated
    } else {
        PublishOp::Created
    };
    // If a parent is given, resolve to an existing database.
    let parent = if let Some(name_or_identity) = parent {
        let identity = name_or_identity
            .resolve(&ctx)
            .await
            .map_err(|_| bad_request(format!("Parent database {name_or_identity} not found").into()))?;
        Some(identity)
    } else {
        None
    };

    let schema_migration_policy = schema_migration_policy(policy, token)?;
    let maybe_updated = ctx
        .publish_database(
            &auth.claims.identity,
            DatabaseDef {
                database_identity,
                program_bytes,
                num_replicas,
                host_type,
                parent,
                organization: maybe_org_identity,
            },
            schema_migration_policy,
            EnvironmentUpdate {
                values: environment,
                remove: environment_remove,
            },
        )
        .await
        .map_err(publish_error)?;

    let success = || {
        axum::Json(PublishResult::Success {
            domain: name_or_identity.as_ref().and_then(NameOrIdentity::name).cloned(),
            database_identity,
            op: publish_op,
        })
    };
    match maybe_updated {
        Some(UpdateDatabaseResult::AutoMigrateError(errs)) => {
            Err(bad_request(format!("Database update rejected: {errs}").into()))
        }
        Some(UpdateDatabaseResult::ErrorExecutingMigration(err)) => Err(publish_migration_error(err)),
        None | Some(UpdateDatabaseResult::NoUpdateNeeded) => Ok(success()),
        Some(
            UpdateDatabaseResult::UpdatePerformed {
                tx_offset,
                durable_offset,
            }
            | UpdateDatabaseResult::UpdatePerformedWithClientDisconnect {
                tx_offset,
                durable_offset,
            },
        ) => {
            confirm_update(tx_offset, durable_offset, confirmation_timeout).await?;
            Ok(success())
        }
    }
}

/// Waits until the update committed at `tx_offset` is durable, so that a crash
/// after we respond cannot lose an update we reported as successful.
async fn confirm_update(
    tx_offset: TransactionOffset,
    durable_offset: Option<DurableOffset>,
    confirmation_timeout: Duration,
) -> Result<(), UpdateConfirmationError> {
    timeout(confirmation_timeout.min(MAX_UPDATE_CONFIRMATION_TIMEOUT), async {
        let tx_offset = tx_offset.await?;
        if let Some(mut durable_offset) = durable_offset {
            durable_offset.wait_for(tx_offset).await?;
        }

        Ok::<_, UpdateConfirmationError>(())
    })
    .await
    .map_err(Into::into)
    .flatten()
}

#[derive(From)]
enum UpdateConfirmationError {
    Cancelled(oneshot::error::RecvError),
    Crashed(DurabilityExited),
    Timeout(Elapsed),
}

impl From<UpdateConfirmationError> for ErrorResponse {
    fn from(e: UpdateConfirmationError) -> Self {
        match e {
            UpdateConfirmationError::Cancelled(_) => (
                StatusCode::SERVICE_UNAVAILABLE,
                "Database update failed: transaction was cancelled",
            ),
            UpdateConfirmationError::Crashed(_) => (
                StatusCode::SERVICE_UNAVAILABLE,
                "Database update failed: database crashed while waiting for transaction confirmation",
            ),
            UpdateConfirmationError::Timeout(_) => (
                StatusCode::GATEWAY_TIMEOUT,
                "Database update failed: timeout waiting for transaction confirmation",
            ),
        }
        .into()
    }
}

/// Try to register `name` for database `database_identity`.
async fn create_name(
    ctx: &(impl NodeDelegate + ControlStateDelegate),
    auth: &SpacetimeAuth,
    database_identity: &Identity,
    name: &DatabaseName,
) -> axum::response::Result<()> {
    let tld: name::Tld = name.clone().into();
    let tld = match ctx
        .register_tld(&auth.claims.identity, tld)
        .await
        .map_err(log_and_500)?
    {
        name::RegisterTldResult::Success { domain } | name::RegisterTldResult::AlreadyRegistered { domain } => domain,
        name::RegisterTldResult::Unauthorized { .. } => {
            return Err((
                StatusCode::UNAUTHORIZED,
                axum::Json(PublishResult::PermissionDenied { name: name.clone() }),
            )
                .into())
        }
    };
    let res = ctx
        .create_dns_record(&auth.claims.identity, &tld.into(), database_identity)
        .await
        .map_err(log_and_500)?;
    match res {
        name::InsertDomainResult::Success { .. } => Ok(()),
        name::InsertDomainResult::TldNotRegistered { .. } | name::InsertDomainResult::PermissionDenied { .. } => {
            Err(log_and_500("impossible: we just registered the tld"))
        }
        name::InsertDomainResult::OtherError(e) => Err(log_and_500(e)),
    }
}

fn schema_migration_policy(
    policy: MigrationPolicy,
    token: Option<Hash>,
) -> axum::response::Result<SchemaMigrationPolicy> {
    const MISSING_TOKEN: &str = "Migration policy is set to `BreakClients`, but no migration token was provided.";

    match policy {
        MigrationPolicy::BreakClients => token
            .map(SchemaMigrationPolicy::BreakClients)
            .ok_or_else(|| bad_request(MISSING_TOKEN.into())),
        MigrationPolicy::Compatible => Ok(SchemaMigrationPolicy::Compatible),
    }
}

fn validate_replication_factor(n: usize) -> Result<Option<NonZeroU8>, ErrorResponse> {
    let n = u8::try_from(n).map_err(|_| bad_request(format!("Replication factor {n} out of bounds").into()))?;
    Ok(NonZeroU8::new(n))
}

fn bad_request(message: Cow<'static, str>) -> ErrorResponse {
    (StatusCode::BAD_REQUEST, message).into()
}

#[derive(serde::Deserialize)]
pub struct PrePublishQueryParams {
    #[serde(default)]
    style: PrettyPrintStyle,
    #[serde(default)]
    host_type: HostType,
}

pub async fn pre_publish<S: NodeDelegate + ControlStateDelegate + Authorization>(
    State(ctx): State<S>,
    Extension(ResolvedDatabase(database)): Extension<ResolvedDatabase>,
    Query(PrePublishQueryParams { style, host_type }): Query<PrePublishQueryParams>,
    Extension(auth): Extension<SpacetimeAuth>,
    program_bytes: Bytes,
) -> axum::response::Result<axum::Json<PrePublishResult>> {
    let database_identity = database.database_identity;

    // User should not be able to print migration plans for a database that they do not own
    ctx.authorize_action(auth.claims.identity, database_identity, Action::UpdateDatabase)
        .await?;

    let style = match style {
        PrettyPrintStyle::NoColor => AutoMigratePrettyPrintStyle::NoColor,
        PrettyPrintStyle::AnsiColor => AutoMigratePrettyPrintStyle::AnsiColor,
    };

    debug!("planning migration for database {database_identity}");
    let migrate_plan = ctx
        .migrate_plan(
            DatabaseDef {
                database_identity,
                program_bytes,
                num_replicas: None,
                host_type,
                parent: None,
                organization: None,
            },
            style,
        )
        .await
        .map_err(log_and_500)?;

    match migrate_plan {
        MigratePlanResult::Success {
            old_module_hash,
            new_module_hash,
            breaks_client,
            plan,
            major_version_upgrade,
        } => {
            debug!(
                "planned auto-migration of database {} from {} to {}",
                database_identity, old_module_hash, new_module_hash
            );
            let token = MigrationToken {
                database_identity,
                old_module_hash,
                new_module_hash,
            }
            .hash();

            Ok(PrePublishResult::AutoMigrate(PrePublishAutoMigrateResult {
                token,
                migrate_plan: plan,
                break_clients: breaks_client,
                major_version_upgrade,
            }))
        }
        MigratePlanResult::AutoMigrationError {
            error: e,
            major_version_upgrade,
        } => {
            info!("database {database_identity} needs manual migration");
            Ok(PrePublishResult::ManualMigrate(PrePublishManualMigrateResult {
                reason: e.to_string(),
                major_version_upgrade,
            }))
        }
    }
    .map(axum::Json)
}

#[derive(Deserialize)]
pub struct DeleteDatabaseParams {
    pub name_or_identity: NameOrIdentity,
}

pub async fn delete_database<S: ControlStateDelegate + Authorization>(
    State(ctx): State<S>,
    Path(DeleteDatabaseParams { name_or_identity }): Path<DeleteDatabaseParams>,
    Extension(auth): Extension<SpacetimeAuth>,
) -> axum::response::Result<impl IntoResponse> {
    let database_identity = name_or_identity.resolve(&ctx).await?;
    let Some(_database) = worker_ctx_find_database(&ctx, &database_identity).await? else {
        return Ok(());
    };

    ctx.authorize_action(auth.claims.identity, database_identity, Action::DeleteDatabase)
        .await?;

    if ctx.is_database_locked(&database_identity).await.map_err(log_and_500)? {
        return Err((
            StatusCode::FORBIDDEN,
            "Database is locked and cannot be deleted. Run `spacetime unlock` first.",
        )
            .into());
    }

    ctx.delete_database(&auth.claims.identity, &database_identity)
        .await
        .map_err(log_and_500)?;

    Ok(())
}

pub async fn lock_database<S: ControlStateDelegate + Authorization>(
    State(ctx): State<S>,
    Extension(ResolvedDatabase(database)): Extension<ResolvedDatabase>,
    Extension(auth): Extension<SpacetimeAuth>,
) -> axum::response::Result<impl IntoResponse> {
    let database_identity = database.database_identity;

    ctx.authorize_action(auth.claims.identity, database_identity, Action::DeleteDatabase)
        .await?;

    ctx.set_database_lock(&auth.claims.identity, &database_identity, true)
        .await
        .map_err(log_and_500)?;

    Ok(())
}

pub async fn unlock_database<S: ControlStateDelegate + Authorization>(
    State(ctx): State<S>,
    Extension(ResolvedDatabase(database)): Extension<ResolvedDatabase>,
    Extension(auth): Extension<SpacetimeAuth>,
) -> axum::response::Result<impl IntoResponse> {
    let database_identity = database.database_identity;

    ctx.authorize_action(auth.claims.identity, database_identity, Action::DeleteDatabase)
        .await?;

    ctx.set_database_lock(&auth.claims.identity, &database_identity, false)
        .await
        .map_err(log_and_500)?;

    Ok(())
}

pub async fn add_name<S: ControlStateDelegate>(
    State(ctx): State<S>,
    Extension(ResolvedDatabase(database)): Extension<ResolvedDatabase>,
    Extension(auth): Extension<SpacetimeAuth>,
    name: String,
) -> axum::response::Result<impl IntoResponse> {
    let name = DatabaseName::try_from(name).map_err(|err| (StatusCode::BAD_REQUEST, err.to_string()))?;
    let database_identity = database.database_identity;

    let response = ctx
        .create_dns_record(&auth.claims.identity, &name.into(), &database_identity)
        .await
        // TODO: better error code handling
        .map_err(log_and_500)?;

    let code = match response {
        name::InsertDomainResult::Success { .. } => StatusCode::OK,
        name::InsertDomainResult::TldNotRegistered { .. } => StatusCode::BAD_REQUEST,
        name::InsertDomainResult::PermissionDenied { .. } => StatusCode::UNAUTHORIZED,
        name::InsertDomainResult::OtherError(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };

    Ok((code, axum::Json(response)))
}

pub async fn set_names<S: ControlStateDelegate + Authorization>(
    State(ctx): State<S>,
    Extension(ResolvedDatabase(database)): Extension<ResolvedDatabase>,
    Extension(auth): Extension<SpacetimeAuth>,
    names: axum::Json<Vec<String>>,
) -> axum::response::Result<impl IntoResponse> {
    let validated_names = names
        .0
        .into_iter()
        .map(|s| DatabaseName::from_str(&s).map(DomainName::from).map_err(|e| (s, e)))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|(input, e)| (StatusCode::BAD_REQUEST, format!("Error parsing `{input}`: {e}")))?;

    let database_identity = database.database_identity;

    ctx.authorize_action(auth.claims.identity, database.database_identity, Action::RenameDatabase)
        .await
        .map_err(|e| match e {
            Unauthorized::Unauthorized { .. } => (
                StatusCode::UNAUTHORIZED,
                axum::Json(name::SetDomainsResult::NotYourDatabase {
                    database: database.database_identity,
                }),
            )
                .into(),
            Unauthorized::InternalError(e) => log_and_500(e),
        })?;

    for name in &validated_names {
        if ctx
            .lookup_database_identity(name.as_str())
            .await
            .map_err(log_and_500)?
            .is_some()
        {
            return Ok((
                StatusCode::BAD_REQUEST,
                axum::Json(name::SetDomainsResult::OtherError(format!(
                    "Cannot rename to {} because it already is in use.",
                    name.as_str()
                ))),
            ));
        }
    }

    let response = ctx
        .replace_dns_records(&database_identity, &database.owner_identity, &validated_names)
        .await
        .map_err(log_and_500)?;
    let status = match response {
        name::SetDomainsResult::Success => StatusCode::OK,
        name::SetDomainsResult::PermissionDenied { .. }
        | name::SetDomainsResult::PermissionDeniedOnAny { .. }
        | name::SetDomainsResult::NotYourDatabase { .. } => StatusCode::UNAUTHORIZED,
        name::SetDomainsResult::DatabaseNotFound => StatusCode::NOT_FOUND,
        name::SetDomainsResult::OtherError(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };

    Ok((status, axum::Json(response)))
}

/// Returns the database's view of the current time,
/// as a SATS-JSON encoded [`Timestamp`].
///
/// Takes a particular database as an argument
/// because in a clusterized SpacetimeDB-cloud deployment,
/// this request will be routed to the node running the requested database.
async fn get_timestamp(
    Extension(ResolvedDatabase(_database)): Extension<ResolvedDatabase>,
) -> axum::response::Result<impl IntoResponse> {
    Ok(axum::Json(sats::serde::SerdeWrapper(Timestamp::now())).into_response())
}

/// This struct allows the edition to customize `/database` routes more meticulously.
pub struct DatabaseRoutes<S> {
    /// POST /database
    pub root_post: MethodRouter<S>,
    /// PUT: /database/:name_or_identity
    pub db_put: MethodRouter<S>,
    /// GET: /database/:name_or_identity
    pub db_get: MethodRouter<S>,
    /// DELETE: /database/:name_or_identity
    pub db_delete: MethodRouter<S>,
    /// GET: /database/:name_or_identity/names
    pub names_get: MethodRouter<S>,
    /// POST: /database/:name_or_identity/names
    pub names_post: MethodRouter<S>,
    /// PUT: /database/:name_or_identity/names
    pub names_put: MethodRouter<S>,
    /// GET: /database/:name_or_identity/identity
    pub identity_get: MethodRouter<S>,
    /// GET: /database/:name_or_identity/subscribe
    pub subscribe_get: MethodRouter<S>,
    /// POST: /database/:name_or_identity/call/:reducer
    pub call_reducer_procedure_post: MethodRouter<S>,
    /// POST: /database/:name_or_identity/call-from-database/:reducer
    pub call_from_database_post: MethodRouter<S>,
    /// GET: /database/:name_or_identity/schema
    pub schema_get: MethodRouter<S>,
    /// GET: /database/:name_or_identity/environment
    pub environment_get: MethodRouter<S>,
    /// PUT: /database/:name_or_identity/environment
    pub environment_put: MethodRouter<S>,
    /// PATCH: /database/:name_or_identity/environment
    pub environment_patch: MethodRouter<S>,
    /// GET: /database/:name_or_identity/logs
    pub logs_get: MethodRouter<S>,
    /// POST: /database/:name_or_identity/sql
    pub sql_post: MethodRouter<S>,
    /// POST: /database/:name_or_identity/mcp
    pub mcp_post: MethodRouter<S>,
    /// POST: /database/:name_or_identity/pre-publish
    pub pre_publish: MethodRouter<S>,
    /// PUT: /database/:name_or_identity/reset
    pub db_reset: MethodRouter<S>,
    /// GET: /database/: name_or_identity/unstable/timestamp
    pub timestamp_get: MethodRouter<S>,
    /// POST: /database/:name_or_identity/lock
    pub lock_post: MethodRouter<S>,
    /// POST: /database/:name_or_identity/unlock
    pub unlock_post: MethodRouter<S>,
    /// ANY: /database/:name_or_identity/route
    pub http_route_root: MethodRouter<S>,
    /// ANY: /database/:name_or_identity/route/
    pub http_route_root_slash: MethodRouter<S>,
    /// ANY: /database/:name_or_identity/route/*path
    pub http_route: MethodRouter<S>,
    /// POST: /database/:name_or_identity/files
    pub files_post: MethodRouter<S>,
    /// GET, HEAD: /database/:name_or_identity/files/:file_ref
    pub file_get: MethodRouter<S>,
    /// DELETE: /database/:name_or_identity/files/:file_ref
    pub file_delete: MethodRouter<S>,
    /// GET: /database/:name_or_identity/files/:file_ref/metadata
    pub file_metadata_get: MethodRouter<S>,
    /// GET: /database/:name_or_identity/files/uploads/:key
    pub file_upload_get: MethodRouter<S>,
}

impl<S> Default for DatabaseRoutes<S>
where
    S: NodeDelegate + ControlStateDelegate + HasWebSocketOptions + Authorization + Clone + 'static,
{
    fn default() -> Self {
        use axum::routing::{any, delete, get, patch, post, put};
        Self {
            root_post: post(publish::<S>),
            db_put: put(publish::<S>),
            db_get: get(db_info::<S>),
            db_delete: delete(delete_database::<S>),
            names_get: get(get_names::<S>),
            names_post: post(add_name::<S>),
            names_put: put(set_names::<S>),
            identity_get: get(get_identity::<S>),
            subscribe_get: get(handle_websocket::<S>),
            call_reducer_procedure_post: post(call::<S>),
            call_from_database_post: post(call_from_database::<S>),
            schema_get: get(schema::<S>),
            environment_get: get(environment_metadata::<S>),
            environment_put: put(environment_set::<S>),
            environment_patch: patch(environment_patch::<S>),
            logs_get: get(logs::<S>),
            sql_post: post(sql::<S>),
            mcp_post: post(crate::routes::mcp::mcp::<S>),
            pre_publish: post(pre_publish::<S>),
            db_reset: put(reset::<S>),
            timestamp_get: get(get_timestamp),
            lock_post: post(lock_database::<S>),
            unlock_post: post(unlock_database::<S>),
            http_route_root: any(handle_http_route_root::<S>),
            http_route_root_slash: any(handle_http_route_root_slash::<S>),
            http_route: any(handle_http_route::<S>),
            files_post: post(super::files::upload::<S>),
            file_get: get(super::files::download::<S>),
            file_delete: delete(super::files::delete::<S>),
            file_metadata_get: get(super::files::metadata::<S>),
            file_upload_get: get(super::files::completed_upload::<S>),
        }
    }
}

impl<S> DatabaseRoutes<S>
where
    S: NodeDelegate + ControlStateDelegate + Authorization + Clone + 'static,
{
    pub fn into_router(self, ctx: S) -> axum::Router<S> {
        let resolving_egress_metrics_middleware = axum::middleware::from_fn_with_state(
            ctx.clone(),
            resolve_database_name_and_count_response_egress_middleware::<S>,
        );

        let counted_db_router = axum::Router::<S>::new()
            .route("/", self.db_get)
            .route("/names", self.names_get)
            .route("/names", self.names_post)
            .route("/names", self.names_put)
            .route("/call/:reducer", self.call_reducer_procedure_post)
            .route("/schema", self.schema_get)
            .route("/environment", self.environment_get)
            .route("/environment", self.environment_put)
            .route("/environment", self.environment_patch)
            .route("/logs", self.logs_get)
            .route("/sql", self.sql_post)
            .route("/mcp", self.mcp_post)
            .route("/unstable/timestamp", self.timestamp_get)
            .route("/pre_publish", self.pre_publish)
            .route("/reset", self.db_reset)
            .route("/lock", self.lock_post)
            .route("/unlock", self.unlock_post)
            .route_layer(resolving_egress_metrics_middleware.clone());

        // Publishing can create a database for a new name, so it bypasses existing-database resolution.
        // Publish operations are infrequent and the responses are small, so we don't mind that we don't measure them.
        let db_router = counted_db_router.route("/", self.db_put);

        // These routes have different behavior on a non-existent database than a 404,
        // and so resolve the database themselves rather than having the middleware do so.
        // Like publish, these operations are infrequent and the responses are small,
        // so we don't mind that we don't measure them.
        let db_router = db_router
            .route("/", self.db_delete)
            .route("/identity", self.identity_get);

        // Add the subscribe route after `resolving_egress_metrics_middleware`
        // so that its egress bytes don't get counted into `http_response_size_bytes`;
        // we have different metrics tracking WebSocket message size.
        let db_router = db_router.route("/subscribe", self.subscribe_get);

        let authed_root_router = axum::Router::new().route(
            "/",
            self.root_post.layer(axum::middleware::from_fn_with_state(
                ctx.clone(),
                anon_auth_middleware::<S>,
            )),
        );

        // Authenticate IDC separately: there is no anonymous fallback and no module-visible JWT.
        let idc_router = axum::Router::<S>::new()
            .route(
                "/:name_or_identity/call-from-database/:reducer",
                self.call_from_database_post,
            )
            .route_layer(axum::middleware::from_fn_with_state(
                ctx.clone(),
                crate::auth::idc_auth_middleware::<S>,
            ))
            .route_layer(resolving_egress_metrics_middleware.clone());

        let authed_named_router = axum::Router::new()
            .nest("/:name_or_identity", db_router)
            .route_layer(axum::middleware::from_fn_with_state(ctx, anon_auth_middleware::<S>));

        // NOTE: HTTP route handlers are intentionally unauthenticated so they can accept
        // webhooks and other requests from outside the SpacetimeDB auth ecosystem.
        // This route must bypass `anon_auth_middleware` entirely so invalid/missing
        // Authorization headers do not trigger early rejection or attach SpacetimeAuth.
        // Keep these routes merged separately from the authenticated database router.
        let http_route_router = axum::Router::<S>::new()
            .route("/:name_or_identity/route", self.http_route_root)
            .route("/:name_or_identity/route/", self.http_route_root_slash)
            .route("/:name_or_identity/route/*path", self.http_route)
            .route_layer(resolving_egress_metrics_middleware.clone());
        // File routes authorize themselves: downloads by the `FileRef` in the URL,
        // and uploads by an optional `Authorization` header or `?token=`.
        let files_router = axum::Router::<S>::new()
            .route("/:name_or_identity/files", self.files_post)
            .route("/:name_or_identity/files/:file_ref", self.file_get)
            .route("/:name_or_identity/files/:file_ref", self.file_delete)
            .route("/:name_or_identity/files/:file_ref/metadata", self.file_metadata_get)
            .route("/:name_or_identity/files/uploads/:key", self.file_upload_get)
            .route_layer(resolving_egress_metrics_middleware);

        axum::Router::new()
            .merge(authed_root_router)
            .merge(authed_named_router)
            .merge(idc_router)
            .merge(http_route_router)
            .merge(files_router)
    }
}

/// Counts a response's headers and body into `spacetime_http_response_size_bytes_total`,
/// attributed to `database_identity`
pub(crate) fn count_response_egress(
    database_identity: Identity,
    response: axum::response::Response,
) -> axum::response::Response {
    let (parts, body) = response.into_parts();

    // Count the number of bytes used by the headers.
    // For guest-defined routes bound to HTTP handlers, these may be arbitrarily large and are worth billing for;
    // for built-in routes they will be small and it doesn't really matter one way or another whether we do or don't bill.
    // N.b. headers installed by other middleware may or may not be counted here,
    // depending on the order in which the middleware applies.
    let header_bytes: usize = parts
        .headers
        .iter()
        .map(|(name, value)| name.as_str().len() + value.as_bytes().len())
        .sum();

    let counter = DB_METRICS
        .http_response_size_bytes
        .with_label_values(&database_identity);
    counter.inc_by(header_bytes as u64);

    // `/logs?follow=true` can stream indefinitely.
    // Counting frames as they are emitted preserves streaming behavior and avoids buffering the response.
    let body = body.map_frame(move |frame| {
        if let Some(data) = frame.data_ref() {
            counter.inc_by(data.len() as u64);
        }
        frame
    });

    axum::response::Response::from_parts(parts, Body::new(body))
}

/// Resolves an existing database, attaches it as [`ResolvedDatabase`],
/// and counts response bytes in the metric `spacetime_http_response_size_bytes_total`.
///
/// This middleware returns established name and database `404`s before the handler runs.
/// It is intended for HTTP routes that require an existing database,
/// except WebSocket `subscribe`, whose egress is measured separately.
async fn resolve_database_name_and_count_response_egress_middleware<S>(
    State(worker_ctx): State<S>,
    Path(DatabaseParam { name_or_identity }): Path<DatabaseParam>,
    mut request: Request,
    next: axum::middleware::Next,
) -> axum::response::Result<axum::response::Response>
where
    S: ControlStateDelegate + Clone + Send + Sync + 'static,
{
    let database = match find_database_or_404(&worker_ctx, name_or_identity).await {
        Ok(database) => database,
        Err(err) => {
            // Fully drain the request before responding
            // so clients uploading a body receive the HTTP error
            // instead of a broken pipe from a connection closed mid-upload.
            while let Some(Ok(_)) = request.body_mut().frame().await {}
            return Err(err);
        }
    };
    request.extensions_mut().insert(ResolvedDatabase(database.clone()));

    let response = next.run(request).await;

    Ok(count_response_egress(database.database_identity, response))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::JwtAuthProvider;
    use crate::routes::subscribe::{HasWebSocketOptions, WebSocketOptions};
    use crate::routes::{identity::IdentityRoutes, router_with_root_routes, RootRoutes};
    use crate::{
        Action, Authorization, ControlStateReadAccess, ControlStateWriteAccess, MaybeMisdirected, Unauthorized,
    };
    use async_trait::async_trait;
    use axum::body::{Body, Bytes};
    use http::Request;
    use spacetimedb::auth::identity::{JwtError, JwtErrorKind, SpacetimeIdentityClaims};
    use spacetimedb::auth::token_validation::{TokenSigner, TokenValidationError, TokenValidator};
    use spacetimedb::client::ClientActorIndex;
    use spacetimedb::energy::{EnergyBalance, EnergyQuanta};
    use spacetimedb::host::module_host::UpdateEnvironmentResult;
    use spacetimedb::identity::AuthCtx;
    use spacetimedb::messages::control_db::{Database, Node, Replica};
    use spacetimedb_client_api_messages::name::{
        DomainName, InsertDomainResult, RegisterTldResult, SetDomainsResult, Tld,
    };
    use spacetimedb_lib::environment::EnvironmentMap;
    use spacetimedb_lib::Hash;
    use spacetimedb_paths::server::ModuleLogsDir;
    use spacetimedb_paths::FromPathUnchecked;
    use spacetimedb_schema::auto_migrate::{MigrationPolicy, PrettyPrintStyle};
    use std::collections::HashMap;
    use std::convert::Infallible;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use tower::util::ServiceExt;

    #[test]
    fn idc_signature_hash_query_uses_digest_hex() {
        let hash = spacetimedb_lib::hash_bytes(b"signature query test");
        let uri = format!("/call_from_database?stream_id=1&seq=1&signature_hash={hash}")
            .parse()
            .unwrap();
        let Query(query) = Query::<CallFromDatabaseQuery>::try_from_uri(&uri).unwrap();
        assert_eq!(query.signature_hash, hash);
        assert_eq!(query.ack_prefix, 0);

        for suffix in [
            String::new(),
            "&signature_hash=invalid".into(),
            "&signature_hash=00".into(),
            format!("&signature_hash={hash}00"),
        ] {
            let uri = format!("/call_from_database?stream_id=1&seq=1{suffix}")
                .parse()
                .unwrap();
            assert!(Query::<CallFromDatabaseQuery>::try_from_uri(&uri).is_err());
        }
    }

    #[test]
    fn idc_outcome_response_uses_terminal_status_codes() {
        let receiver = Identity::ZERO;
        for (outcome, stored_status, expected) in [
            (
                ReducerOutcome::Committed,
                StInboundMsgResultStatus::Ok,
                IdcResponse::Success(Bytes::new()),
            ),
            (
                ReducerOutcome::Failed(Box::new("rejected".into())),
                StInboundMsgResultStatus::Err,
                IdcResponse::TerminalError(Bytes::from_static(b"rejected")),
            ),
            (
                ReducerOutcome::BudgetExceeded,
                StInboundMsgResultStatus::BudgetExceeded,
                IdcResponse::BudgetExceeded(Bytes::from_static(b"Module energy budget exhausted.")),
            ),
        ] {
            // Decode this the same way the sender does.
            let response = idc_reducer_outcome_response(&receiver, "receive", outcome);
            let (status, body) = response.into_http_parts();
            assert_eq!(IdcResponse::from_http_parts(status, body.clone()), expected);
            let replay = idc_stored_outcome_response(stored_status, body);
            assert_eq!(replay, expected);
        }
    }

    #[test]
    fn idc_call_errors_leave_delivery_pending() {
        use spacetimedb::host::module_host::NoSuchModule;

        for (error, expected_status) in [
            (
                IdcDeliveryFailure::NoSuchModule(NoSuchModule),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (
                IdcDeliveryFailure::Datastore(spacetimedb::error::DBError::Other(anyhow::anyhow!("write failed"))),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (
                IdcDeliveryFailure::OutOfOrder { expected: 1, actual: 2 },
                StatusCode::TOO_EARLY,
            ),
            (
                IdcDeliveryFailure::Internal("commit failed".into()),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
        ] {
            let expected_body = error.to_string();
            let response = map_idc_call_error(error, "receive");
            let (status, body) = response.clone().into_http_parts();
            assert_eq!(status, expected_status);
            assert_eq!(body.as_ref(), expected_body.as_bytes());
            assert_eq!(
                IdcResponse::from_http_parts(status, body),
                IdcResponse::DeliveryError(response)
            );
        }
    }

    #[tokio::test]
    async fn idc_responses_wait_until_the_result_is_durable() {
        use spacetimedb::energy::FunctionBudget;
        use spacetimedb::host::module_host::IdcStoredReducerOutcome;
        use std::pin::pin;
        use std::task::Poll;
        use tokio::sync::watch;

        for (outcome, stored_status, expected) in [
            (
                ReducerOutcome::Committed,
                StInboundMsgResultStatus::Ok,
                IdcResponse::Success(Bytes::new()),
            ),
            (
                ReducerOutcome::Failed(Box::new("rejected".into())),
                StInboundMsgResultStatus::Err,
                IdcResponse::TerminalError(Bytes::from_static(b"rejected")),
            ),
            (
                ReducerOutcome::BudgetExceeded,
                StInboundMsgResultStatus::BudgetExceeded,
                IdcResponse::BudgetExceeded(Bytes::from_static(b"Module energy budget exhausted.")),
            ),
        ] {
            let (durable, rx) = watch::channel(None);
            let (committed, tx_offset) = oneshot::channel();
            let receiver = Identity::ZERO;
            let mut recorded = pin!(idc_call_response(
                &receiver,
                "receive",
                IdcReducerCallOutcome::Recorded(ReducerCallResultWithTxOffset {
                    result: ReducerCallResult {
                        outcome,
                        execution_budget_used: FunctionBudget::ZERO,
                        execution_duration: Duration::ZERO,
                    },
                    tx_offset,
                }),
                Some(rx.clone().into()),
            ));
            assert!(futures::poll!(&mut recorded).is_pending());

            // Commit makes the result readable by a retry, but neither request may reply yet.
            committed.send(7).unwrap();
            let (_, payload) = expected.clone().into_http_parts();
            let mut replayed = pin!(idc_call_response(
                &receiver,
                "receive",
                IdcReducerCallOutcome::Replayed(IdcStoredReducerOutcome {
                    result_status: stored_status,
                    result_payload: payload,
                    tx_offset: 7,
                }),
                Some(rx.into()),
            ));
            assert!(futures::poll!(&mut recorded).is_pending());
            assert!(futures::poll!(&mut replayed).is_pending());

            durable.send_replace(Some(6));
            assert!(futures::poll!(&mut recorded).is_pending());
            assert!(futures::poll!(&mut replayed).is_pending());

            durable.send_replace(Some(7));
            for response in [futures::poll!(recorded), futures::poll!(replayed)] {
                let Poll::Ready(Ok(response)) = response else {
                    panic!("IDC response must be ready once its transaction is durable");
                };
                let status = response.status();
                let body = axum::body::to_bytes(response.into_body(), 1024).await.unwrap();
                assert_eq!(IdcResponse::from_http_parts(status, body), expected);
            }
        }
    }

    #[tokio::test]
    async fn environment_update_reports_success_only_after_confirmation() {
        let performed = |tx_offset| {
            Ok(UpdateEnvironmentResult::UpdatePerformed {
                tx_offset,
                durable_offset: None,
            })
        };

        let (tx, rx) = oneshot::channel();
        tx.send(7).unwrap();
        let response = environment_publish_result(performed(rx)).await.into_response();
        assert_eq!(response.status(), StatusCode::OK);

        // The transaction never reports its offset, so it cannot be confirmed.
        let (tx, rx) = oneshot::channel();
        drop(tx);
        let response = environment_publish_result(performed(rx)).await.into_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn reducer_call_reports_success_only_once_durable() {
        use spacetimedb::energy::FunctionBudget;
        use spacetimedb::subscription::module_subscription_manager::from_tx_offset;
        use std::pin::pin;
        use tokio::sync::watch;

        let call = |outcome, tx_offset| ReducerCallResultWithTxOffset {
            result: ReducerCallResult {
                outcome,
                execution_budget_used: FunctionBudget::ZERO,
                execution_duration: Duration::ZERO,
            },
            tx_offset: from_tx_offset(tx_offset),
        };
        let (durable, rx) = watch::channel(None);

        // A committed call doesn't return until its transaction is durable.
        let mut res = pin!(confirm_reducer_call(
            call(ReducerOutcome::Committed, 7),
            true,
            Some(rx.clone().into())
        ));
        assert!(futures::poll!(&mut res).is_pending());
        durable.send_replace(Some(7));
        assert!(res.await.is_ok());

        // Unconfirmed and failed calls return without waiting.
        for (outcome, confirmed) in [
            (ReducerOutcome::Committed, false),
            (ReducerOutcome::BudgetExceeded, true),
        ] {
            let res = pin!(confirm_reducer_call(
                call(outcome, 8),
                confirmed,
                Some(rx.clone().into())
            ));
            assert!(matches!(futures::poll!(res), std::task::Poll::Ready(Ok(_))));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn call_confirmation_times_out_with_live_senders() {
        use spacetimedb::subscription::module_subscription_manager::from_tx_offset;
        use std::pin::pin;

        let (_sender, pending_offset) = oneshot::channel();
        let (_durable, rx) = tokio::sync::watch::channel(None);
        for offset in [from_tx_offset(7), pending_offset] {
            let mut confirmation = pin!(confirm_call_offset(Some(offset), Some(rx.clone().into())));
            assert!(futures::poll!(&mut confirmation).is_pending());
            tokio::time::advance(TRANSACTION_CONFIRMATION_TIMEOUT + Duration::from_millis(1)).await;
            let std::task::Poll::Ready(Err(error)) = futures::poll!(confirmation) else {
                panic!("confirmation must time out even while its senders are alive");
            };
            let response = Err::<(), _>(error).into_response();
            assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
            let body = axum::body::to_bytes(response.into_body(), 1024).await.unwrap();
            assert!(std::str::from_utf8(&body).unwrap().contains("outcome unknown"));
        }
    }

    #[tokio::test]
    async fn publish_migration_user_error_is_a_bad_request() {
        let error = MigrationExecutionError::User(Box::<str>::from("rows of `person` have not been migrated").into());
        let response = Err::<(), _>(publish_migration_error(error)).into_response();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = axum::body::to_bytes(response.into_body(), 1024).await.unwrap();
        assert_eq!(
            std::str::from_utf8(&body).unwrap(),
            "the migration returned an error: rows of `person` have not been migrated"
        );
    }

    #[tokio::test]
    async fn publish_environment_error_identifies_only_typed_missing_required_keys() {
        use spacetimedb_lib::environment::EnvironmentSchemaError;
        let missing = || EnvironmentSchemaError::MissingRequired { key: "API_KEY".into() };
        for response in [
            publish_error(anyhow::Error::new(missing()).context("publication failed")),
            publish_migration_error(MigrationExecutionError::Other(
                spacetimedb::db::environment::EnvironmentError::Schema(missing()).into(),
            )),
            publish_error(
                spacetimedb::host::module_host::InitDatabaseError::Other(
                    spacetimedb::db::environment::EnvironmentError::Schema(missing()).into(),
                )
                .into(),
            ),
            publish_migration_error(MigrationExecutionError::Other(
                spacetimedb::host::module_host::InitDatabaseError::Other(
                    spacetimedb::db::environment::EnvironmentError::Schema(missing()).into(),
                )
                .into(),
            )),
        ] {
            let response = Err::<(), _>(response).into_response();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            assert_eq!(response.headers()[http::header::CONTENT_TYPE], "application/json");
            let body = axum::body::to_bytes(response.into_body(), 1024).await.unwrap();
            // The CLI decodes publish and reset responses as `PublishResult`.
            let decoded = serde_json::from_slice::<PublishResult>(&body).unwrap();
            assert!(matches!(
                decoded,
                PublishResult::EnvironmentError(EnvironmentPublishError::MissingRequiredEnvironment { keys })
                    if keys == ["API_KEY"]
            ));
        }
        // The CLI decodes environment update responses as `Result<(), EnvironmentPublishError>`,
        // including when the module fails while applying the new environment.
        for result in [
            Ok(UpdateEnvironmentResult::ErrorExecutingMigration(
                spacetimedb::db::environment::EnvironmentError::Schema(missing()).into(),
            )),
            Err(spacetimedb::db::environment::EnvironmentError::Schema(missing()).into()),
        ] {
            let response = environment_publish_result(result).await.into_response();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            let body = axum::body::to_bytes(response.into_body(), 1024).await.unwrap();
            let decoded = serde_json::from_slice::<Result<(), EnvironmentPublishError>>(&body).unwrap();
            assert!(matches!(
                decoded,
                Err(EnvironmentPublishError::MissingRequiredEnvironment { keys }) if keys == ["API_KEY"]
            ));
        }
        for error in [
            anyhow::anyhow!("environment key API_KEY: required value is missing"),
            EnvironmentSchemaError::ConstraintMismatch { key: "API_KEY".into() }.into(),
        ] {
            let response = Err::<(), _>(publish_migration_error(error.into())).into_response();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            assert_ne!(response.headers()[http::header::CONTENT_TYPE], "application/json");
        }
    }

    #[derive(Clone, Default)]
    struct DummyValidator;

    #[async_trait]
    impl TokenValidator for DummyValidator {
        async fn validate_token(&self, _token: &str) -> Result<SpacetimeIdentityClaims, TokenValidationError> {
            Err(TokenValidationError::Other(anyhow::anyhow!("unused")))
        }
    }

    #[derive(Clone)]
    struct DummyJwtProvider {
        validator: DummyValidator,
        keys: Option<std::sync::Arc<spacetimedb::auth::JwtKeys>>,
    }

    impl TokenSigner for DummyJwtProvider {
        fn sign<T: serde::Serialize>(&self, claims: &T) -> Result<String, JwtError> {
            use base64::{engine::general_purpose, Engine};

            let payload = serde_json::to_vec(claims).map_err(|_| JwtError::from(JwtErrorKind::InvalidSignature))?;
            Ok(format!(
                "test.{}.signature",
                general_purpose::URL_SAFE_NO_PAD.encode(payload)
            ))
        }
    }

    impl JwtAuthProvider for DummyJwtProvider {
        type TV = DummyValidator;

        fn validator(&self) -> &Self::TV {
            &self.validator
        }

        fn local_issuer(&self) -> &str {
            "test"
        }

        fn public_key_bytes(&self) -> &[u8] {
            self.keys.as_ref().map_or(b"", |keys| keys.public_pem.as_ref())
        }
    }

    #[derive(Clone)]
    struct DummyState {
        jwt: DummyJwtProvider,
        client_actor_index: std::sync::Arc<ClientActorIndex>,
        module_logs_dir: ModuleLogsDir,
        databases: std::sync::Arc<HashMap<Identity, Database>>,
        dns: std::sync::Arc<HashMap<String, Identity>>,
        dns_lookups: std::sync::Arc<AtomicUsize>,
        reject_publication: bool,
        name_registrations: std::sync::Arc<AtomicUsize>,
        allow_publish_update: bool,
    }

    impl DummyState {
        fn new() -> Self {
            Self {
                jwt: DummyJwtProvider {
                    validator: DummyValidator,
                    keys: None,
                },
                client_actor_index: std::sync::Arc::new(ClientActorIndex::new()),
                module_logs_dir: ModuleLogsDir::from_path_unchecked(std::env::temp_dir()),
                databases: std::sync::Arc::new(HashMap::new()),
                dns: std::sync::Arc::new(HashMap::new()),
                dns_lookups: std::sync::Arc::new(AtomicUsize::new(0)),
                reject_publication: false,
                name_registrations: std::sync::Arc::new(AtomicUsize::new(0)),
                allow_publish_update: false,
            }
        }

        fn with_database(mut self, database_identity: Identity) -> Self {
            let mut databases = HashMap::new();
            databases.insert(database_identity, test_database(database_identity));
            self.databases = std::sync::Arc::new(databases);
            self
        }

        fn with_dns(mut self, name: &str, database_identity: Identity) -> Self {
            let mut dns = HashMap::new();
            dns.insert(name.to_owned(), database_identity);
            self.dns = std::sync::Arc::new(dns);
            self
        }

        fn dns_lookups(&self) -> usize {
            self.dns_lookups.load(Ordering::Relaxed)
        }
    }

    fn test_identity(byte: u8) -> Identity {
        Identity::from_byte_array([byte; 32])
    }

    fn test_database(database_identity: Identity) -> Database {
        Database {
            id: u64::from(database_identity.to_byte_array()[0]),
            database_identity,
            owner_identity: test_identity(254),
            host_type: HostType::Wasm,
            initial_program: Hash::from_byte_array([0; 32]),
            bootstrap_generation: 0,
        }
    }

    #[tokio::test]
    async fn rejected_publication_does_not_reserve_name() {
        let mut state = DummyState::new();
        state.reject_publication = true;
        let registrations = state.name_registrations.clone();
        let app = DatabaseRoutes::<DummyState>::default()
            .into_router(state.clone())
            .with_state(state);
        let response = app
            .oneshot(
                Request::builder()
                    .method(http::Method::PUT)
                    .uri("/unreserved-name")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert_eq!(registrations.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn supplied_identity_can_update_but_not_create_database() {
        let identity = test_identity(42);
        let mut existing = DummyState::new().with_database(identity);
        existing.allow_publish_update = true;

        for (state, expected_status) in [(DummyState::new(), StatusCode::BAD_REQUEST), (existing, StatusCode::OK)] {
            let app = DatabaseRoutes::<DummyState>::default()
                .into_router(state.clone())
                .with_state(state);
            let response = app
                .oneshot(
                    Request::builder()
                        .method(http::Method::PUT)
                        .uri(format!("/{identity}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), expected_status);
            if expected_status == StatusCode::OK {
                let body = response.into_body().collect().await.unwrap().to_bytes();
                assert!(matches!(
                    serde_json::from_slice::<PublishResult>(&body).unwrap(),
                    PublishResult::Success {
                        database_identity,
                        op: PublishOp::Updated,
                        ..
                    } if database_identity == identity
                ));
            }
        }
    }

    fn http_response_size_metric(database_identity: Identity) -> u64 {
        DB_METRICS
            .http_response_size_bytes
            .with_label_values(&database_identity)
            .get()
    }

    fn collected_http_response_size_metric(database_identity: Identity) -> Option<u64> {
        let db_label = database_identity.to_hex();
        for metric_family in prometheus::core::Collector::collect(&DB_METRICS.http_response_size_bytes) {
            if metric_family.name() != "spacetime_http_response_size_bytes_total" {
                continue;
            }

            for metric in metric_family.get_metric() {
                let has_db_label = metric
                    .get_label()
                    .iter()
                    .any(|label| label.name() == "db" && label.value() == db_label.as_str());
                if has_db_label {
                    return Some(metric.get_counter().value() as u64);
                }
            }
        }

        None
    }

    fn remove_http_response_size_metric(database_identity: Identity) {
        let _ = DB_METRICS
            .http_response_size_bytes
            .remove_label_values(&database_identity);
    }

    fn text_plain_header_bytes() -> u64 {
        "content-type".len() as u64 + "text/plain; charset=utf-8".len() as u64
    }

    impl HasWebSocketOptions for DummyState {
        fn websocket_options(&self) -> WebSocketOptions {
            WebSocketOptions::default()
        }
    }

    #[async_trait]
    impl NodeDelegate for DummyState {
        type GetLeaderHostError = DummyLeaderError;

        fn gather_metrics(&self) -> Vec<prometheus::proto::MetricFamily> {
            Vec::new()
        }

        fn client_actor_index(&self) -> &ClientActorIndex {
            self.client_actor_index.as_ref()
        }

        type JwtAuthProviderT = DummyJwtProvider;
        fn jwt_auth_provider(&self) -> &Self::JwtAuthProviderT {
            &self.jwt
        }

        async fn leader(&self, _database_id: u64) -> Result<Host, Self::GetLeaderHostError> {
            Err(DummyLeaderError)
        }

        fn module_logs_dir(&self, _replica_id: u64) -> ModuleLogsDir {
            self.module_logs_dir.clone()
        }
    }

    #[derive(Debug)]
    struct DummyLeaderError;

    impl MaybeMisdirected for DummyLeaderError {
        fn is_misdirected(&self) -> bool {
            false
        }
    }

    impl std::fmt::Display for DummyLeaderError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("dummy leader error")
        }
    }

    impl From<DummyLeaderError> for ErrorResponse {
        fn from(_: DummyLeaderError) -> Self {
            (StatusCode::INTERNAL_SERVER_ERROR, "dummy leader error").into()
        }
    }

    #[async_trait]
    impl ControlStateReadAccess for DummyState {
        async fn get_node_id(&self) -> Option<u64> {
            None
        }
        async fn get_node_by_id(&self, _node_id: u64) -> anyhow::Result<Option<Node>> {
            Ok(None)
        }
        async fn get_nodes(&self) -> anyhow::Result<Vec<Node>> {
            Ok(Vec::new())
        }
        async fn get_database_by_id(&self, _id: u64) -> anyhow::Result<Option<Database>> {
            Ok(None)
        }
        async fn get_database_by_identity(&self, database_identity: &Identity) -> anyhow::Result<Option<Database>> {
            Ok(self.databases.get(database_identity).cloned())
        }
        async fn get_databases(&self) -> anyhow::Result<Vec<Database>> {
            Ok(Vec::new())
        }
        async fn get_replica_by_id(&self, _id: u64) -> anyhow::Result<Option<Replica>> {
            Ok(None)
        }
        async fn get_replicas(&self) -> anyhow::Result<Vec<Replica>> {
            Ok(Vec::new())
        }
        async fn get_leader_replica_by_database(&self, _database_id: u64) -> Option<Replica> {
            None
        }
        async fn get_energy_balance(&self, _identity: &Identity) -> anyhow::Result<Option<EnergyBalance>> {
            Ok(None)
        }
        async fn lookup_database_identity(&self, domain: &str) -> anyhow::Result<Option<Identity>> {
            self.dns_lookups.fetch_add(1, Ordering::Relaxed);
            Ok(self.dns.get(domain).copied())
        }
        async fn reverse_lookup(&self, _database_identity: &Identity) -> anyhow::Result<Vec<DomainName>> {
            Ok(Vec::new())
        }
        async fn lookup_namespace_owner(&self, _name: &str) -> anyhow::Result<Option<Identity>> {
            Ok(None)
        }

        async fn is_database_locked(&self, _database_identity: &Identity) -> anyhow::Result<bool> {
            Ok(false)
        }
    }

    #[async_trait]
    impl ControlStateWriteAccess for DummyState {
        async fn publish_database(
            &self,
            _publisher: &Identity,
            spec: DatabaseDef,
            _policy: MigrationPolicy,
            _environment: EnvironmentUpdate,
        ) -> anyhow::Result<Option<UpdateDatabaseResult>> {
            if self.allow_publish_update && self.databases.contains_key(&spec.database_identity) {
                return Ok(None);
            }
            Err(anyhow::anyhow!("unused"))
        }

        async fn migrate_plan(
            &self,
            _spec: DatabaseDef,
            _style: PrettyPrintStyle,
        ) -> anyhow::Result<MigratePlanResult> {
            Err(anyhow::anyhow!("unused"))
        }

        async fn delete_database(
            &self,
            _caller_identity: &Identity,
            _database_identity: &Identity,
        ) -> anyhow::Result<()> {
            Err(anyhow::anyhow!("unused"))
        }

        async fn set_database_lock(
            &self,
            _caller_identity: &Identity,
            _database_identity: &Identity,
            _locked: bool,
        ) -> anyhow::Result<()> {
            Err(anyhow::anyhow!("unused"))
        }

        async fn reset_database(
            &self,
            _caller_identity: &Identity,
            _spec: DatabaseResetDef,
            _environment: EnvironmentMap,
        ) -> anyhow::Result<()> {
            Err(anyhow::anyhow!("unused"))
        }

        async fn add_energy(&self, _identity: &Identity, _amount: EnergyQuanta) -> anyhow::Result<()> {
            Err(anyhow::anyhow!("unused"))
        }

        async fn withdraw_energy(&self, _identity: &Identity, _amount: EnergyQuanta) -> anyhow::Result<()> {
            Err(anyhow::anyhow!("unused"))
        }

        async fn register_tld(&self, _identity: &Identity, _tld: Tld) -> anyhow::Result<RegisterTldResult> {
            self.name_registrations.fetch_add(1, Ordering::Relaxed);
            Err(anyhow::anyhow!("unused"))
        }

        async fn create_dns_record(
            &self,
            _owner_identity: &Identity,
            _domain: &DomainName,
            _database_identity: &Identity,
        ) -> anyhow::Result<InsertDomainResult> {
            Err(anyhow::anyhow!("unused"))
        }

        async fn replace_dns_records(
            &self,
            _database_identity: &Identity,
            _owner_identity: &Identity,
            _domain_names: &[DomainName],
        ) -> anyhow::Result<SetDomainsResult> {
            Err(anyhow::anyhow!("unused"))
        }

        async fn update_environment(
            &self,
            _publisher: &Identity,
            _database_identity: &Identity,
            _environment: EnvironmentUpdate,
            _expected_module_hash: Hash,
        ) -> anyhow::Result<UpdateEnvironmentResult> {
            Err(anyhow::anyhow!("unused"))
        }
    }

    impl Authorization for DummyState {
        async fn authorize_action(
            &self,
            subject: Identity,
            database: Identity,
            action: Action,
        ) -> Result<(), Unauthorized> {
            if self.reject_publication {
                return Err(Unauthorized::Unauthorized {
                    subject,
                    action,
                    database: Some(database),
                    source: None,
                });
            }
            if self.allow_publish_update
                && matches!(action, Action::UpdateDatabase)
                && self.databases.contains_key(&database)
            {
                return Ok(());
            }
            Err(Unauthorized::InternalError(anyhow::anyhow!("unused")))
        }

        async fn authorize_sql(&self, _subject: Identity, _database: Identity) -> Result<AuthCtx, Unauthorized> {
            Err(Unauthorized::InternalError(anyhow::anyhow!("unused")))
        }
    }

    #[tokio::test]
    async fn idc_route_requires_host_credentials_and_exposes_no_jwt() -> anyhow::Result<()> {
        let receiver = test_identity(201);
        let sender = test_identity(202);
        let keys = std::sync::Arc::new(spacetimedb::auth::JwtKeys::generate()?);
        let mut state = DummyState::new().with_database(receiver);
        state.jwt.keys = Some(keys.clone());
        let app = DatabaseRoutes {
            call_from_database_post: axum::routing::post(
                |Extension(IdcCallerIdentity(sender)): Extension<IdcCallerIdentity>,
                 auth: Option<Extension<ConnectionAuthCtx>>| async move {
                    assert!(auth.is_none());
                    sender.to_hex().to_string()
                },
            ),
            ..DatabaseRoutes::<DummyState>::default()
        }
        .into_router(state.clone())
        .with_state(state);
        let valid = spacetimedb::auth::idc::sign(&keys.private, sender, receiver)?;
        let wrong_receiver = spacetimedb::auth::idc::sign(&keys.private, sender, sender)?;
        let wrong_key =
            spacetimedb::auth::idc::sign(&spacetimedb::auth::JwtKeys::generate()?.private, sender, receiver)?;
        let (_, client_token) =
            crate::auth::TokenClaims::new("localhost".into(), "client".into()).encode_and_sign(&keys.private)?;
        let call_idc_route = async |token: Option<&str>| {
            let app = app.clone();
            let mut request = Request::builder()
                .method("POST")
                .uri(format!("/{}/call-from-database/receive", receiver.to_hex()));
            if let Some(token) = token {
                request = request.header(http::header::AUTHORIZATION, format!("Bearer {token}"));
            }
            Ok::<_, anyhow::Error>(app.oneshot(request.body(Body::empty())?).await?)
        };
        let assert_unauthorized = async |token: Option<&str>| {
            let response = call_idc_route(token).await?;
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
            Ok::<_, anyhow::Error>(())
        };

        assert_unauthorized(None).await?;
        assert_unauthorized(Some("malformed")).await?;
        assert_unauthorized(Some(wrong_receiver.as_str())).await?;
        assert_unauthorized(Some(wrong_key.as_str())).await?;
        assert_unauthorized(Some(client_token.as_str())).await?;

        {
            let token = valid.as_str();
            let mut request = Request::builder()
                .method("POST")
                .uri(format!("/{}/call-from-database/receive", receiver.to_hex()));
            request = request.header(http::header::AUTHORIZATION, format!("Bearer {token}"));
            let response = app.clone().oneshot(request.body(Body::empty())?).await?;
            assert_eq!(response.status(), StatusCode::OK);
            let body = response.into_body().collect().await?.to_bytes();
            assert_eq!(body.as_ref(), sender.to_hex().as_bytes());
        }
        Ok(())
    }

    /// Tests that requests to user-defined routes under `/database/:name-or-identity/routes`
    /// bypass the usual SpacetimeDB auth middleware,
    /// and accept requests with `Authorization` headers that SpacetimeDB would treat as malformed.
    ///
    /// This behavior is necessary to allow HTTP handlers to accept requests from non-SpacetimeDB-ecosystem clients,
    /// e.g. for the purposes of handling webhooks.
    #[tokio::test]
    async fn http_route_bypasses_auth_middleware() {
        let state = DummyState::new();
        let app = DatabaseRoutes::<DummyState>::default()
            .into_router(state.clone())
            .with_state(state);

        let request = Request::builder()
            .method(http::Method::POST)
            .uri("/not-a-database/route/health")
            .header(http::header::AUTHORIZATION, "Bearer not-a-jwt")
            .body(Body::from("payload"))
            .unwrap();

        let response = app.oneshot(request).await.unwrap();

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        // We'll get this error message out of the stack:
        // The database-resolution middleware returns this established error
        // before the unauthenticated HTTP route handler is invoked.
        assert_eq!(body, "`not-a-database` not found");
    }

    #[tokio::test]
    async fn http_response_egress_metric_counts_database_routes() {
        let database_identity = test_identity(11);
        remove_http_response_size_metric(database_identity);

        let state = DummyState::new().with_database(database_identity);
        let app = DatabaseRoutes::<DummyState> {
            db_get: axum::routing::get(|| async { ([(http::header::CONTENT_TYPE, "text/plain")], "hello") }),
            ..Default::default()
        }
        .into_router(state.clone())
        .with_state(state);

        let response = app
            .oneshot(
                Request::builder()
                    .uri(format!("/{database_identity}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = response.into_body().collect().await.unwrap().to_bytes();

        assert_eq!(body, "hello");
        assert_eq!(
            http_response_size_metric(database_identity),
            "content-type".len() as u64 + "text/plain".len() as u64 + "hello".len() as u64
        );

        remove_http_response_size_metric(database_identity);
    }

    #[tokio::test]
    async fn http_response_egress_metric_counts_user_http_route_headers_and_body() {
        let database_identity = test_identity(12);
        remove_http_response_size_metric(database_identity);

        let state = DummyState::new()
            .with_database(database_identity)
            .with_dns("metric-test", database_identity);
        let app = DatabaseRoutes::<DummyState> {
            http_route: axum::routing::any(|| async { ([("x-large-test-header", "abcdef")], "route-body") }),
            ..Default::default()
        }
        .into_router(state.clone())
        .with_state(state);

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/metric-test/route/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = response.into_body().collect().await.unwrap().to_bytes();

        assert_eq!(body, "route-body");
        assert_eq!(
            http_response_size_metric(database_identity),
            "x-large-test-header".len() as u64
                + "abcdef".len() as u64
                + text_plain_header_bytes()
                + "route-body".len() as u64
        );

        remove_http_response_size_metric(database_identity);
    }

    #[tokio::test]
    async fn resolving_middleware_returns_not_found_without_creating_metrics_labels() {
        let resolved_but_missing_identity = test_identity(13);
        let arbitrary_identity = test_identity(14);
        remove_http_response_size_metric(resolved_but_missing_identity);
        remove_http_response_size_metric(arbitrary_identity);

        let state = DummyState::new().with_dns("missing-db", resolved_but_missing_identity);
        let app = DatabaseRoutes::<DummyState> {
            db_get: axum::routing::get(|| async { "not counted" }),
            ..Default::default()
        }
        .into_router(state.clone())
        .with_state(state);

        let response = app
            .clone()
            .oneshot(Request::builder().uri("/unresolved-name").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            response.into_body().collect().await.unwrap().to_bytes(),
            "`unresolved-name` not found"
        );

        let response = app
            .clone()
            .oneshot(Request::builder().uri("/missing-db").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            response.into_body().collect().await.unwrap().to_bytes(),
            "No such database."
        );

        let response = app
            .oneshot(
                Request::builder()
                    .uri(format!("/{arbitrary_identity}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            response.into_body().collect().await.unwrap().to_bytes(),
            "No such database."
        );

        assert_eq!(collected_http_response_size_metric(resolved_but_missing_identity), None);
        assert_eq!(collected_http_response_size_metric(arbitrary_identity), None);

        remove_http_response_size_metric(resolved_but_missing_identity);
        remove_http_response_size_metric(arbitrary_identity);
    }

    #[tokio::test]
    async fn resolving_middleware_drains_request_body_before_not_found() {
        let body_was_polled = std::sync::Arc::new(AtomicBool::new(false));
        let body_was_polled_by_stream = body_was_polled.clone();
        let body = Body::from_stream(futures::stream::once(async move {
            body_was_polled_by_stream.store(true, Ordering::Relaxed);
            Ok::<_, Infallible>(Bytes::from_static(b"module"))
        }));
        let state = DummyState::new();
        let app = DatabaseRoutes::<DummyState> {
            db_get: axum::routing::get(|| async { "not reached" }),
            ..Default::default()
        }
        .into_router(state.clone())
        .with_state(state);

        let response = app
            .oneshot(Request::builder().uri("/unresolved-name").body(body).unwrap())
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert!(body_was_polled.load(Ordering::Relaxed));
    }

    #[tokio::test]
    async fn resolving_middleware_attaches_database_and_resolves_a_name_once() {
        let database_identity = test_identity(17);
        remove_http_response_size_metric(database_identity);

        let state = DummyState::new()
            .with_database(database_identity)
            .with_dns("named-database", database_identity);
        let app = DatabaseRoutes::<DummyState> {
            db_get: axum::routing::get(
                |Extension(ResolvedDatabase(database)): Extension<ResolvedDatabase>| async move {
                    database.database_identity.to_string()
                },
            ),
            ..Default::default()
        }
        .into_router(state.clone())
        .with_state(state.clone());

        let response = app
            .oneshot(Request::builder().uri("/named-database").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.into_body().collect().await.unwrap().to_bytes(),
            database_identity.to_string()
        );
        assert_eq!(state.dns_lookups(), 1);

        remove_http_response_size_metric(database_identity);
    }

    #[tokio::test]
    async fn db_info_resolves_a_database_name_once() {
        let database_identity = test_identity(19);
        remove_http_response_size_metric(database_identity);

        let state = DummyState::new()
            .with_database(database_identity)
            .with_dns("db-info", database_identity);
        let app = DatabaseRoutes::<DummyState>::default()
            .into_router(state.clone())
            .with_state(state.clone());

        let response = app
            .oneshot(Request::builder().uri("/db-info").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(state.dns_lookups(), 1);

        remove_http_response_size_metric(database_identity);
    }

    #[tokio::test]
    async fn publish_delete_and_identity_bypass_resolving_middleware() {
        let missing_identity = test_identity(18);
        remove_http_response_size_metric(missing_identity);

        let state = DummyState::new();
        let app = DatabaseRoutes::<DummyState> {
            db_put: axum::routing::put(|| async { "publish" }),
            db_delete: axum::routing::delete(|| async { "delete" }),
            identity_get: axum::routing::get(|| async { "identity" }),
            ..Default::default()
        }
        .into_router(state.clone())
        .with_state(state);

        let delete_uri = format!("/{missing_identity}");
        let identity_uri = format!("/{missing_identity}/identity");
        for (method, uri, expected) in [
            (http::Method::PUT, "/unregistered-name", "publish"),
            (http::Method::DELETE, delete_uri.as_str(), "delete"),
            (http::Method::GET, identity_uri.as_str(), "identity"),
        ] {
            let response = app
                .clone()
                .oneshot(Request::builder().method(method).uri(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.into_body().collect().await.unwrap().to_bytes(), expected);
        }

        assert_eq!(collected_http_response_size_metric(missing_identity), None);
    }

    #[tokio::test]
    async fn http_response_egress_metric_does_not_count_subscribe() {
        let database_identity = test_identity(15);
        remove_http_response_size_metric(database_identity);

        let state = DummyState::new().with_database(database_identity);
        let app = DatabaseRoutes::<DummyState> {
            subscribe_get: axum::routing::get(|| async { "subscribe response" }),
            ..Default::default()
        }
        .into_router(state.clone())
        .with_state(state);

        let response = app
            .oneshot(
                Request::builder()
                    .uri(format!("/{database_identity}/subscribe"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = response.into_body().collect().await.unwrap().to_bytes();

        assert_eq!(body, "subscribe response");
        assert_eq!(http_response_size_metric(database_identity), 0);

        remove_http_response_size_metric(database_identity);
    }

    #[tokio::test]
    async fn http_response_egress_metric_counts_mcp() {
        let database_identity = test_identity(20);
        remove_http_response_size_metric(database_identity);

        let state = DummyState::new().with_database(database_identity);
        let app = DatabaseRoutes::<DummyState> {
            mcp_post: axum::routing::post(|| async {
                ([(http::header::CONTENT_TYPE, "application/json")], r#"{"result":{}}"#)
            }),
            ..Default::default()
        }
        .into_router(state.clone())
        .with_state(state);

        let response = app
            .oneshot(
                Request::builder()
                    .method(http::Method::POST)
                    .uri(format!("/{database_identity}/mcp"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = response.into_body().collect().await.unwrap().to_bytes();

        assert_eq!(body, r#"{"result":{}}"#);
        assert_eq!(
            http_response_size_metric(database_identity),
            "content-type".len() as u64 + "application/json".len() as u64 + r#"{"result":{}}"#.len() as u64
        );

        remove_http_response_size_metric(database_identity);
    }

    #[tokio::test]
    async fn count_response_egress_counts_headers_and_body() {
        let database_identity = test_identity(21);
        remove_http_response_size_metric(database_identity);

        let response = ([(http::header::CONTENT_TYPE, "application/json")], r#"{"ok":true}"#).into_response();
        let counted = count_response_egress(database_identity, response);

        assert_eq!(
            http_response_size_metric(database_identity),
            "content-type".len() as u64 + "application/json".len() as u64
        );

        let body = counted.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(body, r#"{"ok":true}"#);
        assert_eq!(
            http_response_size_metric(database_identity),
            "content-type".len() as u64 + "application/json".len() as u64 + r#"{"ok":true}"#.len() as u64
        );

        remove_http_response_size_metric(database_identity);
    }

    #[tokio::test]
    async fn mcp_handshake_returns_not_found_for_an_unknown_database() {
        let state = DummyState::new();
        let app = DatabaseRoutes::<DummyState> {
            mcp_post: axum::routing::post(|| async { "not reached" }),
            ..Default::default()
        }
        .into_router(state.clone())
        .with_state(state);

        let response = app
            .oneshot(
                Request::builder()
                    .method(http::Method::POST)
                    .uri("/unregistered-name/mcp")
                    .body(Body::from(r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            response.into_body().collect().await.unwrap().to_bytes(),
            "`unregistered-name` not found"
        );
    }

    #[tokio::test]
    async fn http_response_egress_metric_counts_error_responses_for_existing_database() {
        let database_identity = test_identity(16);
        remove_http_response_size_metric(database_identity);

        let state = DummyState::new().with_database(database_identity);
        let app = DatabaseRoutes::<DummyState> {
            db_get: axum::routing::get(|| async { (StatusCode::BAD_REQUEST, "bad request body") }),
            ..Default::default()
        }
        .into_router(state.clone())
        .with_state(state);

        let response = app
            .oneshot(
                Request::builder()
                    .uri(format!("/{database_identity}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = response.into_body().collect().await.unwrap().to_bytes();

        assert_eq!(body, "bad request body");
        assert_eq!(
            http_response_size_metric(database_identity),
            text_plain_header_bytes() + "bad request body".len() as u64
        );

        remove_http_response_size_metric(database_identity);
    }

    fn root_router(root_routes: RootRoutes<DummyState>) -> axum::Router {
        let state = DummyState::new();
        router_with_root_routes(
            &state,
            DatabaseRoutes::default(),
            IdentityRoutes::default(),
            root_routes,
            axum::Router::new(),
        )
        .with_state(state)
    }

    fn post_mcp_root(body: &'static str) -> Request<Body> {
        post_mcp_root_with(&[], body)
    }

    #[tokio::test]
    async fn default_root_routes_serve_the_real_handlers() {
        let app = root_router(RootRoutes::default());

        let response = app
            .clone()
            .oneshot(post_mcp_root(
                r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"ping"}}"#,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        assert!(std::str::from_utf8(&body).unwrap().contains("pong"));

        let response = app
            .oneshot(Request::builder().uri("/v1/ping").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn a_substituted_root_mcp_route_replaces_the_default_handler() {
        let app = root_router(RootRoutes {
            mcp_post: axum::routing::post(|| async { "substituted" }),
            ..Default::default()
        });

        let response = app.oneshot(post_mcp_root("")).await.unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.into_body().collect().await.unwrap().to_bytes(), "substituted");
    }

    #[tokio::test]
    async fn the_auth_middleware_runs_before_substituted_root_layers() {
        let app = root_router(RootRoutes {
            mcp_post: axum::routing::post(|| async { "substituted" }).layer(axum::middleware::from_fn(
                |request: axum::extract::Request, next: axum::middleware::Next| async move {
                    if request.extensions().get::<crate::auth::SpacetimeAuth>().is_none() {
                        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
                    }
                    next.run(request).await
                },
            )),
            ..Default::default()
        });

        let response = app.oneshot(post_mcp_root("")).await.unwrap();

        assert_eq!(response.status(), StatusCode::OK);
    }

    fn post_mcp_root_with(headers: &[(&'static str, &'static str)], body: &'static str) -> Request<Body> {
        let mut builder = Request::builder()
            .method(http::Method::POST)
            .uri("/v1/mcp")
            .header(http::header::CONTENT_TYPE, "application/json");
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }

        builder.body(Body::from(body)).unwrap()
    }

    async fn json_body(response: axum::response::Response) -> serde_json::Value {
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    async fn mcp_root_status(
        headers: &[(&'static str, &'static str)],
        body: &'static str,
    ) -> (StatusCode, serde_json::Value) {
        let response = root_router(RootRoutes::default())
            .oneshot(post_mcp_root_with(headers, body))
            .await
            .unwrap();
        let status = response.status();

        (status, json_body(response).await)
    }

    const STATELESS_LIST: &str = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}}}"#;

    #[tokio::test]
    async fn handshake_era_is_unchanged_over_http() {
        let (status, body) =
            mcp_root_status(&[], r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#).await;

        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["result"]["protocolVersion"], "2025-06-18");
        assert!(
            body["result"]["resultType"].is_null(),
            "an older client has no resultType"
        );
        assert!(body["result"]["_meta"].is_null());

        // unimplemented method stays in band with 200
        let (status, body) = mcp_root_status(&[], r#"{"jsonrpc":"2.0","id":2,"method":"nope","params":{}}"#).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["error"]["code"], -32601);

        let (status, body) = mcp_root_status(
            &[],
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"ping","arguments":{}}}"#,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(body["result"]["resultType"].is_null());
        assert!(body["result"]["_meta"].is_null());
        assert!(body["result"]["content"][0]["text"].as_str().unwrap().contains("pong"));
    }

    #[tokio::test]
    async fn stateless_discover_answers_over_http() {
        let (status, body) = mcp_root_status(
            &[("mcp-protocol-version", "2026-07-28"), ("mcp-method", "server/discover")],
            r#"{"jsonrpc":"2.0","id":1,"method":"server/discover","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}}}"#,
        )
        .await;

        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["result"]["supportedVersions"][0], "2026-07-28");
        assert_eq!(body["result"]["supportedVersions"][1], "2025-06-18");
        assert_eq!(body["result"]["resultType"], "complete");
        assert!(body["result"]["ttlMs"].as_u64().is_some_and(|ttl| ttl > 0));
        assert_eq!(body["result"]["cacheScope"], "public");
        assert_eq!(
            body["result"]["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
            "spacetimedb"
        );
    }

    #[tokio::test]
    async fn stateless_listing_is_cacheable_over_http() {
        let (status, body) = mcp_root_status(
            &[("mcp-protocol-version", "2026-07-28"), ("mcp-method", "tools/list")],
            STATELESS_LIST,
        )
        .await;

        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["result"]["resultType"], "complete");
        assert!(body["result"]["ttlMs"].as_u64().is_some_and(|ttl| ttl > 0));
        assert!(body["result"]["tools"].as_array().unwrap().len() >= 5);
    }

    #[tokio::test]
    async fn header_validation_failures_are_bad_requests() {
        let (status, body) = mcp_root_status(&[("mcp-protocol-version", "2026-07-28")], STATELESS_LIST).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"]["code"], -32020);

        let (status, body) = mcp_root_status(
            &[("mcp-protocol-version", "2026-07-28"), ("mcp-method", "tools/call")],
            STATELESS_LIST,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"]["code"], -32020);

        let (status, body) = mcp_root_status(
            &[("mcp-protocol-version", "2026-07-28"), ("mcp-method", "tools/list")],
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2025-06-18","io.modelcontextprotocol/clientCapabilities":{}}}}"#,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"]["code"], -32020);

        // missing client capabilities
        let (status, body) = mcp_root_status(
            &[("mcp-protocol-version", "2026-07-28"), ("mcp-method", "tools/list")],
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}}}"#,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"]["code"], -32602);
    }

    #[tokio::test]
    async fn tools_call_name_header_is_enforced_over_http() {
        let call = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"ping","arguments":{},"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}}}"#;
        let version = ("mcp-protocol-version", "2026-07-28");
        let method = ("mcp-method", "tools/call");

        let (status, body) = mcp_root_status(&[version, method, ("mcp-name", "sql")], call).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "a name that disagrees with the body");
        assert_eq!(body["error"]["code"], -32020);

        let (status, body) = mcp_root_status(&[version, method, ("mcp-name", "=?base64?cGluZw==?=")], call).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["result"]["resultType"], "complete");
        assert!(body["result"]["content"][0]["text"].as_str().unwrap().contains("pong"));
    }

    #[tokio::test]
    async fn version_negotiation_and_dispatch_over_http() {
        // a version we do not implement
        let (status, body) = mcp_root_status(
            &[("mcp-protocol-version", "2099-01-01"), ("mcp-method", "tools/list")],
            STATELESS_LIST,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"]["code"], -32022);
        assert_eq!(body["error"]["data"]["requested"], "2099-01-01");
        assert_eq!(body["error"]["data"]["supported"][0], "2026-07-28");

        // initialize does not exist in the stateless revision
        let (status, body) = mcp_root_status(
            &[("mcp-protocol-version", "2026-07-28"), ("mcp-method", "initialize")],
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}}}"#,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "the stateless revision answers 404");
        assert_eq!(body["error"]["code"], -32601);
    }

    #[tokio::test]
    async fn a_notification_is_accepted_with_no_body() {
        let response = root_router(RootRoutes::default())
            .oneshot(post_mcp_root_with(
                &[("mcp-protocol-version", "2026-07-28"), ("mcp-method", "tools/list")],
                r#"{"jsonrpc":"2.0","method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}}}"#,
            ))
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::ACCEPTED);
        assert!(response.into_body().collect().await.unwrap().to_bytes().is_empty());
    }

    #[tokio::test]
    async fn the_mcp_endpoint_refuses_get() {
        let response = root_router(RootRoutes::default())
            .oneshot(Request::builder().uri("/v1/mcp").body(Body::empty()).unwrap())
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    }

    #[tokio::test]
    async fn discover_answers_whatever_version_the_client_declared() {
        let (status, body) = mcp_root_status(
            &[("mcp-method", "server/discover")],
            r#"{"jsonrpc":"2.0","id":1,"method":"server/discover","params":{}}"#,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "no version header at all");
        assert_eq!(body["result"]["supportedVersions"][0], "2026-07-28");

        let (status, body) = mcp_root_status(
            &[
                ("mcp-protocol-version", "2025-06-18"),
                ("mcp-method", "server/discover"),
            ],
            r#"{"jsonrpc":"2.0","id":2,"method":"server/discover","params":{}}"#,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "an older revision declared");
        assert_eq!(body["result"]["supportedVersions"][1], "2025-06-18");
    }

    #[tokio::test]
    async fn the_scoped_route_enforces_the_same_stateless_rules() {
        let database_identity = test_identity(22);
        let state = DummyState::new().with_database(database_identity);
        let app = DatabaseRoutes::<DummyState>::default()
            .into_router(state.clone())
            .with_state(state);

        let list = |headers: Vec<(&'static str, &'static str)>| {
            let mut builder = Request::builder()
                .method(http::Method::POST)
                .uri(format!("/{database_identity}/mcp"))
                .header(http::header::CONTENT_TYPE, "application/json");
            for (name, value) in headers {
                builder = builder.header(name, value);
            }
            builder.body(Body::from(STATELESS_LIST)).unwrap()
        };

        let response = app
            .clone()
            .oneshot(list(vec![
                ("mcp-protocol-version", "2026-07-28"),
                ("mcp-method", "tools/list"),
            ]))
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        let body = json_body(response).await;
        assert_eq!(body["result"]["resultType"], "complete");
        assert!(body["result"]["ttlMs"].as_u64().is_some_and(|ttl| ttl > 0));
        for tool in body["result"]["tools"].as_array().unwrap() {
            // the url already picked the database
            assert!(tool["inputSchema"]["properties"]["database"].is_null());
        }

        let response = app
            .oneshot(list(vec![("mcp-protocol-version", "2026-07-28")]))
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(json_body(response).await["error"]["code"], -32020);
    }

    #[tokio::test]
    async fn a_failed_tool_is_in_band_and_still_decorated() {
        let (status, body) = mcp_root_status(
            &[
                ("mcp-protocol-version", "2026-07-28"),
                ("mcp-method", "tools/call"),
                ("mcp-name", "get_schema"),
            ],
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_schema","arguments":{"database":"no-such-db"},"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}}}"#,
        )
        .await;

        assert_eq!(status, StatusCode::OK, "a tool failure is not a protocol error");
        assert_eq!(body["result"]["isError"], true);
        assert_eq!(body["result"]["resultType"], "complete");
        assert_eq!(
            body["result"]["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
            "spacetimedb"
        );
    }

    #[tokio::test]
    async fn a_malformed_version_header_is_a_bad_request() {
        let mut request = post_mcp_root_with(&[("mcp-method", "tools/list")], STATELESS_LIST);
        request
            .headers_mut()
            .append("mcp-protocol-version", "2026-07-28".parse().unwrap());
        request
            .headers_mut()
            .append("mcp-protocol-version", "2025-06-18".parse().unwrap());

        let response = root_router(RootRoutes::default()).oneshot(request).await.unwrap();

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(json_body(response).await["error"]["code"], -32020);
    }

    #[tokio::test]
    async fn a_non_object_body_is_a_bad_request() {
        for body in [r#"[{"jsonrpc":"2.0","id":1,"method":"tools/list"}]"#, r#""hello""#] {
            let response = root_router(RootRoutes::default())
                .oneshot(post_mcp_root(body))
                .await
                .unwrap();

            assert_eq!(
                response.status(),
                StatusCode::BAD_REQUEST,
                "{body} must not be accepted"
            );
            assert_eq!(json_body(response).await["error"]["code"], -32600);
        }
    }
}
