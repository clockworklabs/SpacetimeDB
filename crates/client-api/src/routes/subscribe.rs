use std::fmt::Display;
use std::future::Future;
use std::num::NonZeroUsize;
use std::panic;
use std::pin::{pin, Pin};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use async_stream::stream;
use axum::extract::{Path, Query, State};
use axum::response::IntoResponse;
use axum::Extension;
use axum_extra::TypedHeader;
use bytes::Bytes;
use bytestring::ByteString;
use crossbeam_queue::ArrayQueue;
use derive_more::From;
use futures::{pin_mut, Sink, SinkExt, Stream, StreamExt};
use http::{HeaderValue, StatusCode};
use prometheus::{Histogram, IntGauge};
use scopeguard::defer;
use serde::Deserialize;
use spacetimedb::client::messages::{
    serialize, serialize_v3, IdentityTokenMessage, InUseSerializeBuffer, SerializeBuffer, SwitchedServerMessage,
    ToProtocol,
};
use spacetimedb::client::{
    ClientActorId, ClientConfig, ClientConnection, ClientConnectionReceiver, DataMessage, MessageExecutionError,
    MessageHandleError, MeteredReceiver, MeteredSender, OutboundMessage, Protocol, SessionBusy, SessionId,
    SessionReservation, WsVersion,
};
use spacetimedb::host::module_host::ClientConnectedError;
use spacetimedb::host::NoSuchModule;
use spacetimedb::subscription::row_list_builder_pool::BsatnRowListBuilderPool;
use spacetimedb::util::spawn_rayon;
use spacetimedb::worker_metrics::{
    record_client_rejection, ClientDisconnectCause, ClientDisconnectRecorder, ClientRejectCause, WORKER_METRICS,
};
use spacetimedb::Identity;
use spacetimedb_client_api_messages::websocket::common::{
    truncate_ws_close_reason, CLIENT_CONNECTED_REJECTED_CLOSE_CODE, SESSION_BUSY_CLOSE_CODE,
};
use spacetimedb_client_api_messages::websocket::v1 as ws_v1;
use spacetimedb_client_api_messages::websocket::v2 as ws_v2;
use spacetimedb_client_api_messages::websocket::v3 as ws_v3;
use spacetimedb_lib::bsatn;
use spacetimedb_lib::connection_id::{ConnectionId, ConnectionIdForUrl};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::error::Elapsed;
use tokio::time::{sleep_until, timeout, Instant};
use tokio_tungstenite::tungstenite::protocol::frame::coding::{Data, OpCode};
use tokio_tungstenite::tungstenite::protocol::frame::Frame;
use tokio_tungstenite::tungstenite::Utf8Bytes;

use crate::auth::SpacetimeAuth;
use crate::util::serde::humantime_duration;
use crate::util::websocket::{
    CloseCode, CloseFrame, Message as WsMessage, WebSocketConfig, WebSocketStream, WebSocketUpgrade, WsError,
};
use crate::util::{async_cleanup_guard, NameOrIdentity, XForwardedFor};
use crate::{log_and_500, Authorization, ControlStateDelegate, NodeDelegate};

#[allow(clippy::declare_interior_mutable_const)]
pub const TEXT_PROTOCOL: HeaderValue = HeaderValue::from_static(ws_v1::TEXT_PROTOCOL);
#[allow(clippy::declare_interior_mutable_const)]
pub const BIN_PROTOCOL: HeaderValue = HeaderValue::from_static(ws_v1::BIN_PROTOCOL);
#[allow(clippy::declare_interior_mutable_const)]
pub const V2_BIN_PROTOCOL: HeaderValue = HeaderValue::from_static(ws_v2::BIN_PROTOCOL);
#[allow(clippy::declare_interior_mutable_const)]
pub const V3_BIN_PROTOCOL: HeaderValue = HeaderValue::from_static(ws_v3::BIN_PROTOCOL);

pub trait HasWebSocketOptions {
    fn websocket_options(&self) -> WebSocketOptions;
}

impl<T: HasWebSocketOptions> HasWebSocketOptions for Arc<T> {
    fn websocket_options(&self) -> WebSocketOptions {
        (**self).websocket_options()
    }
}

#[derive(Deserialize)]
pub struct SubscribeParams {
    pub name_or_identity: NameOrIdentity,
}

#[derive(Deserialize)]
pub struct SubscribeQueryParams {
    pub connection_id: Option<ConnectionIdForUrl>,
    /// A client-generated identifier for a logical client session,
    /// stable across the reconnects of one client connection object.
    ///
    /// When a connection supplies a session id still held by a live
    /// connection of the same identity, this connection is refused with
    /// [`SESSION_BUSY_CLOSE_CODE`] and the old one is torn down. A retry
    /// succeeds once the old connection's `client_disconnected` has run, so the
    /// module never observes two live connections for one session.
    /// See [`spacetimedb::client::ClientSessionIndex`].
    ///
    /// Connections which do not supply one behave exactly as before.
    pub session_id: Option<SessionIdForUrl>,
    #[serde(default)]
    pub compression: ws_v1::Compression,
    /// Whether we want "light" responses, tailored to network bandwidth constrained clients.
    /// This knob works by setting other, more specific, knobs to the value.
    #[serde(default)]
    pub light: bool,
    /// If `true`, send the subscription updates only after the transaction
    /// offset they're computed from is confirmed to be durable.
    ///
    /// If `false`, send them immediately.
    #[serde(default)]
    pub confirmed: Option<bool>,
}

/// A [`SessionId`] as supplied in the `session_id` query parameter.
/// Represented by a 32-character hex string.
pub struct SessionIdForUrl(SessionId);

impl<'de> Deserialize<'de> for SessionIdForUrl {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let hex = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
        let value = u128::from_str_radix(&hex, 16)
            .map_err(|_| serde::de::Error::custom("session_id must be a hex-encoded 128-bit value"))?;
        Ok(Self(SessionId::from_u128(value)))
    }
}

impl From<SessionIdForUrl> for SessionId {
    fn from(session_id: SessionIdForUrl) -> Self {
        session_id.0
    }
}

fn resolve_confirmed_reads_default(version: WsVersion, confirmed: Option<bool>) -> bool {
    if let Some(confirmed) = confirmed {
        return confirmed;
    }
    match version {
        WsVersion::V1 => false,
        WsVersion::V2 | WsVersion::V3 => crate::DEFAULT_CONFIRMED_READS,
    }
}

pub fn generate_random_connection_id() -> ConnectionId {
    ConnectionId::from_le_byte_array(rand::random())
}

pub async fn handle_websocket<S>(
    State(ctx): State<S>,
    Path(SubscribeParams { name_or_identity }): Path<SubscribeParams>,
    Query(SubscribeQueryParams {
        connection_id,
        session_id,
        compression,
        light,
        confirmed,
    }): Query<SubscribeQueryParams>,
    forwarded_for: Option<TypedHeader<XForwardedFor>>,
    Extension(auth): Extension<SpacetimeAuth>,
    ws: WebSocketUpgrade,
) -> axum::response::Result<impl IntoResponse>
where
    S: NodeDelegate + ControlStateDelegate + HasWebSocketOptions + Authorization,
{
    if connection_id.is_some() {
        // TODO: Bump this up to `log::warn!` after removing the client SDKs' uses of that parameter.
        log::debug!("The connection_id query parameter to the subscribe HTTP endpoint is internal and will be removed in a future version of SpacetimeDB.");
    }

    let connection_id = connection_id
        .map(ConnectionId::from)
        .unwrap_or_else(generate_random_connection_id);

    if connection_id == ConnectionId::ZERO {
        Err((
            StatusCode::BAD_REQUEST,
            "Invalid connection ID: the all-zeros ConnectionId is reserved.",
        ))?;
    }

    let db_identity = name_or_identity.resolve(&ctx).await?;
    let sql_auth = match ctx.authorize_sql(auth.claims.identity, db_identity).await {
        Ok(sql_auth) => sql_auth,
        Err(err) => {
            record_client_rejection(db_identity, ClientRejectCause::AuthorizationFailed);
            return Err(err.into());
        }
    };

    #[derive(Clone, Copy)]
    struct NegotiatedProtocol {
        protocol: Protocol,
        version: WsVersion,
    }

    let (res, ws_upgrade, protocol) = ws.select_protocol([
        (
            V3_BIN_PROTOCOL,
            NegotiatedProtocol {
                protocol: Protocol::Binary,
                version: WsVersion::V3,
            },
        ),
        (
            V2_BIN_PROTOCOL,
            NegotiatedProtocol {
                protocol: Protocol::Binary,
                version: WsVersion::V2,
            },
        ),
        (
            BIN_PROTOCOL,
            NegotiatedProtocol {
                protocol: Protocol::Binary,
                version: WsVersion::V1,
            },
        ),
        (
            TEXT_PROTOCOL,
            NegotiatedProtocol {
                protocol: Protocol::Text,
                version: WsVersion::V1,
            },
        ),
    ]);

    let negotiated = match protocol {
        Some(protocol) => protocol,
        None => {
            record_client_rejection(db_identity, ClientRejectCause::InvalidProtocol);
            Err((StatusCode::BAD_REQUEST, "no valid protocol selected"))?
        }
    };
    let client_config = ClientConfig {
        protocol: negotiated.protocol,
        version: negotiated.version,
        compression,
        tx_update_full: !light,
        confirmed_reads: resolve_confirmed_reads_default(negotiated.version, confirmed),
    };

    // TODO: Should also maybe refactor the code and the protocol to allow a single websocket
    // to connect to multiple modules

    let database = ctx
        .get_database_by_identity(&db_identity)
        .await
        .map_err(log_and_500)?
        .ok_or(StatusCode::NOT_FOUND)?;

    let leader = ctx.leader(database.id).await.map_err(Into::into)?;

    let identity_token = auth.creds.token().into();

    let mut module_rx = leader.module_watcher().await.map_err(log_and_500)?;

    let client_identity = auth.claims.identity;
    let client_id = ClientActorId {
        identity: client_identity,
        connection_id,
        name: ctx.client_actor_index().next_client_name(),
    };
    let session_id: Option<SessionId> = session_id.map(Into::into);
    let sessions = ctx.client_actor_index().sessions();

    let ws_config = WebSocketConfig::default()
        .max_message_size(Some(0x2000000))
        .max_frame_size(None)
        .accept_unmasked_frames(false);
    let ws_opts = ctx.websocket_options();

    tokio::spawn(async move {
        let mut ws = match ws_upgrade.upgrade(ws_config).await {
            Ok(ws) => ws,
            Err(err) => {
                record_client_rejection(db_identity, ClientRejectCause::WebsocketUpgradeError);
                log::warn!("websocket: WebSocket init error: {err}");
                return;
            }
        };

        let identity = client_id.identity;
        let client_log_string = match forwarded_for {
            Some(TypedHeader(XForwardedFor(ip))) => {
                format!("ip {ip} with Identity {identity} and ConnectionId {connection_id}")
            }
            None => format!("unknown ip with Identity {identity} and ConnectionId {connection_id}"),
        };

        log::debug!("websocket: New client connected from {client_log_string}");

        // Reserved before `client_connected` so that no two connections of one
        // session run it. Released by the actor's teardown after the
        // module-side disconnect, so a retry finds `client_disconnected` run.
        let session = match session_id {
            Some(session_id) => match sessions.try_reserve(db_identity, client_id, session_id) {
                Ok(reservation) => Some(reservation),
                Err(SessionBusy) => {
                    WORKER_METRICS
                        .ws_clients_session_busy
                        .with_label_values(&db_identity)
                        .inc();
                    log::debug!("websocket: Refusing connection for {client_log_string}: session {session_id} is busy");
                    let close = CloseFrame {
                        code: CloseCode::from(SESSION_BUSY_CLOSE_CODE),
                        reason: "session busy".into(),
                    };
                    if let Err(e) = ws.close(Some(close)).await {
                        log::debug!("websocket: Error refusing connection for {client_log_string}: {e}");
                    }
                    return;
                }
            },
            None => None,
        };

        let connected = match ClientConnection::call_client_connected_maybe_reject(
            &mut module_rx,
            client_id,
            auth.clone().into(),
        )
        .await
        {
            Ok(connected) => {
                log::debug!("websocket: client_connected returned Ok for {client_log_string}");
                connected
            }
            Err(e) => {
                match &e {
                    ClientConnectedError::Rejected(_) => {
                        log::debug!("websocket: Rejecting connection for {client_log_string} due to rejection from client_connected reducer: {e}");
                    }
                    ClientConnectedError::OutOfEnergy => {
                        log::debug!("websocket: Rejecting connection for {client_log_string} due to out of energy error from client_connected reducer: {e}");
                    }
                    ClientConnectedError::Internal(_)
                    | ClientConnectedError::DBError(_)
                    | ClientConnectedError::ReducerCall(_) => {
                        log::warn!(
                            "websocket: Rejecting connection for {client_log_string} due to error running client_connected reducer: {e:#}"
                        );
                    }
                }
                let (cause, close) = client_connected_close_frame(&e);
                record_client_rejection(db_identity, cause);
                if let Err(close_err) = send_close_and_drain(&mut ws, close, ws_opts.close_handshake_timeout).await {
                    log::debug!("websocket: Error refusing connection for {client_log_string}: {close_err}");
                }
                return;
            }
        };

        log::debug!(
            "websocket: Database accepted connection from {client_log_string}; spawning ws_client_actor and ClientConnection"
        );

        let actor = |client: ClientConnection, receiver| {
            if let Some(session) = &session {
                session.establish(&client.sender());
            }
            ws_client_actor(ws_opts, client, ws, receiver, session)
        };
        let client = ClientConnection::spawn(
            client_id,
            auth.into(),
            sql_auth,
            client_config,
            leader.replica_id,
            module_rx,
            actor,
            connected,
        )
        .await;

        // Send the client their identity token message as the first message
        // NOTE: We're adding this to the protocol because some client libraries are
        // unable to access the http response headers.
        // Clients that receive the token from the response headers should ignore this
        // message.
        let send_res = match client.config.version {
            WsVersion::V1 => {
                let message = IdentityTokenMessage {
                    identity: client_identity,
                    token: identity_token,
                    connection_id,
                };
                client.send_message(None, OutboundMessage::V1(message.into()))
            }
            WsVersion::V2 | WsVersion::V3 => {
                let message = ws_v2::ServerMessage::InitialConnection(ws_v2::InitialConnection {
                    identity: client_identity,
                    connection_id,
                    token: identity_token,
                });
                client.send_message(None, OutboundMessage::V2(message))
            }
        };
        if let Err(e) = send_res {
            log::warn!("websocket: Error sending initial message to {client_log_string}: {e}");
        }
    });

    Ok(res)
}

/// Send a WebSocket Close frame and drain incoming frames until the peer's Close reply, EOF, or
/// `drain_timeout`, matching [`ws_recv_loop`]'s close-handshake convention so unread client frames
/// in the TCP receive buffer do not trigger a reset that masks the Close frame.
async fn send_close_and_drain<S>(ws: &mut S, close: CloseFrame, drain_timeout: Duration) -> Result<(), WsError>
where
    S: Stream<Item = Result<WsMessage, WsError>> + Sink<WsMessage, Error = WsError> + Unpin,
{
    timeout(Duration::from_secs(5), ws.send(WsMessage::Close(Some(close))))
        .await
        .map_err(|_| {
            WsError::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "timed out sending close frame",
            ))
        })??;
    let _ = timeout(drain_timeout, async {
        while let Some(item) = ws.next().await {
            match item {
                Ok(WsMessage::Close(_)) | Err(_) => break,
                Ok(_) => continue,
            }
        }
    })
    .await;
    Ok(())
}

fn client_connected_close_frame(err: &ClientConnectedError) -> (ClientRejectCause, CloseFrame) {
    match err {
        ClientConnectedError::Rejected(msg) => (
            ClientRejectCause::ClientConnectedRejected,
            CloseFrame {
                code: CloseCode::from(CLIENT_CONNECTED_REJECTED_CLOSE_CODE),
                reason: truncate_ws_close_reason(msg).into(),
            },
        ),
        ClientConnectedError::OutOfEnergy => (
            ClientRejectCause::OutOfEnergy,
            CloseFrame {
                code: CloseCode::Again,
                reason: "Insufficient energy balance to run client_connected".into(),
            },
        ),
        ClientConnectedError::Internal(_) | ClientConnectedError::DBError(_) | ClientConnectedError::ReducerCall(_) => {
            (
                ClientRejectCause::ClientConnectedError,
                CloseFrame {
                    code: CloseCode::Error,
                    reason: "Internal error running client_connected".into(),
                },
            )
        }
    }
}

struct ActorState {
    pub client_id: ClientActorId,
    pub database: Identity,
    config: WebSocketOptions,
    disconnect_recorder: Option<ClientDisconnectRecorder>,
    closed: AtomicBool,
    got_pong: AtomicBool,
    /// When the last `Ping` frame was written to the socket.
    /// Taken when the corresponding `Pong` arrives, to observe the roundtrip time.
    last_ping_sent: Mutex<Option<Instant>>,
    // used to determine if the connection is idle.
    last_activity: Arc<Mutex<Instant>>,
}

impl ActorState {
    pub fn new(
        database: Identity,
        client_id: ClientActorId,
        config: WebSocketOptions,
        disconnect_recorder: Option<ClientDisconnectRecorder>,
    ) -> Self {
        Self {
            database,
            client_id,
            config,
            disconnect_recorder,
            closed: AtomicBool::new(false),
            got_pong: AtomicBool::new(true),
            last_ping_sent: Mutex::new(None),
            last_activity: Arc::new(Mutex::new(Instant::now())),
        }
    }

    pub fn closed(&self) -> bool {
        self.closed.load(Ordering::Relaxed)
    }

    pub fn close(&self) -> bool {
        self.closed.swap(true, Ordering::Relaxed)
    }

    pub fn set_ponged(&self) {
        self.got_pong.store(true, Ordering::Relaxed);
    }

    pub fn reset_ponged(&self) -> bool {
        self.got_pong.swap(false, Ordering::Relaxed)
    }

    /// Record that a `Ping` frame was written to the socket.
    fn record_ping_sent(&self) {
        *self.last_ping_sent.lock().unwrap() = Some(Instant::now());
    }

    /// Record that the client's `Pong` was processed,
    /// observing the ping-pong roundtrip time.
    ///
    /// This time includes any queueing of the `Ping` behind other outgoing
    /// data in the TCP stream.
    fn record_pong(&self) {
        if let Some(sent) = self.last_ping_sent.lock().unwrap().take() {
            WORKER_METRICS
                .websocket_pong_rtt
                .with_label_values(&self.database)
                .observe(sent.elapsed().as_secs_f64());
        }
    }

    // Update the `last_activity watermark` to indicate that the connection is still active.
    pub fn record_activity(&self) {
        let mut last_activity = self.last_activity.lock().unwrap();
        *last_activity = Instant::now();
    }

    // This future completes if `self.config.idle_timeout` has elapsed since `self.record_activity()` was last called.
    pub fn idle_timer(&self) -> impl Future<Output = ()> + use<> {
        ws_idle_timer(self.last_activity.clone(), self.config.idle_timeout)
    }

    #[cfg(test)]
    pub fn get_last_activity(&self) -> Instant {
        let last_activity = self.last_activity.lock().unwrap();
        *last_activity
    }

    pub fn record_disconnect(&self, cause: ClientDisconnectCause) -> bool {
        self.disconnect_recorder
            .as_ref()
            .is_some_and(|recorder| recorder.record(cause))
    }
}

/// Configuration for WebSocket connections.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct WebSocketOptions {
    /// Interval at which to send `Ping` frames.
    ///
    /// We use pings for connection keep-alive.
    /// Value must be smaller than `idle_timeout`.
    ///
    /// Default: 15s
    #[serde(with = "humantime_duration")]
    #[serde(default = "WebSocketOptions::default_ping_interval")]
    pub ping_interval: Duration,
    /// Amount of time after which an idle connection is closed.
    ///
    /// A connection is considered idle if no data is received from the client,
    /// including `Pong` frames answering our keep-alive `Ping`s.
    ///
    /// Value must be greater than `ping_interval`.
    ///
    /// Default: 30s
    #[serde(with = "humantime_duration")]
    #[serde(default = "WebSocketOptions::default_idle_timeout")]
    pub idle_timeout: Duration,
    /// For how long to keep draining the incoming messages until a client close
    /// is received.
    ///
    /// Default: 250ms
    #[serde(with = "humantime_duration")]
    #[serde(default = "WebSocketOptions::default_close_handshake_timeout")]
    pub close_handshake_timeout: Duration,
    /// Maximum number of messages to queue for processing.
    ///
    /// If this number is exceeded, the client is disconnected.
    ///
    /// Default: 16384
    #[serde(default = "WebSocketOptions::default_incoming_queue_length")]
    pub incoming_queue_length: NonZeroUsize,
}

impl Default for WebSocketOptions {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl WebSocketOptions {
    const DEFAULT_PING_INTERVAL: Duration = Duration::from_secs(15);
    const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
    const DEFAULT_CLOSE_HANDSHAKE_TIMEOUT: Duration = Duration::from_millis(250);
    const DEFAULT_INCOMING_QUEUE_LENGTH: NonZeroUsize = NonZeroUsize::new(16384).expect("16384 > 0, qed");

    const DEFAULT: Self = Self {
        ping_interval: Self::DEFAULT_PING_INTERVAL,
        idle_timeout: Self::DEFAULT_IDLE_TIMEOUT,
        close_handshake_timeout: Self::DEFAULT_CLOSE_HANDSHAKE_TIMEOUT,
        incoming_queue_length: Self::DEFAULT_INCOMING_QUEUE_LENGTH,
    };

    const fn default_ping_interval() -> Duration {
        Self::DEFAULT_PING_INTERVAL
    }

    const fn default_idle_timeout() -> Duration {
        Self::DEFAULT_IDLE_TIMEOUT
    }

    const fn default_close_handshake_timeout() -> Duration {
        Self::DEFAULT_CLOSE_HANDSHAKE_TIMEOUT
    }

    const fn default_incoming_queue_length() -> NonZeroUsize {
        Self::DEFAULT_INCOMING_QUEUE_LENGTH
    }
}

async fn ws_client_actor(
    options: WebSocketOptions,
    client: ClientConnection,
    ws: WebSocketStream,
    sendrx: ClientConnectionReceiver,
    session: Option<SessionReservation>,
) {
    // Runs the module-side disconnect even if this task gets cancelled.
    let mut client = async_cleanup_guard((client, session), |(client, session)| {
        ws_client_teardown(client, session)
    });

    ws_client_actor_inner(&mut client.0, options, ws, sendrx).await;

    if let Err(e) = client.cleanup().await {
        log::error!("websocket client teardown task failed: {e}");
    }
}

/// Run the module-side disconnect, then free the connection's session.
///
/// The session is released only after `client_disconnected` has run, so that
/// a connection retrying for the same session observes it in order.
async fn ws_client_teardown(client: ClientConnection, session: Option<SessionReservation>) {
    client.disconnect().await;
    drop(session);
}

async fn ws_client_actor_inner(
    client: &mut ClientConnection,
    config: WebSocketOptions,
    ws: WebSocketStream,
    sendrx: ClientConnectionReceiver,
) {
    let database = client.module().info().database_identity;
    let client_id = client.id;
    let client_closed_metric = WORKER_METRICS.ws_clients_closed_connection.with_label_values(&database);
    let state = Arc::new(ActorState::new(
        database,
        client_id,
        config,
        client.disconnect_recorder(),
    ));

    // Channel for [`UnorderedWsMessage`]s.
    let (unordered_tx, unordered_rx) = mpsc::unbounded_channel();

    // Split websocket into send and receive halves.
    let (ws_send, ws_recv) = ws.split();

    let bsatn_rlb_pool = client.module().subscriptions().bsatn_rlb_pool.clone();

    // Spawn a task to send outgoing messages
    // obtained from `sendrx` and `unordered_rx`.
    let send_task = tokio::spawn(ws_send_loop(
        state.clone(),
        client.config,
        ws_send,
        sendrx,
        unordered_rx,
        bsatn_rlb_pool,
    ));
    // Spawn a task to handle incoming messages.
    let recv_task = tokio::spawn(ws_recv_task(
        state.clone(),
        client_closed_metric,
        {
            let client = client.clone();
            move |data, timer| {
                let client = client.clone();
                async move { client.handle_message(data, timer.into()).await }
            }
        },
        unordered_tx.clone(),
        ws_recv,
        client.config.version,
    ));
    let hotswap = {
        let client = client.clone();
        move || {
            let mut client = client.clone();
            async move { client.watch_module_host().await }
        }
    };

    ws_main_loop(state, hotswap, send_task, recv_task, move |msg| {
        let _ = unordered_tx.send(msg);
    })
    .await;
    log::trace!("Client connection ended: {client_id}");
}

/// How long to wait for the close handshake to complete after the server
/// initiated a close due to idle timeout, before tearing down the connection.
const SERVER_CLOSE_GRACE: Duration = Duration::from_secs(10);

/// The main `select!` loop of the websocket client actor.
///
/// > This function is defined standalone with generic parameters so that its
/// > behavior can be tested in isolation, not requiring I/O and allowing to
/// > mock effects easily.
///
/// The loop's responsibilities are:
///
/// - Drive the tasks handling the send and receive ends of the websockets to
///   completion, terminating when either of them completes.
///
/// - Initiating a close handshake if the connection is idle for longer than
///   [`ActorConfig::idle_timeout`]. The connection becomes idle if nothing is
///   received from the socket. The close carries an "idle timeout" reason so
///   that clients can tell why they were disconnected; if the handshake does
///   not complete within [`SERVER_CLOSE_GRACE`], the connection is torn down.
///
/// - Periodically sending `Ping` frames to prevent the connection from becoming
///   idle (the client is supposed to respond with `Pong`, which resets the
///   idle timer). See [`ActorConfig::ping_interval`].
///
/// - Watch for changes to the [`ClientConnection`]'s module reference.
///   If it changes, the [`ClientConnection`] "hotswaps" the module, if it
///   is exited, the loop schedules a `Close` frame to be sent, initiating a
///   connection shutdown.
///
/// A peculiarity of handling termination is the websocket [close handshake]:
/// whichever side wants to close the connection sends a `Close` frame and needs
/// to wait for the other end to respond with a `Close` for the connection to
/// end cleanly.
///
/// `tungstenite` handles the protocol details of the close handshake for us,
/// but for it to work properly, we must keep polling the socket until the
/// handshake is complete.
///
/// This is straightforward when the client initiates the close, as the receive
/// stream will just become exhausted, and we'll exit the loop.
///
/// In the case of a server-initiated close, it's a bit more tricky, as we're
/// not supposed to send any more data after a `Close` frame (and `tungstenite`
/// prevents it). Yet, we need to keep polling the receive end until either
/// the `Close` response (which could be queued behind a large number of
/// outstanding messages) arrives, or a timeout elapses (in case the client
/// never responds).
///
/// The implementations [`ws_recv_loop`] and [`ws_send_loop`] thus share the
/// [`ActorState`], which tracks whether the connection is in the closing phase
/// ([`ActorState::closed()`]). If closed, both the send and receive loops keep
/// running, but drop any incoming or outgoing messages respectively until
/// either the `Close` response arrives or [`ActorConfig::close_handshake_timeout`]
/// elapses.
///
///
/// Parameters:
///
/// * **state**:
///   The shared [`ActorState`], updated here when a `Pong` message is received.
///
/// * **hotswap**:
///   An abstraction for [`ClientConnection::watch_module_host`], which updates
///   the connection's internal reference to the module if it was updated,
///   allowing database updates without disconnecting clients.
///
///   It is polled here for its error return value: if the output of the future
///   is `Err(NoSuchModule)`, the database was shut down and existing clients
///   must be disconnected.
///
/// * **send_task**:
///   Task handling outgoing messages. Holds the receive end of `unordered_tx`.
///
///   If the task returns, the connection is considered bad, and the main loop
///   exits. If the task panicked, the panic is resumed on the current thread.
///
///   Note that the send task must not terminate after it has sent a `Close`
///   frame (via `unordered_tx`) -- the websocket protocol mandates that the
///   initiator of the close handshake wait for the other end to respond with
///   a `Close` frame. Thus, the loop must continue to poll `recv_task` and not
///   exit due to `send_task` being complete.
///
///   See [`ws_send_loop`].
///
/// * **recv_task**:
///   Task handling incoming messages.
///
///   If the task returns, the connection is considered closed, and the main
///   loop exits. If the task panicked, the panic is resumed on the current
///   thread.
///
///   See [`ws_recv_task`].
///
/// * **unordered_tx**:
///   Channel connected to `send_task` that allows the loop to send `Ping` and
///   `Close` frames.
///
///   Note that messages sent while the receiving `send_task` is already
///   terminated are silently ignored. This is safe because the loop will exit
///   anyway when the `send_task` is complete.
///
///
/// [close handshake]: https://datatracker.ietf.org/doc/html/rfc6455#section-7
async fn ws_main_loop<HotswapWatcher>(
    state: Arc<ActorState>,
    hotswap: impl Fn() -> HotswapWatcher,
    mut send_task: JoinHandle<()>,
    mut recv_task: JoinHandle<()>,
    unordered_tx: impl Fn(UnorderedWsMessage),
) where
    HotswapWatcher: Future<Output = Result<(), NoSuchModule>>,
{
    // Ensure we terminate both tasks if either exits.
    let abort_send = send_task.abort_handle();
    let abort_recv = recv_task.abort_handle();
    defer! {
        abort_send.abort();
        abort_recv.abort();
    };
    // Set up the ping interval.
    let mut ping_interval = tokio::time::interval(state.config.ping_interval);
    // Arm the first hotswap watcher.
    let watch_hotswap = hotswap();
    // Deadline for the close handshake to complete after we initiated a close
    // due to idle timeout. Armed if and when the idle timer fires.
    let close_grace = sleep_until(Instant::now());
    let mut timed_out = false;

    let idle_timer = state.idle_timer();

    pin_mut!(watch_hotswap);
    pin_mut!(idle_timer);
    pin_mut!(close_grace);

    loop {
        let closed = state.closed();

        tokio::select! {
            // Drive send and receive tasks to completion,
            // propagating panics.
            //
            // If either task completes,
            // the connection is considered closed and we break the loop.
            //
            // NOTE: We don't abort the tasks until this function returns,
            // so the `Err` can't contain an `is_cancelled()` value.
            //
            // Even if the tasks were cancelled (e.g. if the caller retains
            // [`tokio::task::AbortHandle`]s), the reasonable thing to do is to
            // exit the loop as if the tasks completed normally.
            res = &mut send_task => {
                if let Err(e) = res
                    && e.is_panic() {
                        panic::resume_unwind(e.into_panic())
                    }
                break;
            },
            res = &mut recv_task => {
                if let Err(e) = res
                    && e.is_panic() {
                        panic::resume_unwind(e.into_panic())
                    }
                break;
            },

            // If we haven't heard from the client for too long, initiate a
            // close handshake carrying the reason, so well-behaved clients can
            // report why they were disconnected. Give the handshake a grace
            // period to complete before tearing the connection down.
            _ = &mut idle_timer, if !timed_out => {
                log::warn!("Client {} timed out, closing", state.client_id);
                WORKER_METRICS
                    .ws_clients_idle_timed_out
                    .with_label_values(&state.database)
                    .inc();
                state.record_disconnect(ClientDisconnectCause::IdleTimeout);
                unordered_tx(UnorderedWsMessage::Close(CloseFrame {
                    code: CloseCode::Away,
                    reason: "idle timeout".into(),
                }));
                timed_out = true;
                close_grace.as_mut().reset(Instant::now() + SERVER_CLOSE_GRACE);
            },

            // The close handshake initiated on idle timeout did not complete
            // in time; tear the connection down.
            _ = &mut close_grace, if timed_out => {
                log::warn!(
                    "Client {} did not complete close handshake after idle timeout, aborting",
                    state.client_id
                );
                break;
            },

            // Update the client's module host if it was hotswapped,
            // or close the session if the module exited.
            //
            // Branch is disabled if we already sent a close frame.
            res = &mut watch_hotswap, if !closed => {
                if let Err(NoSuchModule) = res {
                    state.record_disconnect(ClientDisconnectCause::ModuleExited);
                    let close = CloseFrame {
                        code: CloseCode::Away,
                        reason: "module exited".into()
                    };
                    unordered_tx(close.into());
                }
                watch_hotswap.set(hotswap());
            },

            // Send ping.
            //
            // If we didn't receive a response to the last ping,
            // we don't bother sending a fresh one.
            //
            // Either the connection is idle (in which case the timer will kick
            // in), or there is a massive backlog to process until the pong
            // appears on the ordered stream. In either case, adding more pings
            // is of no value.
            //
            // Branch is disabled if we already sent a close frame.
            _ = ping_interval.tick(), if !closed => {
                let was_ponged = state.reset_ponged();
                if was_ponged {
                    unordered_tx(UnorderedWsMessage::Ping(Bytes::new()));
                }
            }
        }
    }
}

// Sleeps until the last_activity + idle_timeout is reached. The `last_activity` should be updated whenever
// the client proves it is not idle.
async fn ws_idle_timer(last_activity: Arc<Mutex<Instant>>, idle_timeout: Duration) {
    loop {
        let deadline = {
            let last_activity = last_activity.lock().unwrap();
            *last_activity + idle_timeout
        };
        let now = Instant::now();
        if deadline <= now {
            break;
        }
        sleep_until(deadline).await;
    }
}

/// Consumes `ws` by composing [`ws_recv_queue`], [`ws_recv_loop`],
/// [`ws_client_message_handler`] and `message_handler`.
///
/// The [`ws_recv_loop`] records activity on the shared [`ActorState`] whenever
/// it receives a message, extending the idle deadline.
///
/// `unordered_tx` is used to send message execution errors
/// or to initiate a close handshake.
///
/// Initiates a close handshake if the `message_handler` returns any variant
/// of [`MessageHandleError`] that is **not** [`MessageHandleError::Execution`].
///
/// Terminates if:
///
/// - the `ws` stream is exhausted
/// - or, `unordered_tx` is already closed
///
/// In the latter case, we assume that the connection is in an errored state,
/// such that we wouldn't be able to receive any more messages anyway.
async fn ws_recv_task<MessageHandler>(
    state: Arc<ActorState>,
    client_closed_metric: IntGauge,
    message_handler: impl Fn(DataMessage, Instant) -> MessageHandler,
    unordered_tx: mpsc::UnboundedSender<UnorderedWsMessage>,
    ws: impl Stream<Item = Result<WsMessage, WsError>> + Unpin + Send + 'static,
    ws_version: WsVersion,
) where
    MessageHandler: Future<Output = Result<(), MessageHandleError>>,
{
    let recv_queue_gauge = WORKER_METRICS
        .total_incoming_queue_length
        .with_label_values(&state.database);
    let recv_queue = ws_recv_queue(state.clone(), unordered_tx.clone(), recv_queue_gauge, ws);
    let recv_loop = pin!(ws_recv_loop(state.clone(), recv_queue));
    let recv_handler = ws_client_message_handler(state.clone(), client_closed_metric, recv_loop);
    pin_mut!(recv_handler);

    while let Some((data, timer)) = recv_handler.next().await {
        let result = message_handler(data, timer).await;
        if let Err(e) = result {
            if ws_version == WsVersion::V1
                && let MessageHandleError::Execution(err) = e
            {
                // TODO: Review log level after guest/client execution errors can be distinguished from internal failures.
                log::warn!("{err:#}");
                // If the send task has exited, also exit this recv task.
                if unordered_tx.send(err.into()).is_err() {
                    break;
                }
                continue;
            }
            log::debug!("Client caused error: {e}");
            state.record_disconnect(ClientDisconnectCause::ClientMessageError);
            let close = CloseFrame {
                code: CloseCode::Error,
                reason: format!("{e:#}").into(),
            };
            // If the send task has exited, also exit this recv task.
            // No need to send the close handshake in that case; the client is already gone.
            if unordered_tx.send(close.into()).is_err() {
                break;
            };
        }
    }
}

/// Stream that consumes a stream of [`WsMessage`]s and yields [`ClientMessage`]s.
///
/// Terminates if:
///
/// - the input stream is exhausted
/// - the input stream yields an error
///
/// If `state.closed`, continues to poll the input stream in order for the
/// websocket close handshake to complete. Any messages received while in this
/// state are dropped.
fn ws_recv_loop(
    state: Arc<ActorState>,
    mut ws: impl Stream<Item = Result<WsMessage, WsError>> + Unpin,
) -> impl Stream<Item = ClientMessage> {
    fn receive_error_cause(error: &WsError) -> ClientDisconnectCause {
        match error {
            WsError::ConnectionClosed => ClientDisconnectCause::WebsocketReceiveConnectionClosed,
            WsError::AlreadyClosed => ClientDisconnectCause::WebsocketReceiveAlreadyClosed,
            WsError::Io(_) => ClientDisconnectCause::WebsocketReceiveIo,
            WsError::Tls(_) => ClientDisconnectCause::WebsocketReceiveTls,
            WsError::Capacity(_) => ClientDisconnectCause::WebsocketReceiveCapacity,
            WsError::Protocol(_) => ClientDisconnectCause::WebsocketReceiveProtocol,
            WsError::WriteBufferFull(_) => ClientDisconnectCause::WebsocketReceiveWriteBufferFull,
            WsError::Utf8(_) => ClientDisconnectCause::WebsocketReceiveUtf8,
            WsError::AttackAttempt => ClientDisconnectCause::WebsocketReceiveAttackAttempt,
            WsError::Url(_) => ClientDisconnectCause::WebsocketReceiveUrl,
            WsError::Http(_) => ClientDisconnectCause::WebsocketReceiveHttp,
            WsError::HttpFormat(_) => ClientDisconnectCause::WebsocketReceiveHttpFormat,
        }
    }

    // Get the next message from `ws`, or `None` if the stream is exhausted.
    //
    // If `state.closed`, `ws` is drained until it either yields an `Err`, is
    // exhausted, or a timeout of 250ms has elapsed.
    async fn next_message(
        state: &ActorState,
        ws: &mut (impl Stream<Item = Result<WsMessage, WsError>> + Unpin),
    ) -> Option<Result<WsMessage, WsError>> {
        if state.closed() {
            log::trace!("drain websocket waiting for client close");
            let res: Result<Option<Result<WsMessage, WsError>>, Elapsed> =
                timeout(state.config.close_handshake_timeout, async {
                    while let Some(item) = ws.next().await {
                        match item {
                            Ok(message) => drop(message),
                            Err(e) => return Some(Err(e)),
                        }
                    }
                    None
                })
                .await;
            match res {
                Err(_elapsed) => {
                    log::warn!("timeout waiting for client close");
                    None
                }
                Ok(item) => item, // either error or `None`
            }
        } else {
            log::trace!("await next client message without timeout");
            ws.next().await
        }
    }

    stream! {
        loop {
            let Some(res) = next_message(&state, &mut ws).await else {
                log::trace!("recv stream exhausted");
                state.record_disconnect(ClientDisconnectCause::WebsocketStreamEnded);
                break;
            };
            match res {
                Ok(m) => {
                    state.record_activity();

                    if !state.closed() {
                        yield ClientMessage::from_message(m);
                        continue;
                    }
                    // If closed, keep polling until either:
                    //
                    // - the client sends a close frame (`ws` returns `None)
                    // - or `ws` yields an error
                    log::trace!("message received while already closed");
                }
                // None of the error cases can be meaningfully recovered from
                // (and some can't even occur on the `ws` stream), so record the
                // specific receive error cause and terminate the stream.
                Err(e) => {
                    state.record_disconnect(receive_error_cause(&e));
                    log::warn!("Websocket receive error: {e}");
                    break;
                }
            }
        }
    }
}

/// Consumes `ws` and queues its items in a channel.
///
/// The channel is initialized with [`ActorConfig::incoming_queue_length`].
/// If it is at capacity, a connection shutdown is initiated by sending
/// [`UnorderedWsMessage::Close`] via `unordered_tx`.
///
/// Returns the channel receiver.
///
/// NOTE: This function is provided for backwards-compatibility, in particular
/// SDK clients not handling backpressure gracefully, and for observability of
/// transaction backlogging. It will probably go away in the future, see [#1851].
///
/// [#1851]: https://github.com/clockworklabs/SpacetimeDBPrivate/issues/1851
fn ws_recv_queue(
    state: Arc<ActorState>,
    unordered_tx: mpsc::UnboundedSender<UnorderedWsMessage>,
    recv_queue_gauge: IntGauge,
    mut ws: impl Stream<Item = Result<WsMessage, WsError>> + Unpin + Send + 'static,
) -> impl Stream<Item = Result<WsMessage, WsError>> {
    const CLOSE: UnorderedWsMessage = UnorderedWsMessage::Close(CloseFrame {
        code: CloseCode::Again,
        reason: Utf8Bytes::from_static("too many requests"),
    });
    let on_message_after_close = move |client_id| {
        log::debug!("client {client_id} sent message after close or error");
    };

    let max_incoming_queue_length = state.config.incoming_queue_length.get();

    let (tx, rx) = mpsc::channel(max_incoming_queue_length);

    let mut tx = MeteredSender::with_gauge(tx, recv_queue_gauge.clone());
    let rx = MeteredReceiver::with_gauge(rx, recv_queue_gauge);
    let rx = MeteredReceiverStream { inner: rx };

    tokio::spawn(async move {
        while let Some(item) = ws.next().await {
            if let Err(e) = tx.try_send(item) {
                match e {
                    // If the queue is full, disconnect the client.
                    mpsc::error::TrySendError::Full(item) => {
                        let client_id = state.client_id;
                        log::warn!("Client {client_id} exceeded incoming_queue_length limit of {max_incoming_queue_length} requests");
                        state.record_disconnect(ClientDisconnectCause::IncomingQueueFull);
                        // If we can't send close (send task already terminated):
                        //
                        // - Let downstream handlers know that we're closing,
                        //   so that remaining items in the queue are dropped.
                        //
                        // - Then exit the loop, as we won't be processing any
                        //   more messages, and we don't expect a close response
                        //   to arrive from the client.
                        if unordered_tx.send(CLOSE).is_err() {
                            state.close();
                            break;
                        }
                        // If we successfully enqueued `CLOSE`, enqueue `item`
                        // as well, as soon as there is space in the channel.
                        //
                        // This is to allow the client to complete the close
                        // handshake, for which the downstream handler needs to
                        // drain the queue.
                        //
                        // If `tx.send` fails, the pipeline is broken, so exit.
                        // See commentary on the `TrySendError::Closed` match
                        // arm below.
                        if tx.send(item).await.is_err() {
                            on_message_after_close(state.client_id);
                            break;
                        }
                    }
                    // If the downstream consumer went away,
                    // it has consumed a `Close` frame or `Err` value
                    // from the queue and thus has determined that it's done.
                    //
                    // Well-behaved clients shouldn't send anything after
                    // closing, so issue a warning.
                    //
                    // We're done either way, so break.
                    mpsc::error::TrySendError::Closed(_item) => {
                        on_message_after_close(state.client_id);
                        break;
                    }
                }
            }
        }
    });

    rx
}

/// Turns a [`MeteredReceiver`] into a [`Stream`],
/// like [`tokio_stream::wrappers::ReceiverStream`] does for [`mpsc::Receiver`].
struct MeteredReceiverStream<T> {
    inner: MeteredReceiver<T>,
}

impl<T> Stream for MeteredReceiverStream<T> {
    type Item = T;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.inner.poll_recv(cx)
    }
}

/// Stream that consumes [`ClientMessage`]s and yields [`DataMessage`]s for
/// evaluation.
///
/// Calls `state.set_ponged()` if and when the input yields a pong message.
/// Calls `state.close()` if and when the input yields a close frame,
/// i.e. the client initiated a close handshake, which we track using the
/// `client_closed_metric`.
///
/// Terminates if and when the input stream terminates.
fn ws_client_message_handler(
    state: Arc<ActorState>,
    client_closed_metric: IntGauge,
    mut messages: impl Stream<Item = ClientMessage> + Unpin,
) -> impl Stream<Item = (DataMessage, Instant)> {
    stream! {
        while let Some(message) = messages.next().await {
            match message {
                ClientMessage::Message(message) => {
                    log::trace!("Received client message");
                    yield (message, Instant::now());
                },
                ClientMessage::Ping(_bytes) => {
                    log::trace!("Received ping from client {}", state.client_id);
                    // `tungstenite` will respond with `Pong` for us,
                    // no need to send it ourselves.
                },
                ClientMessage::Pong(_bytes) => {
                    log::trace!("Received pong from client {}", state.client_id);
                    state.set_ponged();
                    state.record_pong();
                },
                ClientMessage::Close(close_frame) => {
                    log::trace!("Received Close frame from client {}: {:?}", state.client_id, close_frame);
                    let was_closed = state.close();
                    // This is the client telling us they want to close.
                    if !was_closed {
                        client_closed_metric.inc();
                        state.record_disconnect(ClientDisconnectCause::ClientClose);
                    }
                }
            }
        }
        log::trace!("client message handler done");
    }
}

/// Outgoing messages that don't need to be ordered wrt subscription updates.
#[derive(Debug, From)]
enum UnorderedWsMessage {
    /// Server-initiated close.
    Close(CloseFrame),
    /// Server-initiated ping.
    Ping(Bytes),
    /// Error calling a reducer.
    ///
    /// The error indicates that the reducer was **not** called,
    /// and can thus be unordered wrt subscription updates.
    Error(MessageExecutionError),
}

/// Abstraction over [`ClientConnectionReceiver`], so tests can use a plain
/// [`mpsc::Receiver`].
trait Receiver<T> {
    fn recv_many(&mut self, buf: &mut Vec<T>, max: usize) -> impl Future<Output = usize> + Send;
    fn close(&mut self);
}

impl Receiver<OutboundMessage> for ClientConnectionReceiver {
    async fn recv_many(&mut self, buf: &mut Vec<OutboundMessage>, max: usize) -> usize {
        ClientConnectionReceiver::recv_many(self, buf, max).await
    }

    fn close(&mut self) {
        ClientConnectionReceiver::close(self);
    }
}

impl<T: Send> Receiver<T> for mpsc::Receiver<T> {
    async fn recv_many(&mut self, buf: &mut Vec<T>, max: usize) -> usize {
        mpsc::Receiver::recv_many(self, buf, max).await
    }

    fn close(&mut self) {
        mpsc::Receiver::close(self);
    }
}

/// Sink that sends outgoing messages to the `ws` sink.
///
/// Consumes `messages`, which yields subscription updates and reducer call
/// results. Note that [`SerializableMessage`]s require serialization and
/// potentially compression, which can be costly.
/// Also consumes `unordered`, which yields [`UnorderedWsMessage`]s.
///
/// Terminates if:
///
/// - `unordered` is closed
/// - an error occurs sending to the `ws` sink
///
/// If an [`UnorderedWsMessage::Close`] is encountered, a close frame is sent
/// to the `ws` sink, and `state.close()` is called. When this happens,
/// `messages` will no longer be polled (no data can be sent after a close
/// frame anyways), so `messages.close()` will be called.
///
/// Keeps polling `unordered` if `state.closed()`, but discards all data.
/// This is so `ws_client_actor_inner` keeps polling the receive end of the
/// socket until the close handshake completes -- it would otherwise exit early
/// when sending to `unordered` fails.
#[allow(clippy::too_many_arguments)]
async fn ws_send_loop(
    state: Arc<ActorState>,
    config: ClientConfig,
    ws: impl Sink<WsMessage, Error: Display> + Unpin,
    messages: impl Receiver<OutboundMessage>,
    unordered: mpsc::UnboundedReceiver<UnorderedWsMessage>,
    bsatn_rlb_pool: BsatnRowListBuilderPool,
) {
    let metrics = SendMetrics::new(state.database);
    ws_send_loop_inner(state, ws, messages, unordered, move |encode_rx, frames_tx| {
        ws_encode_task(metrics, config, encode_rx, frames_tx, bsatn_rlb_pool)
    })
    .await
}

async fn ws_send_loop_inner<T, U, Encoder>(
    state: Arc<ActorState>,
    mut ws: impl Sink<WsMessage, Error: Display> + Unpin,
    mut messages: impl Receiver<T>,
    mut unordered: mpsc::UnboundedReceiver<UnorderedWsMessage>,
    encoder: impl FnOnce(mpsc::UnboundedReceiver<U>, mpsc::UnboundedSender<Frame>) -> Encoder,
) where
    T: Into<U>,
    U: From<MessageExecutionError>,
    Encoder: Future<Output = ()> + Send + 'static,
{
    // The number of frames we'll `feed` to the `ws` sink in one iteration
    // of the `select!` loop.
    //
    // This batching is done to allow control messages appearing on `unordered`
    // to be interleaved with the sending of large messages split across some
    // number of frames.
    //
    // This allows clients with slow connections to respond to `Ping`s, and
    // avoid timing out, while receiving large messages.
    //
    // The default frame size is 4KiB, hence we write in batches of 32KiB.
    const FRAME_BATCH_SIZE: usize = 8;
    let mut frames_batch = Vec::with_capacity(FRAME_BATCH_SIZE);
    const MESSAGE_BATCH_SIZE: usize = ClientConnectionReceiver::DEFAULT_RECV_MANY_LIMIT;
    let mut message_batch = Vec::new();
    let (frames_tx, mut frames_rx) = mpsc::unbounded_channel();

    let (encode_tx, encode_rx) = mpsc::unbounded_channel();
    // Spawn the encode task.
    //
    // NOTE: It is not technically required to introduce parallelism for
    // encoding. We spawn mainly to avoid having to manually poll the `Encoder`
    // future in the `select!` loop below, which proved to be quite error
    // prone in the past (looking at you, `also_poll`).
    tokio::spawn(encoder(encode_rx, frames_tx));

    'outer: loop {
        let closed = state.closed();

        tokio::select! {
            // `biased` because we want to:
            //
            // - give control messages precedence
            // - and flush outstanding messages
            //   before taking on more encoding work
            biased;

            // Check for control messages or execution errors.
            maybe_msg = unordered.recv() => {
                let Some(msg) = maybe_msg else {
                    break;
                };
                // We shall not send more data after a close frame,
                // but keep polling `unordered` so that `ws_client_actor` keeps
                // waiting for an acknowledgement from the client,
                // even if it spuriously initiates another close itself.
                if closed {
                    continue;
                }
                match msg {
                    UnorderedWsMessage::Close(close_frame) => {
                        log::trace!("intiating close");
                        // Send outstanding frames until one that has the FIN
                        // bit set. Ensures the client won't receive partial
                        // messages before we shut down.
                        log::trace!("draining outgoing frames");
                        while let Ok(frame) = frames_rx.try_recv() {
                            let eof = frame.header().is_final;
                            if let Err(e) = ws.feed(WsMessage::Frame(frame)).await {
                                state.record_disconnect(ClientDisconnectCause::WebsocketSendError);
                                log::warn!("error sending frame: {e:#}");
                                break 'outer;
                            }

                            if eof {
                                break;
                            }
                        }
                        // Then send the close frame.
                        log::trace!("sending close frame");
                        if let Err(e) = ws.send(WsMessage::Close(Some(close_frame))).await {
                            state.record_disconnect(ClientDisconnectCause::WebsocketSendError);
                            log::warn!("error sending close frame: {e:#}");
                            break;
                        }

                        // Lastly, update the state.
                        //
                        // NOTE: It's ok to not update the state if we fail to
                        // send the close frame, because we assume that the main
                        // loop with exit when this future terminates.
                        // We shouldn't set the state to closed before sending
                        // the close frame, however, as we would start dropping
                        // messages immediately (defeating the purpose of the
                        // close handshake).
                        state.close();
                        // We won't be polling `messages` anymore,
                        // so let senders know.
                        messages.close();
                    },
                    UnorderedWsMessage::Ping(bytes) => {
                        log::trace!("sending ping");
                        if let Err(e) = ws.feed(WsMessage::Ping(bytes)).await {
                            state.record_disconnect(ClientDisconnectCause::WebsocketSendError);
                            log::warn!("error sending ping: {e:#}");
                            break;
                        }
                        state.record_ping_sent();
                    },
                    UnorderedWsMessage::Error(err) => {
                        log::trace!("encoding execution error");
                        encode_tx
                            .send(err.into())
                            // `ws_encode_task` shouldn't terminate until
                            // `encode_tx` is dropped, except by panicking.
                            .expect("encode task panicked");
                    },
                }
            },

            // Send a batch of frames.
            //
            // Branch is disabled if we already sent a close frame.
            //
            // TODO: If the client sent us a close frame and we're in the middle
            // of a large message, we may not send them the whole message.
            // If that turns out to be a problem, we'll need to keep track of
            // which side initiated the close handshake.
            // Unsure if `tungstenite` will support us here, i.e. allows to keep
            // sending when the other side initiated the close.
            n = frames_rx.recv_many(&mut frames_batch, FRAME_BATCH_SIZE), if !closed => {
                log::trace!("sending batch of {n} frames");
                for frame in frames_batch.drain(..n) {
                    if let Err(e) = ws.feed(WsMessage::Frame(frame)).await {
                        state.record_disconnect(ClientDisconnectCause::WebsocketSendError);
                        log::warn!("error sending frame: {e:#}");
                        break 'outer;
                    }
                }
            },

            // Take on more work.
            //
            // Branch is disabled if we already sent a close frame.
            n = messages.recv_many(&mut message_batch, MESSAGE_BATCH_SIZE), if !closed => {
                log::trace!("encoding batch of {n} messages");
                for message in message_batch.drain(..n) {
                    encode_tx
                        .send(message.into())
                        // `ws_encode_task` shouldn't terminate until
                        // `encode_tx` is dropped, except by panicking.
                        .expect("encode task panicked");
                }
            },

        }

        if let Err(e) = ws.flush().await {
            state.record_disconnect(ClientDisconnectCause::WebsocketSendError);
            log::warn!("error flushing websocket: {e}");
            break;
        }
    }
}

#[derive(From)]
enum OutboundWsMessage {
    Error(MessageExecutionError),
    Message(OutboundMessage),
}

/// Controls how many binary protocol messages may be packed into a single
/// websocket payload.
///
/// Protocol v2 requires one [`ws_v2::ServerMessage`] per websocket message.
/// Protocol v3 keeps the v2 message schema but permits multiple consecutive
/// v2 messages in a single websocket message.
#[derive(Clone, Copy, PartialEq, Eq)]
enum BinaryPayloadMode {
    /// Flush after each binary server message.
    Single,
    /// Flush once after all available binary server messages are collected.
    Coalesced,
}

/// A binary websocket message plus the logical row count it contributes to
/// payload-level send metrics.
struct V2OutboundMessage {
    message: ws_v2::ServerMessage,
    num_rows: Option<usize>,
}

/// Convert an outbound message into the binary websocket schema.
///
/// v2 connections should only receive v2 server messages.
/// v1 messages are dropped.
///
/// TODO: For better type safety, [`ClientConnectionReceiver`] should be made
/// generic over the protocol version.
fn v2_outbound_message(message: OutboundWsMessage) -> Option<V2OutboundMessage> {
    let message = match message {
        OutboundWsMessage::Error(message) => {
            log::error!("dropping v1 error message on v2 connection: {:?}", message);
            return None;
        }
        OutboundWsMessage::Message(message) => message,
    };

    let num_rows = message.num_rows();
    match message {
        OutboundMessage::V2(message) => Some(V2OutboundMessage { message, num_rows }),
        OutboundMessage::V1(message) => {
            log::error!("dropping v1 message on v2 connection: {:?}", message);
            None
        }
    }
}

/// Return the uncompressed payload size of `message`.
///
/// v2 sends exactly one BSATN-encoded v2 server message per websocket payload.
/// v3 sends one or more of the same encoded messages in a coalesced payload.
fn message_size(message: &ws_v2::ServerMessage) -> usize {
    bsatn::to_len(message).expect("should be able to measure bsatn-encoded v2 server message")
}

/// Return whether appending the next message would cross the v3 coalescing cap.
///
/// An empty payload is always allowed to accept one message, even when that
/// message alone is larger than the cap.
fn v3_payload_would_exceed_limit(total_bytes: usize, message_bytes: usize) -> bool {
    total_bytes != 0 && total_bytes.saturating_add(message_bytes) > V3_MAX_UNCOMPRESSED_PAYLOAD_SIZE
}

/// Return whether a binary websocket payload is large enough to encode on Rayon.
fn is_large_payload(num_bytes: usize) -> bool {
    num_bytes >= V3_MAX_UNCOMPRESSED_PAYLOAD_SIZE
}

/// Encoding receive batch size.
///
/// This is deliberately tied to the client connection receive limit so the
/// websocket encoder can consume the batches produced by
/// [`ClientConnectionReceiver::recv_many`] without immediately re-batching
/// them to a different size.
const ENCODE_BATCH_SIZE: usize = ClientConnectionReceiver::DEFAULT_RECV_MANY_LIMIT;

/// Target maximum uncompressed v3 payload body size.
///
/// The v3 binary body is a sequence of BSATN-encoded v2 server messages. The
/// one-byte compression tag is not counted here. This is a target, not a hard
/// rejection limit. One logical server message may exceed it, in which case the
/// message is sent by itself.
const V3_MAX_UNCOMPRESSED_PAYLOAD_SIZE: usize = 512 * 1024;

/// Tracks serialize buffers that may be reusable once their frames have been
/// copied to the wire.
struct SerializeBufferPool {
    config: ClientConfig,
    available: ArrayQueue<SerializeBuffer>,
    in_use: Vec<InUseSerializeBuffer>,
}

impl SerializeBufferPool {
    const CAPACITY: usize = 16;

    fn new(config: ClientConfig) -> Self {
        Self {
            config,
            available: ArrayQueue::new(Self::CAPACITY),
            in_use: Vec::with_capacity(Self::CAPACITY),
        }
    }

    fn get(&mut self) -> SerializeBuffer {
        self.reclaim();
        self.available
            .pop()
            .unwrap_or_else(|| SerializeBuffer::new(self.config))
    }

    fn hold(&mut self, in_use: InUseSerializeBuffer) {
        if self.in_use.len() < Self::CAPACITY {
            self.in_use.push(in_use);
        }
    }

    fn reclaim(&mut self) {
        let mut i = 0;
        while i < self.in_use.len() {
            if self.in_use[i].is_unique() {
                let in_use = self.in_use.swap_remove(i);
                let buf = in_use.try_reclaim().expect("buffer should be unique");
                let _ = self.available.push(buf);
            } else {
                i += 1;
            }
        }
    }
}

/// Task that reads [`OutboundWsMessage`]s from `messages`, encodes them, and
/// sends the resulting [`Frame`]s to `outgoing_frames`.
///
/// Meant to be [`tokio::spawn`]ed.
///
/// The function also takes care of reusing serialization buffers and reporting
/// metrics via [`SendMetrics`].
async fn ws_encode_task(
    metrics: SendMetrics,
    config: ClientConfig,
    mut messages: mpsc::UnboundedReceiver<OutboundWsMessage>,
    outgoing_frames: mpsc::UnboundedSender<Frame>,
    bsatn_rlb_pool: BsatnRowListBuilderPool,
) {
    let mut encoder = WsEncoder {
        config,
        buffers: SerializeBufferPool::new(config),
        metrics: &metrics,
        outgoing_frames: &outgoing_frames,
        bsatn_rlb_pool: &bsatn_rlb_pool,
        binary_server_messages: Vec::new(),
    };
    let mut message_batch = Vec::new();
    while messages.recv_many(&mut message_batch, ENCODE_BATCH_SIZE).await != 0 {
        log::trace!("encoding batch of {} websocket messages", message_batch.len());
        // `encode_batch` drains `message_batch` on success. If forwarding to
        // the websocket send loop fails, the receiver is gone, so the encode
        // task can terminate.
        if encoder.encode_batch(&mut message_batch).await.is_err() {
            break;
        }
    }
}

/// Stateful websocket encoder for one client connection.
///
/// The encoder owns reusable scratch storage:
///
/// - [`SerializeBufferPool`] reuses byte buffers once encoded frames have been
///   copied to the socket task.
/// - `binary_server_messages` reuses the vector allocation used to assemble
///   v2/v3 binary websocket payloads.
struct WsEncoder<'a> {
    config: ClientConfig,
    buffers: SerializeBufferPool,
    metrics: &'a SendMetrics,
    outgoing_frames: &'a mpsc::UnboundedSender<Frame>,
    bsatn_rlb_pool: &'a BsatnRowListBuilderPool,
    binary_server_messages: Vec<ws_v2::ServerMessage>,
}

impl WsEncoder<'_> {
    /// Encode a drained batch according to the websocket version negotiated by
    /// the client.
    async fn encode_batch(
        &mut self,
        message_batch: &mut Vec<OutboundWsMessage>,
    ) -> Result<(), mpsc::error::SendError<Frame>> {
        match self.config.version {
            WsVersion::V1 => self.encode_v1_batch(message_batch).await,
            WsVersion::V2 => self.encode_v2_batch(message_batch).await,
            WsVersion::V3 => self.encode_v3_batch(message_batch).await,
        }
    }

    /// Encode a batch for the original v1 websocket protocols.
    ///
    /// v1 text/binary messages are encoded one logical message at a time. This
    /// path also handles reducer errors, which still use the v1 message schema.
    async fn encode_v1_batch(
        &mut self,
        message_batch: &mut Vec<OutboundWsMessage>,
    ) -> Result<(), mpsc::error::SendError<Frame>> {
        for message in message_batch.drain(..) {
            match message {
                OutboundWsMessage::Error(message) => {
                    self.encode_and_forward_v1_message(None, message).await?;
                }
                OutboundWsMessage::Message(message) => {
                    let num_rows = message.num_rows();
                    match message {
                        OutboundMessage::V2(_) => {
                            log::error!("dropping v2 message on v1 connection");
                            continue;
                        }
                        OutboundMessage::V1(message) => {
                            self.encode_and_forward_v1_message(num_rows, message).await?;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Encode a batch for protocol v2.
    ///
    /// v2 uses the binary server-message schema, but each logical server
    /// message must still be sent as its own websocket message.
    async fn encode_v2_batch(
        &mut self,
        message_batch: &mut Vec<OutboundWsMessage>,
    ) -> Result<(), mpsc::error::SendError<Frame>> {
        self.encode_binary_batch(message_batch, BinaryPayloadMode::Single).await
    }

    /// Encode a batch for protocol v3.
    ///
    /// v3 uses the same binary server-message schema as v2, but coalesces all
    /// messages currently available from the encoder input into one websocket
    /// payload.
    async fn encode_v3_batch(
        &mut self,
        message_batch: &mut Vec<OutboundWsMessage>,
    ) -> Result<(), mpsc::error::SendError<Frame>> {
        self.encode_binary_batch(message_batch, BinaryPayloadMode::Coalesced)
            .await
    }

    /// Encode binary websocket payloads from a batch of outbound messages.
    ///
    /// `mode` is the only protocol-specific choice here:
    ///
    /// - [`BinaryPayloadMode::Single`] preserves the v2 wire format by
    ///   flushing after each message.
    /// - [`BinaryPayloadMode::Coalesced`] uses the v3 wire format by flushing
    ///   after the whole batch has been accumulated.
    async fn encode_binary_batch(
        &mut self,
        message_batch: &mut Vec<OutboundWsMessage>,
        mode: BinaryPayloadMode,
    ) -> Result<(), mpsc::error::SendError<Frame>> {
        self.binary_server_messages.clear();
        self.binary_server_messages.reserve(match mode {
            BinaryPayloadMode::Single => 1,
            BinaryPayloadMode::Coalesced => message_batch.len(),
        });
        let mut total_rows = None;
        let mut total_bytes = 0;

        for message in message_batch.drain(..) {
            // Drop messages that are not valid for a binary websocket
            // connection. The conversion logs the protocol mismatch.
            let Some(v2_message) = v2_outbound_message(message) else {
                continue;
            };

            let message = v2_message.message;
            let message_rows = v2_message.num_rows;

            let message_bytes = message_size(&message);
            match mode {
                BinaryPayloadMode::Coalesced => {
                    if v3_payload_would_exceed_limit(total_bytes, message_bytes) {
                        // v3 payload boundary: adding this message would cross the
                        // target byte limit, so flush the payload accumulated so far.
                        self.flush_binary_payload(&mut total_rows, &mut total_bytes).await?;
                    }
                    self.append_binary_message(message, message_rows, message_bytes, &mut total_rows, &mut total_bytes);
                }
                BinaryPayloadMode::Single => {
                    // v2 payload boundary: exactly one binary server message per websocket message.
                    self.append_binary_message(message, message_rows, message_bytes, &mut total_rows, &mut total_bytes);
                    self.flush_binary_payload(&mut total_rows, &mut total_bytes).await?;
                }
            }
        }

        // Final v3 payload boundary: flush the remaining coalesced messages.
        // This is a no-op for v2 because `Single` mode flushes inside the loop.
        self.flush_binary_payload(&mut total_rows, &mut total_bytes).await
    }

    /// Append one v2 server message to the binary websocket payload currently being accumulated.
    fn append_binary_message(
        &mut self,
        message: ws_v2::ServerMessage,
        message_rows: Option<usize>,
        message_bytes: usize,
        total_rows: &mut Option<usize>,
        total_bytes: &mut usize,
    ) {
        if let Some(message_rows) = message_rows {
            // Payload metrics are emitted at websocket-payload granularity.
            // In v3, one payload can contain several logical messages, so row
            // counts are accumulated across the coalesced payload.
            *total_rows.get_or_insert(0) += message_rows;
        }
        self.binary_server_messages.push(message);
        *total_bytes += message_bytes;
    }

    /// Encode and forward the accumulated binary payload, then reset its counters.
    async fn flush_binary_payload(
        &mut self,
        total_rows: &mut Option<usize>,
        total_bytes: &mut usize,
    ) -> Result<(), mpsc::error::SendError<Frame>> {
        if self.binary_server_messages.is_empty() {
            return Ok(());
        }
        let is_large = is_large_payload(*total_bytes);
        self.encode_and_forward_binary_messages(total_rows.take(), is_large)
            .await?;
        *total_bytes = 0;
        Ok(())
    }

    /// Encode and forward one v1 websocket message.
    ///
    /// v1 can produce either text or binary payloads depending on the client's
    /// requested protocol, so it uses [`ws_encode_message`] rather than the
    /// binary-only v2/v3 path.
    async fn encode_and_forward_v1_message(
        &mut self,
        num_rows: Option<usize>,
        message: impl ToProtocol<Encoded = SwitchedServerMessage> + Send + 'static,
    ) -> Result<(), mpsc::error::SendError<Frame>> {
        let config = self.config;
        let bsatn_rlb_pool = self.bsatn_rlb_pool;
        self.encode_and_forward_message(|buf| ws_encode_message(config, buf, message, true, bsatn_rlb_pool, num_rows))
            .await
    }

    /// Encode and forward the currently accumulated binary server messages.
    ///
    /// This method is shared by v2 and v3. v2 calls it with exactly one
    /// `binary_server_messages` entry; v3 calls it with the whole coalesced
    /// batch. The actual bytes are produced by [`serialize_v3`], whose core
    /// implementation also backs `serialize_v2`.
    async fn encode_and_forward_binary_messages(
        &mut self,
        num_rows: Option<usize>,
        is_large: bool,
    ) -> Result<(), mpsc::error::SendError<Frame>> {
        let buf = self.buffers.get();
        // `spawn_rayon` requires a `'static` closure, so the message Vec cannot
        // be borrowed from `self`. Move it into the closure and return the
        // drained Vec afterward so its allocation is reused by the next batch.
        let messages = std::mem::take(&mut self.binary_server_messages);
        let compression = self.config.compression;
        let bsatn_rlb_pool = self.bsatn_rlb_pool.clone();
        let (messages, timing, in_use, data) = maybe_spawn_encode(is_large, move || {
            let mut messages = messages;
            let (timing, in_use, data) =
                time_encode(|| serialize_v3(&bsatn_rlb_pool, buf, messages.drain(..), compression));
            (messages, timing, in_use, data)
        })
        .await;
        self.binary_server_messages = messages;
        let encoded = ws_encode_binary_frames(timing, in_use, data, num_rows);
        let in_use = ws_forward_frames(self.metrics, self.outgoing_frames, encoded);
        let in_use = in_use?;
        self.buffers.hold(in_use);
        Ok(())
    }

    /// Encode one websocket payload using a reusable serialization buffer,
    /// forward its frames, then retain the buffer for later reuse.
    async fn encode_and_forward_message<Encode, Fut, Frames>(
        &mut self,
        encode: Encode,
    ) -> Result<(), mpsc::error::SendError<Frame>>
    where
        Encode: FnOnce(SerializeBuffer) -> Fut,
        Fut: Future<Output = (EncodedPayloadMetrics, InUseSerializeBuffer, Frames)>,
        Frames: IntoIterator<Item = Frame>,
    {
        let buf = self.buffers.get();
        let in_use = ws_forward_frames(self.metrics, self.outgoing_frames, encode(buf).await)?;
        self.buffers.hold(in_use);
        Ok(())
    }
}

/// Reports encode metrics for an already-encoded message and forwards its
/// frames to the websocket send task.
fn ws_forward_frames(
    metrics: &SendMetrics,
    outgoing_frames: &mpsc::UnboundedSender<Frame>,
    encoded: (
        EncodedPayloadMetrics,
        InUseSerializeBuffer,
        impl IntoIterator<Item = Frame>,
    ),
) -> Result<InUseSerializeBuffer, mpsc::error::SendError<Frame>> {
    let (stats, in_use, frames) = encoded;
    metrics.report(stats);
    frames.into_iter().try_for_each(|frame| outgoing_frames.send(frame))?;
    Ok(in_use)
}

/// Metrics for one encoded websocket payload.
struct EncodedPayloadMetrics {
    /// Time it took to serialize and (potentially) compress a message.
    /// Does not include scheduling overhead.
    timing: Duration,
    /// Length in bytes of the serialized and (potentially) compressed message.
    encoded_len: usize,
    /// Number of logical rows included in the payload, if known.
    num_rows: Option<usize>,
}

/// Encodes `message` into zero or more WebSocket [`Frame`]s.
///
/// The `message` is first [`serialize`]d. Depending on the serialized size,
/// client `config` and format (see [`SwitchedServerMessage`]), compression may
/// be applied to the serialized bytes.
///
/// If `is_large_message` is true, serialization and compression is performed
/// on a `rayon` thread. The value should be chosen s.t. the overhead of
/// scheduling is expected to be lower than the overhead of compression itself.
///
/// The resulting bytes are then split into [`Frame`]s of at most 4096 bytes
/// of payload each, according to the rules laid out in [RFC6455], Section
/// 5.4 Fragmentation.
///
/// Returns [`EncodedPayloadMetrics`], the [`InUseSerializeBuffer`] that was passed in
/// as `buf` for later reuse, and the [`Frame`]s.
///
/// NOTE: When sending, the frames of a single message MUST NOT be interleaved
/// with the frames of another message, except for control frames (`Close`,
/// `Ping`, `Pong`).
///
/// [RFC6455]: https://datatracker.ietf.org/doc/html/rfc6455#section-5.4
async fn ws_encode_message(
    config: ClientConfig,
    buf: SerializeBuffer,
    message: impl ToProtocol<Encoded = SwitchedServerMessage> + Send + 'static,
    is_large_message: bool,
    bsatn_rlb_pool: &BsatnRowListBuilderPool,
    num_rows: Option<usize>,
) -> (EncodedPayloadMetrics, InUseSerializeBuffer, impl Iterator<Item = Frame>) {
    let bsatn_rlb_pool = bsatn_rlb_pool.clone();
    // Serialization/compression can dominate large subscription or query
    // responses, so large payloads are offloaded to Rayon.
    let (timing, in_use, msg_data) = maybe_spawn_encode(is_large_message, move || {
        time_encode(|| serialize(&bsatn_rlb_pool, buf, message, config))
    })
    .await;

    let encoded_len = msg_data.len();
    let (data, ty) = match msg_data {
        DataMessage::Text(text) => (bytestring_to_utf8bytes(text).into(), Data::Text),
        DataMessage::Binary(bin) => (bin, Data::Binary),
    };
    ws_encode_frames(timing, in_use, encoded_len, data, ty, num_rows)
}

/// Run `encode` on Rayon when the payload is expected to be large.
///
/// Small payloads stay on the async task to avoid Rayon scheduling overhead.
async fn maybe_spawn_encode<T: Send + 'static>(is_large: bool, encode: impl FnOnce() -> T + Send + 'static) -> T {
    if is_large {
        spawn_rayon(encode).await
    } else {
        encode()
    }
}

/// Measure serialization/compression time for one websocket payload.
fn time_encode<T>(encode: impl FnOnce() -> (InUseSerializeBuffer, T)) -> (Duration, InUseSerializeBuffer, T) {
    let start = Instant::now();
    let (in_use, data) = encode();
    (start.elapsed(), in_use, data)
}

/// Build binary websocket frames and payload metrics for encoded bytes.
fn ws_encode_binary_frames(
    timing: Duration,
    in_use: InUseSerializeBuffer,
    data: Bytes,
    num_rows: Option<usize>,
) -> (
    EncodedPayloadMetrics,
    InUseSerializeBuffer,
    impl Iterator<Item = Frame> + use<>,
) {
    ws_encode_frames(timing, in_use, data.len(), data, Data::Binary, num_rows)
}

/// Build websocket frames and payload metrics for already-serialized bytes.
fn ws_encode_frames(
    timing: Duration,
    in_use: InUseSerializeBuffer,
    encoded_len: usize,
    data: Bytes,
    ty: Data,
    num_rows: Option<usize>,
) -> (
    EncodedPayloadMetrics,
    InUseSerializeBuffer,
    impl Iterator<Item = Frame> + use<>,
) {
    let metrics = EncodedPayloadMetrics {
        timing,
        encoded_len,
        num_rows,
    };
    let frames = fragment(data, ty, 4096);
    (metrics, in_use, frames)
}

/// Split payload `data` of type `ty` into `fragment_size`d [`Frame`]s,
/// according to the rules laid out in [RFC6455], Section 5.4.
///
/// [RFC6455]: https://datatracker.ietf.org/doc/html/rfc6455#section-5.4
fn fragment(data: Bytes, ty: Data, fragment_size: usize) -> impl Iterator<Item = Frame> {
    let len = data.len();

    (0..len).step_by(fragment_size).enumerate().map(move |(i, start)| {
        let end = (start + fragment_size).min(len);
        let chunk = data.slice(start..end);

        let opcode = OpCode::Data(if i == 0 { ty } else { Data::Continue });
        let is_final = end == len;

        Frame::message(chunk, opcode, is_final)
    })
}

#[derive(Debug)]
enum ClientMessage {
    Message(DataMessage),
    Ping(Bytes),
    Pong(Bytes),
    Close(Option<CloseFrame>),
}

impl ClientMessage {
    fn from_message(msg: WsMessage) -> Self {
        match msg {
            WsMessage::Text(s) => Self::Message(DataMessage::Text(utf8bytes_to_bytestring(s))),
            WsMessage::Binary(b) => Self::Message(DataMessage::Binary(b)),
            WsMessage::Ping(b) => Self::Ping(b),
            WsMessage::Pong(b) => Self::Pong(b),
            WsMessage::Close(frame) => Self::Close(frame),
            // WebSocket::read_message() never returns a raw Message::Frame
            WsMessage::Frame(_) => unreachable!(),
        }
    }
}

/// Cached metric handles for the websocket send path.
struct SendMetrics {
    encode_timing: Histogram,
    payload_size: Histogram,
    payload_num_rows: Histogram,
}

impl SendMetrics {
    /// Resolve metric handles for one database once per websocket send loop.
    fn new(database: Identity) -> Self {
        Self {
            encode_timing: WORKER_METRICS.websocket_serialize_secs.with_label_values(&database),
            payload_size: WORKER_METRICS.websocket_sent_msg_size.with_label_values(&database),
            payload_num_rows: WORKER_METRICS.websocket_sent_num_rows.with_label_values(&database),
        }
    }

    /// Report one encoded websocket payload.
    fn report(&self, encode: EncodedPayloadMetrics) {
        self.encode_timing.observe(encode.timing.as_secs_f64());
        self.payload_size.observe(encode.encoded_len as f64);

        if let Some(num_rows) = encode.num_rows {
            // Some websocket payloads, such as control or error messages, do
            // not correspond to a known logical row count.
            self.payload_num_rows.observe(num_rows as f64);
        }
    }
}

fn utf8bytes_to_bytestring(s: Utf8Bytes) -> ByteString {
    // SAFETY: `Utf8Bytes` and `ByteString` have the same invariant of UTF-8 validity
    unsafe { ByteString::from_bytes_unchecked(Bytes::from(s)) }
}
fn bytestring_to_utf8bytes(s: ByteString) -> Utf8Bytes {
    // SAFETY: `Utf8Bytes` and `ByteString` have the same invariant of UTF-8 validity
    unsafe { Utf8Bytes::from_bytes_unchecked(s.into_bytes()) }
}

#[cfg(test)]
mod tests {
    use std::{
        future::{poll_fn, Future},
        pin::Pin,
        sync::{atomic::AtomicUsize, Mutex},
        task::{Context, Poll},
    };

    use anyhow::anyhow;
    use bytes::BytesMut;
    use futures::{
        future::{self, Either, FutureExt as _},
        sink, stream,
    };
    use pretty_assertions::assert_matches;
    use proptest::prelude::*;
    use spacetimedb::client::{messages::SerializableMessage, ClientName, OutboundMessage};
    use tokio::time::sleep;

    use super::*;

    // [NOTE: start_paused]:
    //
    // Some of the tests below test timeouts or rely on time in some other way.
    // Since that is prone to flakiness (depending on machine load), we use
    // [tokio::time::pause] to run those tests with paused time.
    //
    // Tokio will auto-advance time when [sleep] is used, and the executor has
    // no other work to do, so this should work as expected: the elapsed time
    // is the sum of the sleep time in the awaited future.
    //
    // Crucially, all timer-backed primitives must use [tokio::time::Instant]
    // rather than [std::time::Instant]. In case a test becomes flaky again in
    // the future, check for use of std `Instant` first.

    fn dummy_client_id() -> ClientActorId {
        ClientActorId {
            identity: Identity::ZERO,
            connection_id: ConnectionId::ZERO,
            name: ClientName(0),
        }
    }

    fn dummy_actor_state() -> ActorState {
        dummy_actor_state_with_config(<_>::default())
    }

    fn dummy_actor_state_with_config(config: WebSocketOptions) -> ActorState {
        ActorState::new(Identity::ZERO, dummy_client_id(), config, None)
    }

    fn test_database(byte: u8) -> Identity {
        let mut bytes = [0; 32];
        bytes[31] = byte;
        Identity::from_be_byte_array(bytes)
    }

    fn actor_state_with_disconnect_recorder(byte: u8, config: WebSocketOptions) -> ActorState {
        let database = test_database(byte);
        ActorState::new(
            database,
            dummy_client_id(),
            config,
            Some(ClientDisconnectRecorder::new(database)),
        )
    }

    fn disconnect_count(database: Identity, cause: ClientDisconnectCause) -> u64 {
        WORKER_METRICS
            .ws_client_disconnections
            .with_label_values(&database, cause.as_str())
            .get()
    }

    fn rejection_count(database: Identity, cause: ClientRejectCause) -> u64 {
        WORKER_METRICS
            .ws_client_rejections
            .with_label_values(&database, cause.as_str())
            .get()
    }

    fn assert_disconnect_count_incremented(database: Identity, cause: ClientDisconnectCause, before: u64) {
        assert_eq!(disconnect_count(database, cause), before + 1);
    }

    fn assert_rejection_count_incremented(database: Identity, cause: ClientRejectCause, before: u64) {
        assert_eq!(rejection_count(database, cause), before + 1);
    }

    #[test]
    fn record_client_rejection_increments_rejection_metric() {
        let database = test_database(100);

        for cause in ClientRejectCause::ALL {
            let before = rejection_count(database, cause);
            record_client_rejection(database, cause);
            assert_rejection_count_incremented(database, cause, before);
        }
    }

    #[tokio::test(start_paused = true)] // see [NOTE: start_paused]
    async fn idle_timer_extends_sleep() {
        let timeout = Duration::from_millis(10);

        let start = Instant::now();
        let last_activity = Arc::new(Mutex::new(start));
        tokio::join!(ws_idle_timer(last_activity.clone(), timeout), async {
            for _ in 0..5 {
                sleep(Duration::from_millis(1)).await;
                *last_activity.lock().unwrap() = Instant::now();
            }
        });
        let elapsed = start.elapsed();
        let expected = timeout + Duration::from_millis(5);
        assert!(
            elapsed >= expected,
            "{}ms elapsed, expected >= {}ms",
            elapsed.as_millis(),
            expected.as_millis(),
        );
    }

    #[tokio::test]
    async fn recv_loop_terminates_when_input_exhausted() {
        let state = Arc::new(actor_state_with_disconnect_recorder(1, <_>::default()));
        let before = disconnect_count(state.database, ClientDisconnectCause::WebsocketStreamEnded);

        let input = stream::iter(vec![Ok(WsMessage::Ping(Bytes::new()))]);
        pin_mut!(input);

        let recv_loop = ws_recv_loop(state.clone(), input);
        pin_mut!(recv_loop);

        assert_matches!(recv_loop.next().await, Some(ClientMessage::Ping(_)));
        assert_matches!(recv_loop.next().await, None);
        assert_disconnect_count_incremented(state.database, ClientDisconnectCause::WebsocketStreamEnded, before);
    }

    #[tokio::test]
    async fn recv_loop_terminates_when_input_yields_err() {
        let state = Arc::new(actor_state_with_disconnect_recorder(2, <_>::default()));
        let cause = ClientDisconnectCause::WebsocketReceiveConnectionClosed;
        let before = disconnect_count(state.database, cause);

        let input = stream::iter(vec![
            Ok(WsMessage::Ping(Bytes::new())),
            Err(WsError::ConnectionClosed),
            Ok(WsMessage::Pong(Bytes::new())),
        ]);
        pin_mut!(input);

        let recv_loop = ws_recv_loop(state.clone(), input);
        pin_mut!(recv_loop);

        assert_matches!(recv_loop.next().await, Some(ClientMessage::Ping(_)));
        assert_matches!(recv_loop.next().await, None);
        assert_disconnect_count_incremented(state.database, cause, before);
    }

    #[tokio::test]
    async fn recv_loop_drains_remaining_messages_when_closed() {
        let state = Arc::new(dummy_actor_state());

        let input = stream::iter(vec![
            Ok(WsMessage::Ping(Bytes::new())),
            Ok(WsMessage::Pong(Bytes::new())),
        ]);
        pin_mut!(input);
        {
            let recv_loop = ws_recv_loop(state.clone(), &mut input);
            pin_mut!(recv_loop);

            state.close();
            assert_matches!(recv_loop.next().await, None);
        }
        assert_matches!(input.next().await, None);
    }

    #[tokio::test]
    async fn recv_loop_stops_at_error_while_draining() {
        let state = Arc::new(dummy_actor_state());

        let input = stream::iter(vec![
            Ok(WsMessage::Ping(Bytes::new())),
            Err(WsError::ConnectionClosed),
            Ok(WsMessage::Pong(Bytes::new())),
        ]);
        pin_mut!(input);
        {
            let recv_loop = ws_recv_loop(state.clone(), &mut input);
            pin_mut!(recv_loop);

            state.close();
            assert_matches!(recv_loop.next().await, None);
        }
        assert_matches!(input.next().await, Some(Ok(WsMessage::Pong(_))));
    }

    #[tokio::test(start_paused = true)] // see [NOTE: start_paused]
    async fn recv_loop_updates_last_activity() {
        let state = Arc::new(dummy_actor_state());
        let mut prev_activity = state.get_last_activity();
        tokio::time::advance(Duration::from_millis(1)).await;

        let input = stream::iter(vec![
            Ok(WsMessage::Ping(Bytes::new())),
            Ok(WsMessage::Pong(Bytes::new())),
        ]);
        let recv_loop = ws_recv_loop(state.clone(), input);
        pin_mut!(recv_loop);

        while let Some(message) = recv_loop.next().await {
            let last_activity = state.get_last_activity();
            drop(message);
            assert!(last_activity > prev_activity);
            prev_activity = last_activity;
            tokio::time::advance(Duration::from_millis(1)).await;
        }
    }

    #[tokio::test]
    async fn client_message_handler_terminates_when_input_exhausted() {
        let state = Arc::new(dummy_actor_state());
        let metric = IntGauge::new("bleep", "unhelpful").unwrap();

        let input = stream::iter(vec![
            ClientMessage::Ping(Bytes::new()),
            ClientMessage::Message(DataMessage::from("hello".to_owned())),
        ]);
        let handler = ws_client_message_handler(state, metric, input);
        pin_mut!(handler);

        assert_matches!(
            handler.next().await,
            Some((DataMessage::Text(data), _instant)) if data == "hello"
        );
        assert_matches!(handler.next().await, None);
    }

    #[tokio::test]
    async fn client_message_handler_updates_pong_and_closed_states_and_metric() {
        let state = Arc::new(actor_state_with_disconnect_recorder(3, <_>::default()));
        let before = disconnect_count(state.database, ClientDisconnectCause::ClientClose);
        state.reset_ponged();
        let metric = IntGauge::new("bleep", "unhelpful").unwrap();

        let input = stream::iter(vec![ClientMessage::Pong(Bytes::new()), ClientMessage::Close(None)]);
        let handler = ws_client_message_handler(state.clone(), metric.clone(), input);
        handler.map(drop).for_each(future::ready).await;

        assert!(state.closed());
        assert!(state.reset_ponged());
        assert_eq!(metric.get(), 1);
        assert_disconnect_count_incremented(state.database, ClientDisconnectCause::ClientClose, before);
    }

    #[tokio::test]
    async fn recv_task_records_client_message_error_disconnect() {
        let state = Arc::new(actor_state_with_disconnect_recorder(7, <_>::default()));
        let before = disconnect_count(state.database, ClientDisconnectCause::ClientMessageError);
        let metric = IntGauge::new("bleep", "unhelpful").unwrap();
        let (unordered_tx, mut unordered_rx) = mpsc::unbounded_channel();
        let input = stream::iter([Ok(WsMessage::text("not useful"))]);

        ws_recv_task(
            state.clone(),
            metric,
            |_data, _timer| future::ready(Err(MessageHandleError::UnsupportedVersion("test"))),
            unordered_tx,
            input,
            WsVersion::V2,
        )
        .await;

        assert_matches!(unordered_rx.recv().await, Some(UnorderedWsMessage::Close(_)));
        assert_disconnect_count_incremented(state.database, ClientDisconnectCause::ClientMessageError, before);
    }

    #[tokio::test]
    async fn send_loop_terminates_when_unordered_closed() {
        let state = Arc::new(dummy_actor_state());
        let (messages_tx, messages_rx) = mpsc::channel(64);
        let (unordered_tx, unordered_rx) = mpsc::unbounded_channel();

        let send_loop = ws_send_loop(
            state,
            ClientConfig::for_test(),
            sink::drain(),
            messages_rx,
            unordered_rx,
            BsatnRowListBuilderPool::new(),
        );
        pin_mut!(send_loop);

        assert!(is_pending(&mut send_loop).await);
        drop(messages_tx);
        assert!(is_pending(&mut send_loop).await);

        drop(unordered_tx);
        send_loop.await;
    }

    #[tokio::test]
    async fn send_loop_close_message_closes_state_and_messages() {
        let state = Arc::new(dummy_actor_state());
        let (messages_tx, messages_rx) = mpsc::channel(64);
        let (unordered_tx, unordered_rx) = mpsc::unbounded_channel();

        let send_loop = ws_send_loop(
            state.clone(),
            ClientConfig::for_test(),
            sink::drain(),
            messages_rx,
            unordered_rx,
            BsatnRowListBuilderPool::new(),
        );
        pin_mut!(send_loop);

        unordered_tx
            .send(UnorderedWsMessage::Close(CloseFrame {
                code: CloseCode::Away,
                reason: "done".into(),
            }))
            .unwrap();

        assert!(is_pending(&mut send_loop).await);
        assert!(state.closed());
        assert!(messages_tx.is_closed());
    }

    #[tokio::test]
    async fn send_loop_terminates_if_sink_cant_be_fed() {
        let input = [
            Either::Left(UnorderedWsMessage::Close(CloseFrame {
                code: CloseCode::Away,
                reason: "bah!".into(),
            })),
            Either::Left(UnorderedWsMessage::Ping(Bytes::new())),
            Either::Left(UnorderedWsMessage::Error(MessageExecutionError {
                reducer: None,
                reducer_id: None,
                caller_identity: Identity::ZERO,
                caller_connection_id: None,
                err: anyhow!("it did not work"),
            })),
            // TODO: This is the easiest to construct,
            // but maybe we want other variants, too.
            Either::Right(OutboundMessage::V1(SerializableMessage::Identity(
                IdentityTokenMessage {
                    identity: Identity::ZERO,
                    token: "macaron".into(),
                    connection_id: ConnectionId::ZERO,
                },
            ))),
        ];

        for (i, message) in input.into_iter().enumerate() {
            let state = Arc::new(actor_state_with_disconnect_recorder(20 + i as u8, <_>::default()));
            let before = disconnect_count(state.database, ClientDisconnectCause::WebsocketSendError);
            let (messages_tx, messages_rx) = mpsc::channel(64);
            let (unordered_tx, unordered_rx) = mpsc::unbounded_channel();

            let send_loop = ws_send_loop(
                state.clone(),
                ClientConfig::for_test(),
                UnfeedableSink,
                messages_rx,
                unordered_rx,
                BsatnRowListBuilderPool::new(),
            );
            pin_mut!(send_loop);

            match message {
                Either::Left(unordered) => unordered_tx.send(unordered).unwrap(),
                Either::Right(message) => messages_tx.send(message).await.unwrap(),
            }
            send_loop.await;
            assert_disconnect_count_incremented(state.database, ClientDisconnectCause::WebsocketSendError, before);
        }
    }

    #[tokio::test]
    async fn send_loop_terminates_if_sink_cant_be_flushed() {
        let input = [
            Either::Left(UnorderedWsMessage::Close(CloseFrame {
                code: CloseCode::Away,
                reason: "bah!".into(),
            })),
            Either::Left(UnorderedWsMessage::Ping(Bytes::new())),
            Either::Left(UnorderedWsMessage::Error(MessageExecutionError {
                reducer: None,
                reducer_id: None,
                caller_identity: Identity::ZERO,
                caller_connection_id: None,
                err: anyhow!("it did not work"),
            })),
            // TODO: This is the easiest to construct,
            // but maybe we want other variants, too.
            Either::Right(OutboundMessage::V1(SerializableMessage::Identity(
                IdentityTokenMessage {
                    identity: Identity::ZERO,
                    token: "macaron".into(),
                    connection_id: ConnectionId::ZERO,
                },
            ))),
        ];

        for (i, message) in input.into_iter().enumerate() {
            let state = Arc::new(actor_state_with_disconnect_recorder(30 + i as u8, <_>::default()));
            let before = disconnect_count(state.database, ClientDisconnectCause::WebsocketSendError);
            let (messages_tx, messages_rx) = mpsc::channel(64);
            let (unordered_tx, unordered_rx) = mpsc::unbounded_channel();

            let send_loop = ws_send_loop(
                state.clone(),
                ClientConfig::for_test(),
                UnflushableSink,
                messages_rx,
                unordered_rx,
                BsatnRowListBuilderPool::new(),
            );
            pin_mut!(send_loop);

            match message {
                Either::Left(unordered) => unordered_tx.send(unordered).unwrap(),
                Either::Right(message) => messages_tx.send(message).await.unwrap(),
            }
            send_loop.await;
            assert_disconnect_count_incremented(state.database, ClientDisconnectCause::WebsocketSendError, before);
        }
    }

    #[tokio::test]
    async fn main_loop_terminates_if_either_send_or_recv_terminates() {
        let state = Arc::new(dummy_actor_state());
        ws_main_loop(
            state.clone(),
            future::pending,
            tokio::spawn(sleep(Duration::from_millis(10))),
            tokio::spawn(future::pending()),
            drop,
        )
        .await;
        ws_main_loop(
            state,
            future::pending,
            tokio::spawn(future::pending()),
            tokio::spawn(sleep(Duration::from_millis(10))),
            drop,
        )
        .await;
    }

    #[tokio::test(start_paused = true)] // see [NOTE: start_paused]
    async fn main_loop_terminates_on_idle_timeout() {
        let state = Arc::new(actor_state_with_disconnect_recorder(
            4,
            WebSocketOptions {
                idle_timeout: Duration::from_millis(10),
                ..<_>::default()
            },
        ));
        let before = disconnect_count(state.database, ClientDisconnectCause::IdleTimeout);

        // Record the `Close` frame the main loop sends when the idle timer
        // fires. Since we never complete the close handshake (both tasks are
        // pending forever), the loop should tear down the connection after
        // `SERVER_CLOSE_GRACE`.
        let close_sent = Arc::new(Mutex::new(None));
        let unordered_tx = {
            let close_sent = close_sent.clone();
            move |m| {
                if let UnorderedWsMessage::Close(frame) = m {
                    *close_sent.lock().unwrap() = Some(frame);
                }
            }
        };

        let start = Instant::now();
        let mut t = tokio::spawn({
            let state = state.clone();
            async move {
                ws_main_loop(
                    state,
                    future::pending,
                    tokio::spawn(future::pending()),
                    tokio::spawn(future::pending()),
                    unordered_tx,
                )
                .await
            }
        });

        let loop_start = Instant::now();
        for _ in 0..5 {
            sleep(Duration::from_millis(5)).await;
            state.record_activity();
            assert!(is_pending(&mut t).await);
        }
        let timeout = loop_start.elapsed() + Duration::from_millis(10);

        t.await.unwrap();
        let elapsed = start.elapsed();
        assert!(elapsed >= timeout + SERVER_CLOSE_GRACE);
        assert!(elapsed < timeout + SERVER_CLOSE_GRACE + Duration::from_millis(10));
        assert!(close_sent.lock().unwrap().is_some());
        assert_disconnect_count_incremented(state.database, ClientDisconnectCause::IdleTimeout, before);
    }

    #[tokio::test(start_paused = true)] // see [NOTE: start_paused]
    async fn main_loop_exits_promptly_when_close_handshake_completes_after_idle_timeout() {
        let state = Arc::new(dummy_actor_state_with_config(WebSocketOptions {
            idle_timeout: Duration::from_millis(10),
            ..<_>::default()
        }));

        // Pretend the client acknowledges the close immediately:
        // the recv task terminates as soon as the `Close` frame is sent.
        let notify = Arc::new(tokio::sync::Notify::new());
        let unordered_tx = {
            let notify = notify.clone();
            move |m| {
                if let UnorderedWsMessage::Close(_) = m {
                    notify.notify_one();
                }
            }
        };

        let start = Instant::now();
        ws_main_loop(
            state.clone(),
            future::pending,
            tokio::spawn(future::pending()),
            tokio::spawn(async move { notify.notified().await }),
            unordered_tx,
        )
        .await;

        let elapsed = start.elapsed();
        assert!(elapsed >= Duration::from_millis(10));
        assert!(
            elapsed < SERVER_CLOSE_GRACE,
            "should not have waited for the close grace period: {elapsed:?}"
        );
    }

    #[tokio::test(start_paused = true)] // see [NOTE: start_paused]
    async fn main_loop_keepalive_keeps_alive() {
        let state = Arc::new(dummy_actor_state_with_config(WebSocketOptions {
            ping_interval: Duration::from_millis(5),
            idle_timeout: Duration::from_millis(10),
            ..<_>::default()
        }));
        // Pretend we received a pong immediately after sending a ping,
        // but only five times.
        let unordered_tx = {
            let state = state.clone();
            let pings = AtomicUsize::new(0);
            move |m| {
                if let UnorderedWsMessage::Ping(_) = m {
                    let n = pings.fetch_add(1, Ordering::Relaxed);
                    if n < 5 {
                        state.set_ponged();
                        state.record_activity();
                    }
                }
            }
        };

        let start = Instant::now();
        let t = tokio::spawn({
            let state = state.clone();
            async move {
                ws_main_loop(
                    state.clone(),
                    future::pending,
                    tokio::spawn(future::pending()),
                    tokio::spawn(future::pending()),
                    unordered_tx,
                )
                .await
            }
        });

        // After the pongs stop, the loop initiates a close handshake, which
        // never completes here, so it exits after `SERVER_CLOSE_GRACE`.
        let expected_timeout = (5 * state.config.ping_interval) + state.config.idle_timeout + SERVER_CLOSE_GRACE;
        let res = timeout(expected_timeout, t).await;
        let elapsed = start.elapsed();

        // It didn't time out.
        assert_matches!(res, Ok(Ok(())));
        // It didn't exit early. Allow it to miss a ping.
        let expected_timeout = expected_timeout - state.config.ping_interval;
        assert!(
            elapsed >= expected_timeout,
            "should not exit early: elapsed={} expected_timeout={}",
            elapsed.as_millis(),
            expected_timeout.as_millis()
        );
    }

    #[tokio::test(start_paused = true)] // see [NOTE: start_paused]
    async fn main_loop_terminates_when_module_exits() {
        let state = Arc::new(actor_state_with_disconnect_recorder(5, <_>::default()));
        let before = disconnect_count(state.database, ClientDisconnectCause::ModuleExited);

        let unordered_tx = {
            let state = state.clone();
            move |m| {
                if let UnorderedWsMessage::Close(_) = m {
                    state.close();
                }
            }
        };

        let start = tokio::time::Instant::now();
        let state_for_loop = state.clone();
        tokio::spawn(async move {
            let hotswap = || async {
                sleep(Duration::from_millis(5)).await;
                Err(NoSuchModule)
            };

            ws_main_loop(
                state_for_loop.clone(),
                hotswap,
                // Pretend we received a close immediately after sending one.
                tokio::spawn(async move {
                    loop {
                        if state_for_loop.closed() {
                            break;
                        }
                        sleep(Duration::from_millis(1)).await
                    }
                }),
                tokio::spawn(future::pending()),
                unordered_tx,
            )
            .await
        })
        .await
        .unwrap();
        let elapsed = start.elapsed();

        assert!(
            elapsed >= Duration::from_millis(5),
            "main loop should run until module is shut down"
        );
        assert!(
            elapsed < Duration::from_millis(10),
            "main loop should shut down shortly after module is shut down"
        );
        assert_disconnect_count_incremented(state.database, ClientDisconnectCause::ModuleExited, before);
    }

    #[tokio::test]
    async fn recv_queue_sends_close_when_at_capacity() {
        let state = Arc::new(actor_state_with_disconnect_recorder(
            6,
            WebSocketOptions {
                incoming_queue_length: 10.try_into().unwrap(),
                ..<_>::default()
            },
        ));
        let before = disconnect_count(state.database, ClientDisconnectCause::IncomingQueueFull);

        let (unordered_tx, mut unordered_rx) = mpsc::unbounded_channel();
        let input = stream::iter((0..20).map(|i| Ok(WsMessage::text(format!("message {i}")))));

        let metric = IntGauge::new("bleep", "unhelpful").unwrap();
        let received = ws_recv_queue(state.clone(), unordered_tx, metric.clone(), input)
            .collect::<Vec<_>>()
            .await;

        assert_matches!(unordered_rx.recv().await, Some(UnorderedWsMessage::Close(_)));
        // Queue length metric should be zero
        assert_eq!(metric.get(), 0);
        // Should have received all of the input.
        assert_eq!(received.len(), 20);
        assert_disconnect_count_incremented(state.database, ClientDisconnectCause::IncomingQueueFull, before);
    }

    #[tokio::test]
    async fn recv_queue_closes_state_if_sender_gone() {
        let state = Arc::new(dummy_actor_state_with_config(WebSocketOptions {
            incoming_queue_length: 10.try_into().unwrap(),
            ..<_>::default()
        }));

        let (unordered_tx, _) = mpsc::unbounded_channel();
        let input = stream::iter((0..20).map(|i| Ok(WsMessage::text(format!("message {i}")))));

        let metric = IntGauge::new("bleep", "unhelpful").unwrap();
        let received = ws_recv_queue(state.clone(), unordered_tx, metric.clone(), input)
            .collect::<Vec<_>>()
            .await;

        assert!(state.closed());
        // Queue length metric should be zero
        assert_eq!(metric.get(), 0);
        // Should have received up to capacity.
        assert_eq!(received.len(), 10);
    }

    #[tokio::test]
    async fn send_loop_interleaves_pings_with_frames() {
        let state = Arc::new(dummy_actor_state());
        let mut received = Vec::new();
        let (messages_tx, messages_rx) = mpsc::channel(1);
        let (unordered_tx, unordered_rx) = mpsc::unbounded_channel();

        #[derive(From)]
        enum OutgoingBytes {
            #[allow(unused)]
            Error(MessageExecutionError),
            Bytes(Bytes),
        }

        async fn encoder(mut rx: mpsc::UnboundedReceiver<OutgoingBytes>, tx: mpsc::UnboundedSender<Frame>) {
            while let Some(data) = rx.recv().await {
                if let OutgoingBytes::Bytes(data) = data {
                    let frames = fragment(data, Data::Binary, 4096);
                    for frame in frames {
                        tx.send(frame).unwrap();
                    }
                }
            }
        }

        const MESSAGE_SIZE: usize = 10 * 1024 * 1024;
        const FRAME_SIZE: usize = 4096;
        const NUM_CONTROL_FRAMES: usize = 2;

        let send_loop = tokio::spawn(async move {
            ws_send_loop_inner(state, &mut received, messages_rx, unordered_rx, encoder).await;
            received
        });
        messages_tx.send(Bytes::from_static(&[1; MESSAGE_SIZE])).await.unwrap();
        // Yield task to give the send loop a chance to receive the message.
        tokio::task::yield_now().await;
        // Send ping, then close.
        unordered_tx.send(UnorderedWsMessage::Ping(Bytes::new())).unwrap();
        unordered_tx
            .send(UnorderedWsMessage::Close(CloseFrame {
                code: CloseCode::Away,
                reason: "we're done".into(),
            }))
            .unwrap();

        // Shut down the loop.
        drop(messages_tx);
        drop(unordered_tx);
        let received = send_loop.await.unwrap();

        let ping_pos = received
            .iter()
            .position(|message| matches!(message, WsMessage::Ping(_)))
            .unwrap();
        log::info!("received={} ping-at={}", received.len(), ping_pos);
        assert!(ping_pos > 0);
        assert!(ping_pos < received.len() - NUM_CONTROL_FRAMES);
        // All frames of the message should have been sent before the close frame.
        assert_eq!(received.len(), (MESSAGE_SIZE / FRAME_SIZE) + NUM_CONTROL_FRAMES);
        assert!(received
            .last()
            .is_some_and(|message| matches!(message, WsMessage::Close(_))));
    }

    #[test]
    fn fragment_yields_no_frames_if_input_is_empty() {
        assert!(fragment(Bytes::new(), Data::Binary, 4096)
            .collect::<Vec<_>>()
            .is_empty());
    }

    const MAX_DATA_SIZE: usize = 1024 * 1024;
    const MAX_FRAME_SIZE: usize = 1024;

    proptest! {
        #[test]
        fn fragment_input_can_be_reconstructed_from_output(
            input in prop::collection::vec(any::<u8>(), 1..MAX_DATA_SIZE),
            fragment_size in 1..MAX_FRAME_SIZE,
        ) {
            let data = Bytes::from(input);
            let mut payloads = BytesMut::new();
            for frame in fragment(data.clone(), Data::Binary, fragment_size) {
                payloads.extend(Some(frame.into_payload()));
            }
            prop_assert_eq!(data, payloads.freeze());
        }

        #[test]
        fn fragment_all_frames_except_last_do_not_have_the_fin_bit(
            input in prop::collection::vec(any::<u8>(), 1..MAX_DATA_SIZE),
            fragment_size in 1..MAX_FRAME_SIZE,
        ) {
            let mut frames = fragment(Bytes::from(input), Data::Binary, fragment_size).collect::<Vec<_>>();
            prop_assert!(frames.pop().unwrap().header().is_final);
            prop_assert!(frames.into_iter().all(|frame| !frame.header().is_final));
        }

        #[test]
        fn fragment_first_frame_has_original_opcode_rest_are_continue(
            input in prop::collection::vec(any::<u8>(), 1..MAX_DATA_SIZE),
            fragment_size in 1..MAX_FRAME_SIZE,
            ty in Just(Data::Text).prop_union(Just(Data::Binary)),
        ) {
            let mut frames = fragment(Bytes::from(input), ty, fragment_size);
            prop_assert_eq!(frames.next().unwrap().header().opcode, OpCode::Data(ty));
            for frame in frames {
                prop_assert_eq!(frame.header().opcode, OpCode::Data(Data::Continue));
            }
        }

        #[test]
        fn fragment_produces_expected_number_of_equal_sized_frames(
            input in prop::collection::vec(any::<u8>(), 1..MAX_DATA_SIZE),
            fragment_size in 1..MAX_FRAME_SIZE,
        ) {
            let input = Bytes::from(input);
            let mut frames = fragment(input.clone(), Data::Binary, fragment_size).collect::<Vec<_>>();
            prop_assert_eq!(frames.len(), input.len().div_ceil(fragment_size));
            prop_assert!(frames.pop().unwrap().payload().len() <= fragment_size);
            prop_assert!(frames.iter().all(|frame| frame.payload().len() == fragment_size));
        }
    }

    async fn is_pending(fut: &mut (impl Future + Unpin)) -> bool {
        poll_fn(|cx| Poll::Ready(fut.poll_unpin(cx).is_pending())).await
    }

    struct UnfeedableSink;

    impl<T> Sink<T> for UnfeedableSink {
        type Error = &'static str;

        fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }

        fn start_send(self: Pin<&mut Self>, _: T) -> Result<(), Self::Error> {
            Err("don't feed the sink")
        }

        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }

        fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }
    }

    struct UnflushableSink;

    impl<T> Sink<T> for UnflushableSink {
        type Error = &'static str;

        fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }

        fn start_send(self: Pin<&mut Self>, _: T) -> Result<(), Self::Error> {
            Ok(())
        }

        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Err("don't flush the sink"))
        }

        fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }
    }

    #[test]
    fn options_toml_roundtrip() {
        let options = WebSocketOptions::default();
        let toml = toml::to_string(&options).unwrap();
        assert_eq!(options, toml::from_str::<WebSocketOptions>(&toml).unwrap());
    }

    #[test]
    fn confirmed_reads_default_depends_on_ws_version() {
        assert!(resolve_confirmed_reads_default(WsVersion::V3, None));
        assert!(resolve_confirmed_reads_default(WsVersion::V2, None));
        assert!(!resolve_confirmed_reads_default(WsVersion::V1, None));
        assert!(resolve_confirmed_reads_default(WsVersion::V1, Some(true)));
        assert!(!resolve_confirmed_reads_default(WsVersion::V3, Some(false)));
        assert!(!resolve_confirmed_reads_default(WsVersion::V2, Some(false)));
    }

    #[test]
    fn options_from_partial_toml() {
        let toml = r#"
            ping-interval = "53s"
            idle-timeout = "1m 3s"
"#;

        let expected = WebSocketOptions {
            ping_interval: Duration::from_secs(53),
            idle_timeout: Duration::from_secs(63),
            ..<_>::default()
        };

        assert_eq!(expected, toml::from_str(toml).unwrap());
    }

    #[test]
    fn client_connected_close_frame_maps_user_and_internal_errors() {
        let (cause, frame) = client_connected_close_frame(&ClientConnectedError::Rejected("banned".into()));
        assert!(matches!(cause, ClientRejectCause::ClientConnectedRejected));
        assert_eq!(frame.code, CloseCode::from(CLIENT_CONNECTED_REJECTED_CLOSE_CODE));
        assert_eq!(frame.reason.as_str(), "banned");

        let (cause, frame) = client_connected_close_frame(&ClientConnectedError::OutOfEnergy);
        assert!(matches!(cause, ClientRejectCause::OutOfEnergy));
        assert_eq!(frame.code, CloseCode::Again);

        let (cause, frame) =
            client_connected_close_frame(&ClientConnectedError::Internal("secret host diagnostic".into()));
        assert!(matches!(cause, ClientRejectCause::ClientConnectedError));
        assert_eq!(frame.code, CloseCode::Error);
        assert_eq!(frame.reason.as_str(), "Internal error running client_connected");

        let (cause, frame) = client_connected_close_frame(&ClientConnectedError::ReducerCall(
            spacetimedb::host::module_host::ReducerCallError::WorkerError("actor closed".to_string()),
        ));
        assert!(matches!(cause, ClientRejectCause::ClientConnectedError));
        assert_eq!(frame.code, CloseCode::Error);
        assert_eq!(frame.reason.as_str(), "Internal error running client_connected");
    }

    #[tokio::test]
    async fn send_close_and_drain_delivers_4001_even_with_inflight_client_frame() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            let (_, close) = client_connected_close_frame(&ClientConnectedError::Rejected("policy denied".into()));
            send_close_and_drain(&mut ws, close, Duration::from_secs(2))
                .await
                .unwrap();
        });

        let (mut client_ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}")).await.unwrap();
        // Send a client frame immediately after upgrade (as the TypeScript SDK does for queued calls)
        // before reading the server's rejection Close frame.
        client_ws
            .send(WsMessage::Binary(bytes::Bytes::from_static(b"queued-request")))
            .await
            .unwrap();

        let close_frame = loop {
            match client_ws.next().await.expect("stream ended before Close").unwrap() {
                WsMessage::Close(frame) => break frame.expect("expected CloseFrame payload"),
                WsMessage::Ping(_) | WsMessage::Pong(_) => continue,
                other => panic!("unexpected frame: {other:?}"),
            }
        };
        assert_eq!(close_frame.code, CloseCode::from(CLIENT_CONNECTED_REJECTED_CLOSE_CODE));
        assert_eq!(close_frame.reason.as_str(), "policy denied");
        let _ = client_ws.close(None).await;
        server.await.unwrap();
    }
}
