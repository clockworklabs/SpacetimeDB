//! File Storage routes: uploading files, downloading them, and reading their metadata.
//!
//! These routes sit beside the authenticated database routes rather than inside them.
//! A download is authorized by the `FileRef` in its URL, so it needs no identity,
//! and an upload reads its identity from the `Authorization` header itself, or gets a new one.

use crate::auth::{SpacetimeAuth, SpacetimeAuthHeader};
use crate::routes::database::{find_database_module, watch_database_module, with_connection, ResolvedDatabase};
use crate::{log_and_500, ControlStateDelegate, NodeDelegate};
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::response::{ErrorResponse, IntoResponse, Response};
use axum::Extension;
use futures::TryStreamExt;
use http::{header, HeaderMap, HeaderValue, StatusCode};
use http_body_util::BodyExt;
use serde::Deserialize;
use spacetimedb::db::files::{self as engine_files, DatabaseFiles};
use spacetimedb::db::relational_db::RelationalDB;
use spacetimedb::host::module_host::{FileDeleteOutcome, UploadedFileRecorded};
use spacetimedb::host::{ModuleHost, ReducerOutcome};
use spacetimedb_datastore::db_metrics::DB_METRICS;
use spacetimedb_datastore::execution_context::Workload;
use spacetimedb_datastore::system_tables::{IdentityViaU256, StFileRow, StUploadRow, TimestampViaI64};
use spacetimedb_lib::{ConnectionId, FileRef, Identity, Timestamp, UploadRequest};
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

/// How long an upload's body may go without sending a byte before the upload is abandoned.
const UPLOAD_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

/// How long an upload's body may take in all, so that a client sending slowly can't hold an
/// upload slot indefinitely.
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// How long a client should wait before retrying an upload refused because too many are in progress.
const UPLOAD_SLOTS_RETRY_AFTER_SECS: u64 = 1;

/// The header that carries a new file's reference in an upload response.
const FILE_REF_HEADER: &str = "spacetime-file-ref";

/// The header that names an upload across retries.
const IDEMPOTENCY_KEY_HEADER: &str = "idempotency-key";

/// Set on an upload response that repeats an earlier upload's, because the retry used its key.
const IDEMPOTENT_REPLAY_HEADER: &str = "spacetime-idempotent-replay";

/// Parses the SHA-256 digest from a `Content-Digest` header (RFC 9530), if it has one.
///
/// Other algorithms are ignored, as the RFC allows. A malformed header is an error.
fn parse_content_digest(headers: &HeaderMap) -> axum::response::Result<Option<[u8; 32]>> {
    use base64::Engine as _;
    let Some(value) = headers.get("content-digest") else {
        return Ok(None);
    };
    let malformed = || error(StatusCode::BAD_REQUEST, "the Content-Digest header is malformed");
    let value = value.to_str().map_err(|_| malformed())?;
    // A structured-field dictionary: `algorithm=:base64:` members, each perhaps with `;parameters`.
    // Members we don't understand, including bare keys, are ignored.
    for member in value.split(',') {
        let member = member.split(';').next().unwrap_or_default().trim();
        let Some((algorithm, digest)) = member.split_once('=') else {
            continue;
        };
        if !algorithm.trim().eq_ignore_ascii_case("sha-256") {
            continue;
        }
        let digest = digest
            .trim()
            .strip_prefix(':')
            .and_then(|d| d.strip_suffix(':'))
            .ok_or_else(malformed)?;
        // RFC 8941 parsers should accept byte sequences with or without padding.
        let engine = base64::engine::GeneralPurpose::new(
            &base64::alphabet::STANDARD,
            base64::engine::GeneralPurposeConfig::new()
                .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent),
        );
        let digest = engine.decode(digest).map_err(|_| malformed())?;
        return digest.try_into().map(Some).map_err(|_| malformed());
    }
    Ok(None)
}

/// The response to a completed upload.
fn upload_response(status: StatusCode, file_ref: FileRef, size: u64, hash: spacetimedb_lib::Hash) -> Response {
    let body = serde_json::json!({
        "file_ref": file_ref.to_string(),
        "size": size,
        "content_hash": hash.to_hex().to_string(),
    });
    let mut response = (status, axum::Json(body)).into_response();
    response.headers_mut().insert(
        FILE_REF_HEADER,
        HeaderValue::from_str(&file_ref.to_string()).expect("hex is a valid header value"),
    );
    response
}

/// Builds the response for the file an upload created, once its record is durable.
///
/// Returns 410 if the file has since been deleted, since a retry must not create another file, and,
/// for a retry that sent contents hashing to `retried_hash`, 422 if they differ from the file's.
async fn uploaded_file_response(
    db: &Arc<RelationalDB>,
    file_id: spacetimedb_lib::FileId,
    status: StatusCode,
    retried_hash: Option<spacetimedb_lib::Hash>,
) -> axum::response::Result<Response> {
    let (offset, row) = {
        let db = db.clone();
        tokio::task::spawn_blocking(move || {
            db.with_read_only_at(Workload::Internal, |tx| engine_files::live_file_row(tx, file_id))
        })
        .await
        .map_err(log_and_500)?
    };
    let row = row.map_err(log_and_500)?;
    // The record may have committed moments ago and not be durable yet. Don't hand out a reference
    // that a crash could take back.
    if let Some(mut durable) = db.durable_tx_offset() {
        durable.wait_for(offset).await.map_err(log_and_500)?;
    }
    let row = row.ok_or_else(|| error(StatusCode::GONE, "the file this upload created has been deleted"))?;
    if retried_hash.is_some_and(|hash| hash != row.content_hash) {
        return Err(error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "this Idempotency-Key was used for an upload with different contents",
        ));
    }
    let mut response = upload_response(status, row.file_ref(), row.size, row.content_hash);
    response
        .headers_mut()
        .insert(IDEMPOTENT_REPLAY_HEADER, HeaderValue::from_static("true"));
    Ok(response)
}

/// The file the upload `sender` completed with `key` created, if the upload is still remembered.
async fn completed_upload_file(
    db: &Arc<RelationalDB>,
    sender: Identity,
    key: String,
) -> axum::response::Result<Option<spacetimedb_lib::FileId>> {
    let db = db.clone();
    let upload = tokio::task::spawn_blocking(move || {
        db.with_read_only(Workload::Internal, |tx| {
            engine_files::completed_upload(tx, sender, &key, Timestamp::now())
        })
    })
    .await
    .map_err(log_and_500)?
    .map_err(log_and_500)?;
    Ok(upload.map(|upload| upload.file_id.0))
}

fn error(status: StatusCode, message: impl Into<String>) -> ErrorResponse {
    (status, message.into()).into()
}

/// The file store failed, as it does while it's unreachable or its disk is unusable. The upload or
/// download can be retried.
fn store_unavailable(e: impl std::fmt::Display) -> ErrorResponse {
    log::warn!("file store error: {e:#}");
    error(StatusCode::SERVICE_UNAVAILABLE, "the file store is unavailable")
}

fn no_allow_file_upload() -> ErrorResponse {
    error(
        StatusCode::FORBIDDEN,
        "this database doesn't accept uploads: it defines no allow_file_upload reducer",
    )
}

/// The module and its database, or a response saying why there isn't one.
async fn database_files<S: ControlStateDelegate + NodeDelegate>(
    ctx: &S,
    database: &spacetimedb::messages::control_db::Database,
) -> axum::response::Result<(Arc<RelationalDB>, Arc<DatabaseFiles>, watch::Receiver<ModuleHost>)> {
    let modules = watch_database_module(ctx, database).await?;
    let db = modules.borrow().relational_db().clone();
    let files = db
        .files()
        .cloned()
        .ok_or_else(|| error(StatusCode::NOT_FOUND, "this database doesn't support File Storage"))?;
    Ok((db, files, modules))
}

#[derive(Deserialize)]
pub struct UploadParams {
    /// A token for `allow_file_upload` to check, for uploads that aren't authorized by an identity.
    /// It can't be `?token=`, which every route reads as the caller's identity token.
    upload_token: Option<String>,
}

/// `POST /v1/database/:name_or_identity/files`
///
/// Uploads one file in a single streaming request. The module's `allow_file_upload` reducer decides
/// whether to accept it before any bytes are read. The response arrives once the bytes are
/// persisted and the file's `st_file` row is durable.
pub async fn upload<S: ControlStateDelegate + NodeDelegate>(
    State(ctx): State<S>,
    Extension(ResolvedDatabase(database)): Extension<ResolvedDatabase>,
    auth: SpacetimeAuthHeader,
    Query(UploadParams { upload_token }): Query<UploadParams>,
    headers: HeaderMap,
    body: Body,
) -> axum::response::Result<Response> {
    upload_inner(ctx, database, auth, upload_token, headers, body).await
}

async fn upload_inner<S: ControlStateDelegate + NodeDelegate>(
    ctx: S,
    database: spacetimedb::messages::control_db::Database,
    auth: SpacetimeAuthHeader,
    token: Option<String>,
    headers: HeaderMap,
    body: Body,
) -> axum::response::Result<Response> {
    let declared_size: u64 = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| error(StatusCode::LENGTH_REQUIRED, "an upload must declare its Content-Length"))?;
    let content_type = match headers.get(header::CONTENT_TYPE) {
        None => None,
        Some(value) => match value.to_str() {
            Ok(ty) if spacetimedb_lib::file::is_valid_content_type(ty) => Some(ty.to_owned()),
            _ => return Err(error(StatusCode::BAD_REQUEST, "the Content-Type can't be served back")),
        },
    };
    let auth = auth.get();
    if auth.is_none() && token.is_none() {
        return Err(error(
            StatusCode::UNAUTHORIZED,
            "an upload needs an identity token or an ?upload_token=",
        ));
    }
    let idempotency_key = match headers.get(IDEMPOTENCY_KEY_HEADER) {
        None => None,
        Some(value) => match value.to_str() {
            Ok(key) if engine_files::is_valid_idempotency_key(key) => Some(key.to_owned()),
            _ => {
                return Err(error(
                    StatusCode::BAD_REQUEST,
                    "an Idempotency-Key is 1 to 255 visible ASCII characters",
                ))
            }
        },
    };
    // Keys are scoped to their sender, so keyed uploads need an identity the uploader can present again.
    let keyed = match (idempotency_key, &auth) {
        (Some(key), Some(auth)) => Some((auth.claims.identity, key)),
        (Some(_), None) => {
            return Err(error(
                StatusCode::BAD_REQUEST,
                "an Idempotency-Key needs an Authorization header",
            ))
        }
        (None, _) => None,
    };

    let expected_sha256 = parse_content_digest(&headers)?;

    let (db, files, modules) = database_files(&ctx, &database).await?;
    let max_upload_bytes = files.limits().max_upload_bytes;
    if declared_size > max_upload_bytes {
        return Err(error(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("a file can be at most {max_upload_bytes} bytes"),
        ));
    }

    // A retry of an upload still in progress must wait for it to finish, and a retry of a completed
    // upload gets the same file back without storing it again. Reserve the key before checking for a
    // completed upload, so the check can't race another attempt's commit.
    let (_in_progress, retry_of) = match &keyed {
        Some((sender, key)) => {
            let Some(guard) = files.begin_keyed_upload(*sender, key) else {
                return Err(error(
                    StatusCode::CONFLICT,
                    "an upload with this Idempotency-Key is still in progress",
                ));
            };
            (Some(guard), completed_upload_file(&db, *sender, key.clone()).await?)
        }
        None => (None, None),
    };
    let _slot = files.try_begin_upload().ok_or_else(|| {
        ErrorResponse::from((
            StatusCode::TOO_MANY_REQUESTS,
            [(header::RETRY_AFTER, UPLOAD_SLOTS_RETRY_AFTER_SECS.to_string())],
            "too many uploads are in progress",
        ))
    })?;
    // `allow_file_upload` accepted the first attempt. Receive the body only to check it's the same file.
    if let Some(file_id) = retry_of {
        let spooled = receive_body(&files, body, declared_size, expected_sha256).await?;
        return uploaded_file_response(&db, file_id, StatusCode::CREATED, Some(spooled.hash())).await;
    }

    if !modules.borrow().accepts_file_uploads() {
        return Err(no_allow_file_upload());
    }
    // An upload authorized only by an upload token gets a new identity, as a client that connects without
    // an identity token does.
    let auth = match auth {
        Some(auth) => auth,
        None => SpacetimeAuth::alloc(&ctx).await?,
    };
    let sender = auth.claims.identity;

    // Decide before reading the body. The file's ID is fixed now, so `allow_file_upload` can record it.
    let file_ref = engine_files::mint_file_ref();
    let request = UploadRequest {
        file_id: file_ref.id_unchecked(),
        size: declared_size,
        content_type: content_type.clone(),
        token,
    };
    // The uploader connects for the call, as for a reducer called over HTTP, so `allow_file_upload` sees its JWT.
    let outcome = with_connection(
        modules.clone(),
        auth.into(),
        sender,
        async move |module: ModuleHost, sender: Identity, connection_id: ConnectionId| match module
            .call_allow_file_upload(sender, connection_id, &request)
            .await
        {
            Ok(None) => Err(no_allow_file_upload()),
            Ok(Some(result)) => Ok(result.outcome),
            Err(e) => Err(log_and_500(e)),
        },
    )
    .await?;
    match outcome {
        ReducerOutcome::Committed => {}
        ReducerOutcome::Failed(message) => return Err(error(StatusCode::FORBIDDEN, message.to_string())),
        ReducerOutcome::BudgetExceeded => return Err(error(StatusCode::PAYMENT_REQUIRED, "out of energy")),
    }

    let spooled = receive_body(&files, body, declared_size, expected_sha256).await?;
    let hash = spooled.hash();
    let size = spooled.size();
    // Until the record commits, this keeps the bytes from being reclaimed.
    let _pending = files.persist(spooled).await.map_err(store_unavailable)?;

    // Record the file, and wait until the record is durable.
    let completed_at = Timestamp::now();
    let upload = keyed.map(|(sender, idempotency_key)| StUploadRow {
        sender: IdentityViaU256(sender),
        idempotency_key,
        file_id: file_ref.id_unchecked().into(),
        completed_at: TimestampViaI64(completed_at),
    });
    let row = StFileRow {
        file_id: file_ref.id_unchecked().into(),
        read_secret: file_ref.read_secret(),
        content_hash: hash,
        size,
        created_at: TimestampViaI64(completed_at),
        content_type,
    };
    // Through the module, so that views that read files' metadata are re-evaluated. Look the module up
    // again, since the database may have been published while the bytes were arriving.
    let module = match find_database_module(&ctx, &database).await {
        Ok(current) => current,
        Err(_) => modules.borrow().clone(),
    };
    // Publishing keeps the database, but resetting replaces it, and these bytes went to the old one's
    // store. Recording them in the new one would leave a record its store can never confirm.
    if !module
        .relational_db()
        .files()
        .is_some_and(|current| Arc::ptr_eq(current, &files))
    {
        return Err(error(
            StatusCode::SERVICE_UNAVAILABLE,
            "the database was reset during the upload; retry it",
        ));
    }
    match module
        .insert_uploaded_file(row, upload, sender)
        .await
        .map_err(log_and_500)?
    {
        UploadedFileRecorded::Inserted {
            tx_offset,
            durable_offset,
        } => {
            let offset = tx_offset
                .await
                .map_err(|_| log_and_500("the file's record was not committed"))?;
            if let Some(mut durable) = durable_offset {
                durable.wait_for(offset).await.map_err(log_and_500)?;
            }
        }
        // Another attempt with the same key completed first. Its file is the answer, and these bytes
        // will be reclaimed.
        UploadedFileRecorded::KeyAlreadyCompleted { file_id } => {
            return uploaded_file_response(&db, file_id, StatusCode::CREATED, Some(hash)).await;
        }
        // Retrying would fail the same way until the module changes. The bytes will be reclaimed.
        UploadedFileRecorded::ViewFailed { message } => {
            return Err(error(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("the upload can't be recorded because a view failed: {message}"),
            ));
        }
    }

    Ok(upload_response(StatusCode::CREATED, file_ref, size, hash))
}

/// Receives and hashes an upload's body, which must be `declared_size` bytes, and match the
/// `Content-Digest` SHA-256 if there was one.
async fn receive_body(
    files: &DatabaseFiles,
    body: Body,
    declared_size: u64,
    expected_sha256: Option<[u8; 32]>,
) -> axum::response::Result<engine_files::Spooled> {
    let mut sha256 = expected_sha256.map(|_| <sha2::Sha256 as sha2::Digest>::new());
    let mut spool = files.store().spool().await.map_err(store_unavailable)?;
    let mut stream = body.into_data_stream();
    let deadline = tokio::time::Instant::now() + UPLOAD_TIMEOUT;
    loop {
        let idle_deadline = tokio::time::Instant::now() + UPLOAD_IDLE_TIMEOUT;
        let chunk = match tokio::time::timeout_at(idle_deadline.min(deadline), stream.try_next()).await {
            Ok(chunk) => {
                chunk.map_err(|e| error(StatusCode::BAD_REQUEST, format!("failed to read the upload: {e}")))?
            }
            Err(_) if idle_deadline < deadline => {
                return Err(error(StatusCode::REQUEST_TIMEOUT, "the upload stopped sending bytes"));
            }
            Err(_) => return Err(error(StatusCode::REQUEST_TIMEOUT, "the upload took too long")),
        };
        let Some(chunk) = chunk else { break };
        if spool.size() + chunk.len() as u64 > declared_size {
            return Err(error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "the body is longer than its Content-Length",
            ));
        }
        if let Some(sha256) = &mut sha256 {
            sha2::Digest::update(sha256, &chunk);
        }
        spool.write(&chunk).await.map_err(store_unavailable)?;
    }
    if spool.size() != declared_size {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "the body is shorter than its Content-Length",
        ));
    }
    let spooled = spool.finish().await.map_err(store_unavailable)?;
    if let (Some(expected), Some(sha256)) = (expected_sha256, sha256) {
        let actual: [u8; 32] = sha2::Digest::finalize(sha256).into();
        if actual != expected {
            return Err(error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "the body doesn't match its Content-Digest",
            ));
        }
    }
    Ok(spooled)
}

#[derive(Deserialize)]
pub struct UploadKeyParams {
    key: String,
}

/// `GET /v1/database/:name_or_identity/files/uploads/:key`
///
/// Returns the saved response of an upload the caller completed with this `Idempotency-Key`,
/// for a client that lost the original response, or 404 if none is remembered.
pub async fn completed_upload<S: ControlStateDelegate + NodeDelegate>(
    State(ctx): State<S>,
    Extension(ResolvedDatabase(database)): Extension<ResolvedDatabase>,
    auth: SpacetimeAuthHeader,
    Path(UploadKeyParams { key }): Path<UploadKeyParams>,
) -> axum::response::Result<Response> {
    let Some(sender) = auth.get().map(|auth| auth.claims.identity) else {
        return Err(error(
            StatusCode::UNAUTHORIZED,
            "looking up an upload needs an Authorization header",
        ));
    };
    let (db, _files, _module) = database_files(&ctx, &database).await?;
    let file_id = completed_upload_file(&db, sender, key).await?.ok_or_else(|| {
        error(
            StatusCode::NOT_FOUND,
            "no upload with this key completed in the last day",
        )
    })?;
    let mut response = uploaded_file_response(&db, file_id, StatusCode::OK, None).await?;
    response.headers_mut().remove(IDEMPOTENT_REPLAY_HEADER);
    Ok(response)
}

#[derive(Deserialize)]
pub struct FileParams {
    file_ref: String,
}

#[derive(Deserialize)]
pub struct ServeParams {
    /// Serve as an attachment with this file name.
    download: Option<String>,
    /// Serve with this content type instead of the stored one.
    #[serde(rename = "type")]
    content_type: Option<String>,
}

/// Looks up the live file a reference names. A malformed or forged reference, or a deleted file,
/// finds nothing.
async fn find_file(db: &Arc<RelationalDB>, file_ref: &str) -> axum::response::Result<StFileRow> {
    let not_found = || error(StatusCode::NOT_FOUND, "no such file");
    let file_ref: FileRef = file_ref.parse().map_err(|_| not_found())?;
    let db = db.clone();
    tokio::task::spawn_blocking(move || {
        db.with_read_only(Workload::Internal, |tx| {
            engine_files::live_file_row_for_ref(tx, file_ref)
        })
    })
    .await
    .map_err(log_and_500)?
    .map_err(log_and_500)?
    .ok_or_else(not_found)
}

/// Parses a single-range `Range` header against an object of `len` bytes.
///
/// `Ok(None)` means serve the whole object; `Err(())` means the range is unsatisfiable.
fn parse_range(headers: &HeaderMap, len: u64) -> Result<Option<Range<u64>>, ()> {
    let Some(value) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) else {
        return Ok(None);
    };
    // Multiple ranges and other units aren't supported; serve the whole object instead, as RFC 9110 allows.
    let Some(spec) = value.strip_prefix("bytes=").filter(|spec| !spec.contains(',')) else {
        return Ok(None);
    };
    // RFC 9110 has a server ignore a malformed range and serve the whole object.
    let Some((start, end)) = spec.split_once('-') else {
        return Ok(None);
    };
    let range = match (start.trim(), end.trim()) {
        ("", suffix) => {
            let Ok(suffix) = suffix.parse::<u64>() else {
                return Ok(None);
            };
            len.saturating_sub(suffix)..len
        }
        (start, end) => {
            let Ok(start) = start.parse::<u64>() else {
                return Ok(None);
            };
            let end = match end {
                "" => len,
                end => match end.parse::<u64>() {
                    Ok(end) if end >= start => end.saturating_add(1).min(len),
                    _ => return Ok(None),
                },
            };
            start..end
        }
    };
    // A range that starts at or past the end, or an empty suffix, can't be satisfied.
    if range.start >= range.end {
        return Err(());
    }
    Ok(Some(range))
}

/// `GET` and `HEAD /v1/database/:name_or_identity/files/:file_ref`
///
/// Serves a file's bytes, or a range of them. Holding the reference is the authorization.
pub async fn download<S: ControlStateDelegate + NodeDelegate>(
    State(ctx): State<S>,
    Extension(ResolvedDatabase(database)): Extension<ResolvedDatabase>,
    Path(FileParams { file_ref }): Path<FileParams>,
    Query(params): Query<ServeParams>,
    method: http::Method,
    headers: HeaderMap,
) -> axum::response::Result<Response> {
    download_inner(ctx, database, file_ref, params, method == http::Method::HEAD, headers).await
}

async fn download_inner<S: ControlStateDelegate + NodeDelegate>(
    ctx: S,
    database: spacetimedb::messages::control_db::Database,
    file_ref: String,
    params: ServeParams,
    head: bool,
    headers: HeaderMap,
) -> axum::response::Result<Response> {
    let (db, files, _module) = database_files(&ctx, &database).await?;
    // Deleting a file revokes its downloads at once, though its bytes stay until history no longer
    // needs them.
    let row = find_file(&db, &file_ref).await?;
    let etag = format!("\"{}\"", row.content_hash.to_hex());

    let content_type = served_content_type(params.content_type.as_deref(), row.content_type.as_deref());
    let mut builder = Response::builder()
        .header(header::ETAG, &etag)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_TYPE, content_type)
        .header(header::LAST_MODIFIED, httpdate(row.created_at.0))
        // Contents never change, but a cached copy can outlive the file's reclamation.
        .header(header::CACHE_CONTROL, "private, max-age=3600")
        .header(header::CONTENT_SECURITY_POLICY, "sandbox")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::REFERRER_POLICY, "no-referrer")
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*");
    if let Some(name) = &params.download {
        // Keep the name a valid quoted string: visible ASCII and spaces, without quotes or backslashes.
        let name: String = name
            .chars()
            .map(|c| match c {
                ' '..='~' if c != '"' && c != '\\' => c,
                _ => '_',
            })
            .collect();
        builder = builder.header(header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\""));
    }

    if if_none_match_matches(&headers, &etag) {
        return builder
            .status(StatusCode::NOT_MODIFIED)
            .body(Body::empty())
            .map_err(log_and_500);
    }

    let len = row.size;
    let range = match parse_range(&headers, len) {
        Ok(range) => range,
        Err(()) => {
            return Ok((
                StatusCode::RANGE_NOT_SATISFIABLE,
                [(header::CONTENT_RANGE, format!("bytes */{len}"))],
            )
                .into_response())
        }
    };
    let (status, served) = match range {
        Some(range) => {
            builder = builder.header(
                header::CONTENT_RANGE,
                format!("bytes {}-{}/{len}", range.start, range.end - 1),
            );
            (StatusCode::PARTIAL_CONTENT, range)
        }
        None => (StatusCode::OK, 0..len),
    };
    builder = builder.header(header::CONTENT_LENGTH, served.end - served.start);

    // Serve from the store. A file a reducer just created may not be persisted yet,
    // in which case its bytes are still staged in the database.
    let lookup = files.begin_store_lookup();
    let body = match read_stored(&files, &row.content_hash, served.clone(), head).await {
        Ok(body) => body,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let hash = row.content_hash;
            let staged = tokio::task::spawn_blocking(move || {
                db.with_read_only(Workload::Internal, |tx| engine_files::staged_bytes(tx, hash))
            })
            .await
            .map_err(log_and_500)?
            .map_err(log_and_500)?;
            match staged {
                Some(_) if head => Body::empty(),
                Some(bytes) => Body::from(bytes[served.start as usize..served.end as usize].to_vec()),
                // The upload may have finished, and its staged row been deleted, since the first read.
                None => match read_stored(&files, &hash, served.clone(), head).await {
                    Ok(body) => body,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        files.note_missing(hash, lookup);
                        return Err(error(StatusCode::NOT_FOUND, "no such file"));
                    }
                    Err(e) => return Err(store_unavailable(e)),
                },
            }
        }
        Err(e) => return Err(store_unavailable(e)),
    };
    let body = count_download_bytes(database.database_identity, body);
    builder.status(status).body(body).map_err(log_and_500)
}

/// Counts `body`'s bytes into `spacetime_file_storage_download_bytes_total` as they are sent, so
/// a download the client abandons counts what was sent before it stopped, not the whole file.
///
/// Billing needs this counter to only ever grow, so unlike the response-size metric, its labels are
/// never removed when a database's host exits.
fn count_download_bytes(database_identity: Identity, body: Body) -> Body {
    let counter = DB_METRICS
        .file_storage_download_bytes
        .with_label_values(&database_identity);
    Body::new(body.map_frame(move |frame| {
        if let Some(data) = frame.data_ref() {
            counter.inc_by(data.len() as u64);
        }
        frame
    }))
}

/// Reads `range` of the object `hash` from the store, or for a HEAD request, which has no body,
/// only checks that the object exists.
async fn read_stored(
    files: &DatabaseFiles,
    hash: &spacetimedb_lib::Hash,
    range: Range<u64>,
    head: bool,
) -> std::io::Result<Body> {
    if head {
        return match files.store().size(hash).await? {
            Some(_) => Ok(Body::empty()),
            None => Err(std::io::ErrorKind::NotFound.into()),
        };
    }
    Ok(Body::from_stream(files.store().read(hash, range).await?))
}

/// Whether `If-None-Match` names `etag`, compared weakly as RFC 9110 requires: `*`, or a list of
/// entity tags of which any matches regardless of a `W/` prefix.
fn if_none_match_matches(headers: &HeaderMap, etag: &str) -> bool {
    headers.get_all(header::IF_NONE_MATCH).iter().any(|value| {
        value.to_str().is_ok_and(|value| {
            value
                .split(',')
                .map(str::trim)
                .any(|tag| tag == "*" || tag.strip_prefix("W/").unwrap_or(tag) == etag)
        })
    })
}

/// The content type to serve: the requested one if it's valid, else the stored one, else
/// `application/octet-stream`. A stored type was validated when the file was created, but fall back
/// rather than fail if not.
fn served_content_type<'a>(requested: Option<&'a str>, stored: Option<&'a str>) -> &'a str {
    let valid = |ty: &&str| spacetimedb_lib::file::is_valid_content_type(ty);
    requested
        .filter(valid)
        .or(stored.filter(valid))
        .unwrap_or("application/octet-stream")
}

/// Formats a timestamp as an HTTP date.
fn httpdate(ts: Timestamp) -> String {
    ts.to_chrono_date_time()
        .map(|dt| dt.format("%a, %d %b %Y %H:%M:%S GMT").to_string())
        .unwrap_or_default()
}

/// `GET /v1/database/:name_or_identity/files/:file_ref/metadata`
///
/// Returns the file's live record. Unlike a download, this fails as soon as the file is deleted.
pub async fn metadata<S: ControlStateDelegate + NodeDelegate>(
    State(ctx): State<S>,
    Extension(ResolvedDatabase(database)): Extension<ResolvedDatabase>,
    Path(FileParams { file_ref }): Path<FileParams>,
) -> axum::response::Result<Response> {
    let (db, _files, _module) = database_files(&ctx, &database).await?;
    let row = find_file(&db, &file_ref).await?;
    let metadata = row.metadata();
    Ok(axum::Json(serde_json::json!({
        "file_ref": metadata.file_ref().to_string(),
        "size": metadata.size(),
        "content_hash": metadata.content_hash().to_hex().to_string(),
        "created_at": metadata.created_at().to_string(),
        "content_type": metadata.content_type(),
    }))
    .into_response())
}

/// `DELETE /v1/database/:name_or_identity/files/:file_ref`
///
/// Deletes a live file if the module's `allow_file_delete` reducer agrees. The reducer runs in the
/// transaction that deletes the file, so a refusal leaves both the file and the module's tables as
/// they were.
pub async fn delete<S: ControlStateDelegate + NodeDelegate>(
    State(ctx): State<S>,
    Extension(ResolvedDatabase(database)): Extension<ResolvedDatabase>,
    auth: SpacetimeAuthHeader,
    Path(FileParams { file_ref }): Path<FileParams>,
) -> axum::response::Result<Response> {
    let not_found = || error(StatusCode::NOT_FOUND, "no such file");
    let Some(auth) = auth.get() else {
        return Err(error(
            StatusCode::UNAUTHORIZED,
            "deleting a file needs an Authorization header",
        ));
    };
    let file_ref: FileRef = file_ref.parse().map_err(|_| not_found())?;
    let (_db, _files, modules) = database_files(&ctx, &database).await?;
    let sender = auth.claims.identity;
    let outcome = with_connection(
        modules,
        auth.into(),
        sender,
        async move |module: ModuleHost, sender: Identity, connection_id: ConnectionId| {
            module
                .call_allow_file_delete(sender, connection_id, file_ref)
                .await
                .map_err(log_and_500)
        },
    )
    .await?;
    match outcome {
        FileDeleteOutcome::NotAllowed => Err(error(
            StatusCode::FORBIDDEN,
            "this database doesn't allow deleting files: it defines no allow_file_delete reducer",
        )),
        FileDeleteOutcome::NotFound => Err(not_found()),
        FileDeleteOutcome::Called(ReducerOutcome::Committed) => Ok(StatusCode::NO_CONTENT.into_response()),
        FileDeleteOutcome::Called(ReducerOutcome::Failed(message)) => {
            Err(error(StatusCode::FORBIDDEN, message.to_string()))
        }
        FileDeleteOutcome::Called(ReducerOutcome::BudgetExceeded) => {
            Err(error(StatusCode::PAYMENT_REQUIRED, "out of energy"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(value: &str, len: u64) -> Result<Option<Range<u64>>, ()> {
        let mut headers = HeaderMap::new();
        headers.insert(header::RANGE, HeaderValue::from_str(value).unwrap());
        parse_range(&headers, len)
    }

    #[tokio::test]
    async fn counts_downloaded_body_bytes_as_sent() {
        let identity = Identity::from_byte_array([7; 32]);
        let counter = DB_METRICS.file_storage_download_bytes.with_label_values(&identity);
        let chunks: Vec<std::io::Result<bytes::Bytes>> = vec![Ok("hello ".into()), Ok("world".into())];
        let body = count_download_bytes(identity, Body::from_stream(futures::stream::iter(chunks)));
        assert_eq!(counter.get(), 0, "nothing is counted before it is sent");
        let sent = body.collect().await.unwrap().to_bytes();
        assert_eq!(&sent[..], b"hello world");
        assert_eq!(counter.get(), 11);
    }

    #[test]
    fn parses_content_digests() {
        let digest = |value: &str| {
            let mut headers = HeaderMap::new();
            headers.insert("content-digest", HeaderValue::from_str(value).unwrap());
            parse_content_digest(&headers).map_err(|_| ())
        };
        // SHA-256 of "hello".
        let hello = "LPJNul+wow4m6DsqxbninhsWHlwfp0JecwQzYpOLmCQ=";
        assert_eq!(parse_content_digest(&HeaderMap::new()).ok(), Some(None));
        assert!(digest(&format!("sha-256=:{hello}:")).unwrap().is_some());
        assert!(digest(&format!("sha-512=:AAAA:, sha-256=:{hello}:")).unwrap().is_some());
        assert_eq!(digest("sha-512=:AAAA:"), Ok(None));
        assert!(digest(&format!("sha-256=:{}:", hello.trim_end_matches('=')))
            .unwrap()
            .is_some());
        assert!(digest(&format!("sha-256=:{hello}:;foo=1")).unwrap().is_some());
        assert_eq!(digest("unencoded, sha-512=:AAAA:"), Ok(None));
        assert!(digest("sha-256=nocolons").is_err());
        assert!(digest("sha-256=:AAAA:").is_err(), "too short for SHA-256");
    }

    #[test]
    fn matches_if_none_match_weakly() {
        let matches = |values: &[&str]| {
            let mut headers = HeaderMap::new();
            for value in values {
                headers.append(header::IF_NONE_MATCH, HeaderValue::from_str(value).unwrap());
            }
            if_none_match_matches(&headers, "\"abc\"")
        };
        assert!(matches(&["\"abc\""]));
        assert!(matches(&["W/\"abc\""]));
        assert!(matches(&["\"x\", \"abc\""]));
        assert!(matches(&["\"x\"", "\"abc\""]));
        assert!(matches(&["*"]));
        assert!(!matches(&[]));
        assert!(!matches(&["\"x\""]));
        assert!(!matches(&["abc"]), "an entity tag is quoted");
    }

    #[test]
    fn serves_the_requested_then_the_stored_content_type() {
        assert_eq!(served_content_type(Some("text/plain"), Some("image/png")), "text/plain");
        assert_eq!(served_content_type(Some("bad\r\ntype"), Some("image/png")), "image/png");
        assert_eq!(served_content_type(None, Some("image/png")), "image/png");
        assert_eq!(
            served_content_type(Some("bad\r\ntype"), None),
            "application/octet-stream"
        );
    }

    #[test]
    fn parses_ranges() {
        assert_eq!(parse_range(&HeaderMap::new(), 10), Ok(None));
        assert_eq!(range("bytes=0-4", 10), Ok(Some(0..5)));
        assert_eq!(range("bytes=5-", 10), Ok(Some(5..10)));
        assert_eq!(range("bytes=-3", 10), Ok(Some(7..10)));
        assert_eq!(range("bytes=8-100", 10), Ok(Some(8..10)));
        assert_eq!(range("bytes=10-", 10), Err(()));
        assert_eq!(range("bytes=-0", 10), Err(()));
        assert_eq!(range("bytes=0-", 0), Err(()));
        // Malformed ranges are ignored.
        assert_eq!(range("bytes=5-4", 10), Ok(None));
        assert_eq!(range("bytes=abc", 10), Ok(None));
        assert_eq!(range("bytes=-", 10), Ok(None));
        // Multiple ranges fall back to the whole file.
        assert_eq!(range("bytes=0-1,3-4", 10), Ok(None));
    }
}
