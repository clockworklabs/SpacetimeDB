//! Low-level WebSocket plumbing.
//!
//! This module is internal, and may incompatibly change without warning.

#[cfg(not(feature = "browser"))]
use bytes::Bytes;
#[cfg(not(feature = "browser"))]
use futures::TryStreamExt;
use futures::{SinkExt, StreamExt as _};
use futures_channel::mpsc;
use http::uri::{InvalidUri, Scheme, Uri};
use spacetimedb_client_api_messages::websocket as ws;
use spacetimedb_lib::{bsatn, ConnectionId};
#[cfg(not(feature = "browser"))]
use std::fs::File;
#[cfg(not(feature = "browser"))]
use std::io::Write;
#[cfg(not(feature = "browser"))]
use std::mem;
use std::sync::Arc;
#[cfg(not(feature = "browser"))]
use std::sync::Mutex;
#[cfg(not(feature = "browser"))]
use std::time::Duration;
use thiserror::Error;
#[cfg(not(feature = "browser"))]
use tokio::{net::TcpStream, runtime, task::JoinHandle, time::Instant};
#[cfg(not(feature = "browser"))]
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::client::IntoClientRequest,
    tungstenite::protocol::{Message as WebSocketMessage, WebSocketConfig},
    MaybeTlsStream, WebSocketStream,
};
#[cfg(feature = "browser")]
use tokio_tungstenite_wasm::{Message as WebSocketMessage, WebSocketStream};

use crate::compression::decompress_server_message;
#[cfg(not(feature = "browser"))]
use crate::db_connection::debug_log;
use crate::metrics::CLIENT_METRICS;
use crate::network_stats;
use crate::ping::{self, PingConfig, PingHandle};
#[cfg(not(feature = "browser"))]
use crate::ping::{PingDriver, PingRequests};

#[cfg(not(feature = "browser"))]
type TokioTungsteniteError = tokio_tungstenite::tungstenite::Error;
#[cfg(feature = "browser")]
type TokioTungsteniteError = tokio_tungstenite_wasm::Error;

#[derive(Error, Debug, Clone)]
pub enum UriError {
    #[error("Unknown URI scheme {scheme}, expected http, https, ws or wss")]
    UnknownUriScheme { scheme: String },

    #[error("Expected a URI without a query part, but found {query}")]
    UnexpectedQuery { query: String },

    #[error(transparent)]
    InvalidUri {
        // `Arc` is required for `Self: Clone`, as `http::uri::InvalidUri: !Clone`.
        source: Arc<http::uri::InvalidUri>,
    },

    #[error(transparent)]
    InvalidUriParts {
        // `Arc` is required for `Self: Clone`, as `http::uri::InvalidUriParts: !Clone`.
        source: Arc<http::uri::InvalidUriParts>,
    },
}

#[derive(Error, Debug, Clone)]
pub enum WsError {
    #[error(transparent)]
    UriError(#[from] UriError),

    #[error("Error in WebSocket connection with {uri}: {source}")]
    Tungstenite {
        uri: Uri,
        #[source]
        // `Arc` is required for `Self: Clone`, as `tungstenite::Error: !Clone`.
        source: Arc<TokioTungsteniteError>,
    },

    #[cfg(not(feature = "browser"))]
    #[error("Token cannot be represented as an HTTP authorization header")]
    InvalidToken,

    #[error("WebSocket closed with code {code}: {reason}")]
    Closed { code: u16, reason: String },

    #[error("Received empty raw message, but valid messages always start with a one-byte compression flag")]
    EmptyMessage,

    #[error("Failed to deserialize WebSocket message: {source}")]
    DeserializeMessage {
        #[source]
        source: bsatn::DecodeError,
    },

    #[error("Failed to decompress WebSocket message with {scheme}: {source}")]
    Decompress {
        scheme: &'static str,
        #[source]
        // `Arc` is required for `Self: Clone`, as `std::io::Error: !Clone`.
        source: Arc<std::io::Error>,
    },

    #[error("Unrecognized compression scheme: {scheme:#x}")]
    UnknownCompressionScheme { scheme: u8 },

    /// Pings went unanswered for too long, so the connection was closed as dead.
    ///
    /// Only the `browser` build detects this; see [`crate::Error::ConnectionUnresponsive`].
    #[cfg(feature = "browser")]
    #[error("Connection unresponsive: no Pong for {waited:?}")]
    Unresponsive { waited: std::time::Duration },

    #[cfg(feature = "browser")]
    #[error("Token verification error: {0}")]
    TokenVerification(String),
}

impl WsError {
    pub(crate) fn is_auth(&self) -> bool {
        #[cfg(not(feature = "browser"))]
        if matches!(self, Self::InvalidToken) {
            return true;
        }
        #[cfg(not(feature = "browser"))]
        if let Self::Tungstenite { source, .. } = self
            && let TokioTungsteniteError::Http(response) = &**source
        {
            return matches!(response.status().as_u16(), 400 | 401 | 403);
        }
        #[cfg(feature = "browser")]
        if let Self::TokenVerification(message) = self {
            return ["HTTP error: 400", "HTTP error: 401", "HTTP error: 403"]
                .iter()
                .any(|prefix| message.starts_with(prefix));
        }
        false
    }
    pub(crate) fn is_terminal(&self) -> bool {
        match self {
            #[cfg(not(feature = "browser"))]
            Self::InvalidToken => false,
            Self::Closed { code, .. } => matches!(code, 1002 | 1003 | 1007 | 1008),
            Self::UriError(_)
            | Self::EmptyMessage
            | Self::DeserializeMessage { .. }
            | Self::Decompress { .. }
            | Self::UnknownCompressionScheme { .. } => true,
            #[cfg(not(feature = "browser"))]
            Self::Tungstenite { source, .. } => {
                matches!(&**source, TokioTungsteniteError::Protocol(error) if !matches!(error, tokio_tungstenite::tungstenite::error::ProtocolError::ResetWithoutClosingHandshake))
            }
            #[cfg(feature = "browser")]
            _ => false,
        }
    }
}

/// A message from the WebSocket loop to the parse loop:
/// either a message from the server, or an error which ends the connection.
pub(crate) type Incoming = Result<ws::v2::ServerMessage, WsError>;

pub(crate) struct WsConnection {
    db_name: Box<str>,
    #[cfg(not(feature = "browser"))]
    sock: WebSocketStream<MaybeTlsStream<TcpStream>>,
    #[cfg(feature = "browser")]
    sock: WebSocketStream,
}

fn parse_scheme(scheme: Option<Scheme>) -> Result<Scheme, UriError> {
    Ok(match scheme {
        Some(s) => match s.as_str() {
            "ws" | "wss" => s,
            "http" => "ws".parse().unwrap(),
            "https" => "wss".parse().unwrap(),
            unknown_scheme => {
                return Err(UriError::UnknownUriScheme {
                    scheme: unknown_scheme.into(),
                })
            }
        },
        None => "ws".parse().unwrap(),
    })
}

#[derive(Clone, Copy, Default)]
pub(crate) struct WsParams {
    pub compression: ws::common::Compression,
    /// `Some(true)` to enable confirmed reads for the connection,
    /// `Some(false)` to disable them.
    /// `None` to not set the parameter and let the server choose.
    pub confirmed: Option<bool>,
    pub session_id: Option<ConnectionId>,
}

#[cfg(not(feature = "browser"))]
fn make_uri(host: Uri, db_name: &str, connection_id: Option<ConnectionId>, params: WsParams) -> Result<Uri, UriError> {
    make_uri_impl(host, db_name, connection_id, params, None)
}

#[cfg(feature = "browser")]
fn make_uri(
    host: Uri,
    db_name: &str,
    connection_id: Option<ConnectionId>,
    params: WsParams,
    token: Option<&str>,
) -> Result<Uri, UriError> {
    make_uri_impl(host, db_name, connection_id, params, token)
}

fn make_uri_impl(
    host: Uri,
    db_name: &str,
    connection_id: Option<ConnectionId>,
    params: WsParams,
    token: Option<&str>,
) -> Result<Uri, UriError> {
    let mut parts = host.into_parts();
    let scheme = parse_scheme(parts.scheme.take())?;
    parts.scheme = Some(scheme);
    let mut path = if let Some(path_and_query) = parts.path_and_query {
        if let Some(query) = path_and_query.query() {
            return Err(UriError::UnexpectedQuery { query: query.into() });
        }
        path_and_query.path().to_string()
    } else {
        "/".to_string()
    };

    // Normalize the path, ensuring it ends with `/`.
    if !path.ends_with('/') {
        path.push('/');
    }

    path.push_str("v1/database/");
    path.push_str(db_name);
    path.push_str("/subscribe");

    // Specify the desired compression for host->client replies.
    match params.compression {
        ws::common::Compression::None => path.push_str("?compression=None"),
        ws::common::Compression::Gzip => path.push_str("?compression=Gzip"),
        // The host uses the same default as the sdk,
        // but in case this changes, we prefer to be explicit now.
        ws::common::Compression::Brotli => path.push_str("?compression=Brotli"),
    };

    // Provide the connection ID if the client provided one.
    if let Some(cid) = connection_id {
        // If a connection ID is provided, append it to the path.
        path.push_str("&connection_id=");
        path.push_str(&cid.to_hex());
    }

    if let Some(session_id) = params.session_id {
        path.push_str("&session_id=");
        path.push_str(&session_id.to_hex());
    }

    // Enable confirmed reads if requested.
    if let Some(confirmed) = params.confirmed {
        path.push_str("&confirmed=");
        path.push_str(if confirmed { "true" } else { "false" });
    }

    // Specify the `token` param if needed
    if let Some(token) = token {
        path.push_str(&format!("&token={token}"));
    }

    parts.path_and_query = Some(path.parse().map_err(|source: InvalidUri| UriError::InvalidUri {
        source: Arc::new(source),
    })?);
    Uri::from_parts(parts).map_err(|source| UriError::InvalidUriParts {
        source: Arc::new(source),
    })
}

// Tungstenite doesn't offer an interface to specify a WebSocket protocol, which frankly
// seems like a pretty glaring omission in its API. In order to insert our own protocol
// header, we manually the `Request` constructed by
// `tungstenite::IntoClientRequest::into_client_request`.

// TODO: `core` uses [Hyper](https://docs.rs/hyper/latest/hyper/) as its HTTP library
//       rather than having Tungstenite manage its own connections. Should this library do
//       the same?

#[cfg(not(feature = "browser"))]
fn make_request(
    host: Uri,
    db_name: &str,
    token: Option<&str>,
    connection_id: Option<ConnectionId>,
    params: WsParams,
) -> Result<http::Request<()>, WsError> {
    let uri = make_uri(host, db_name, connection_id, params)?;
    let mut req = IntoClientRequest::into_client_request(uri.clone()).map_err(|source| WsError::Tungstenite {
        uri,
        source: Arc::new(source),
    })?;
    request_insert_protocol_header(&mut req);
    request_insert_auth_header(&mut req, token)?;
    Ok(req)
}

#[cfg(not(feature = "browser"))]
fn request_insert_protocol_header(req: &mut http::Request<()>) {
    req.headers_mut().insert(
        http::header::SEC_WEBSOCKET_PROTOCOL,
        const { http::HeaderValue::from_static(ws::v2::BIN_PROTOCOL) },
    );
}

#[cfg(not(feature = "browser"))]
fn request_insert_auth_header(req: &mut http::Request<()>, token: Option<&str>) -> Result<(), WsError> {
    if let Some(token) = token {
        let auth = ["Bearer ", token]
            .concat()
            .try_into()
            .map_err(|_| WsError::InvalidToken)?;
        req.headers_mut().insert(http::header::AUTHORIZATION, auth);
    }
    Ok(())
}

#[cfg(feature = "browser")]
async fn fetch_ws_token(host: &Uri, auth_token: &str) -> Result<String, WsError> {
    use gloo_net::http::{Method, RequestBuilder};
    use js_sys::{Reflect, JSON};
    use wasm_bindgen::{JsCast, JsValue};

    let url = format!("{host}v1/identity/websocket-token");

    // helpers to convert gloo_net::Error or JsValue into WsError::TokenVerification
    let gloo_to_ws_err = |e: gloo_net::Error| match e {
        gloo_net::Error::JsError(js_err) => WsError::TokenVerification(js_err.message),
        gloo_net::Error::SerdeError(e) => WsError::TokenVerification(e.to_string()),
        gloo_net::Error::GlooError(msg) => WsError::TokenVerification(msg),
    };
    let js_to_ws_err = |e: JsValue| {
        if let Some(err) = e.dyn_ref::<js_sys::Error>() {
            WsError::TokenVerification(err.message().into())
        } else if let Some(s) = e.as_string() {
            WsError::TokenVerification(s)
        } else {
            WsError::TokenVerification(format!("{e:?}"))
        }
    };

    let res = RequestBuilder::new(&url)
        .method(Method::POST)
        .header("Authorization", &format!("Bearer {auth_token}"))
        .send()
        .await
        .map_err(gloo_to_ws_err)?;

    if !res.ok() {
        return Err(WsError::TokenVerification(format!(
            "HTTP error: {} {}",
            res.status(),
            res.status_text()
        )));
    }

    let body = res.text().await.map_err(gloo_to_ws_err)?;
    let json = JSON::parse(&body).map_err(js_to_ws_err)?;
    let token_js = Reflect::get(&json, &JsValue::from_str("token")).map_err(js_to_ws_err)?;
    token_js
        .as_string()
        .ok_or_else(|| WsError::TokenVerification("`token` parsing failed".into()))
}

/// If `res` evaluates to `Err(e)`, log a warning in the form `"{}: {:?}", $cause, e`.
///
/// Could be trivially written as a function, but macro-ifying it preserves the source location of the log.
#[cfg(not(feature = "browser"))]
macro_rules! maybe_log_error {
    ($extra_logging:expr, $cause:expr, $res:expr) => {
        if let Err(e) = $res {
            let cause = $cause;
            debug_log($extra_logging, |file| writeln!(file, "{}: {:?}", cause, e));
            log::warn!("{}: {:?}", cause, e);
        }
    };
}

impl WsConnection {
    #[cfg(not(feature = "browser"))]
    pub(crate) async fn connect(
        host: Uri,
        db_name: &str,
        token: Option<&str>,
        connection_id: Option<ConnectionId>,
        params: WsParams,
    ) -> Result<Self, WsError> {
        let req = make_request(host, db_name, token, connection_id, params)?;

        // Grab the URI for error-reporting.
        let uri = req.uri().clone();

        let (sock, _): (WebSocketStream<MaybeTlsStream<TcpStream>>, _) = connect_async_with_config(
            req,
            // TODO(kim): In order to be able to replicate module WASM blobs,
            // `cloud-next` cannot have message / frame size limits. That's
            // obviously a bad default for all other clients, though.
            Some(WebSocketConfig::default().max_frame_size(None).max_message_size(None)),
            true,
        )
        .await
        .map_err(|source| WsError::Tungstenite {
            uri,
            source: Arc::new(source),
        })?;
        Ok(WsConnection {
            db_name: db_name.into(),
            sock,
        })
    }

    #[cfg(feature = "browser")]
    pub(crate) async fn connect(
        host: Uri,
        db_name: &str,
        token: Option<&str>,
        connection_id: Option<ConnectionId>,
        params: WsParams,
    ) -> Result<Self, WsError> {
        let token = if let Some(auth_token) = token {
            Some(fetch_ws_token(&host, auth_token).await?)
        } else {
            None
        };

        let uri = make_uri(host, db_name, connection_id, params, token.as_deref())?;
        let sock = tokio_tungstenite_wasm::connect_with_protocols(&uri.to_string(), &[ws::v2::BIN_PROTOCOL])
            .await
            .map_err(|source| WsError::Tungstenite {
                uri,
                source: Arc::new(source),
            })?;

        Ok(WsConnection {
            db_name: db_name.into(),
            sock,
        })
    }

    pub(crate) fn parse_response(bytes: &[u8]) -> Result<ws::v2::ServerMessage, WsError> {
        let bytes = &*decompress_server_message(bytes)?;
        bsatn::from_slice(bytes).map_err(|source| WsError::DeserializeMessage { source })
    }

    pub(crate) fn encode_message(msg: ws::v2::ClientMessage) -> WebSocketMessage {
        WebSocketMessage::Binary(bsatn::to_vec(&msg).unwrap().into())
    }

    #[cfg(not(feature = "browser"))]
    async fn message_loop(
        mut self,
        incoming_messages: mpsc::UnboundedSender<Incoming>,
        outgoing_messages: mpsc::UnboundedReceiver<ws::v2::ClientMessage>,
        pings: PingDriver,
        mut ping_requests: PingRequests,
        extra_logging: Option<Arc<Mutex<File>>>,
    ) {
        let websocket_received = CLIENT_METRICS.websocket_received.with_label_values(&self.db_name);
        let websocket_received_msg_size = CLIENT_METRICS
            .websocket_received_msg_size
            .with_label_values(&self.db_name);
        let record_metrics = |msg_size: usize| {
            websocket_received.inc();
            websocket_received_msg_size.observe(msg_size as f64);
        };

        // There is a small but plausible chance that a client's socket will not
        // be notified that the remote end has closed the connection, e.g.
        // because of the remote machine being power cycled, or middleboxes
        // misbehaving.
        //
        // Unless the client uses dynamic subscriptions, it will only ever try
        // to read from the socket, and thus not notice the connection closure.
        //
        // For certain types of clients it is crucial to eventually time out
        // such connections, and attempt to reconnect. We don't, however, want
        // to flood the server with `Ping` frames unnecessarily.
        //
        // Instead, we:
        //
        // * Check every `IDLE_TIMEOUT` whether some data has arrived.
        //
        //   - If not, send a `Ping` frame.
        //
        // * Check after another `IDLE_TIMEOUT` whether data has arrived.
        //
        //   - If not, and we were expecting a `Pong` response, consider the
        //     connection bad and exit the loop, thereby closing the socket.
        //
        // Note that the server also initiates `Ping`s, currently at `2 * IDLE_TIMEOUT`.
        // If both ends cannot communicate, we assume the server has already
        // timed out the client, and so don't bother sending a `Close` frame.
        const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
        let mut idle_timeout_interval = tokio::time::interval_at(Instant::now() + IDLE_TIMEOUT, IDLE_TIMEOUT);

        let mut idle = true;
        let mut want_pong = false;

        // Periodic protocol-level `Ping` messages, which measure the network stats.
        // These are separate from the WebSocket `Ping` frames above:
        // native builds leave dead-connection detection to the idle timeout,
        // so unanswered protocol `Ping`s don't close the connection here.
        let mut ping_interval = pings.interval().map(|period| {
            let mut interval = tokio::time::interval_at(Instant::now() + period, period);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            interval
        });

        let mut outgoing_messages = Some(outgoing_messages);
        loop {
            tokio::select! {
                incoming = self.sock.try_next() => match incoming {
                    Err(tokio_tungstenite::tungstenite::error::Error::ConnectionClosed) | Ok(None) => {
                        log::info!("Connection closed");
                        break;
                    },

                    Err(e) => {
                        let error = WsError::Tungstenite { uri: http::Uri::default(), source: Arc::new(e) };
                        let _ = incoming_messages.unbounded_send(Err(error));
                        break;
                    },

                    Ok(Some(WebSocketMessage::Close(frame))) => {
                        if let Some(frame) = frame {
                            let _ = incoming_messages.unbounded_send(Err(WsError::Closed {
                                code: frame.code.into(), reason: frame.reason.to_string(),
                            }));
                        }
                        break;
                    },


                    Ok(Some(WebSocketMessage::Binary(bytes))) => {
                        // Timestamp the message before decoding it,
                        // so that client-side work doesn't inflate a Pong's round-trip time.
                        let received_at = network_stats::Instant::now();
                        idle = false;
                        record_metrics(bytes.len());
                        match Self::parse_response(&bytes) {
                            Err(e) => {
                                let _ = incoming_messages.unbounded_send(Err(e));
                                break;
                            },
                            // Pongs are consumed here, rather than queued behind other messages for the parse loop.
                            Ok(ws::v2::ServerMessage::Pong(pong)) => pings.on_pong(received_at, pong),
                            Ok(msg) => {
                                let first_ping = match msg {
                                    ws::v2::ServerMessage::InitialConnection(_) => pings.on_initial_connection(),
                                    _ => None,
                                };
                                maybe_log_error!(
                                    &extra_logging,
                                    "Error sending decoded message to incoming_messages queue",
                                    incoming_messages.unbounded_send(Ok(msg))
                                );
                                if let Some(ping) = first_ping
                                    && let Err(e) = self.sock.send(Self::encode_message(ping)).await
                                {
                                    debug_log(&extra_logging, |file| writeln!(file, "Error sending Ping message: {e:?}"));
                                    log::warn!("Error sending Ping message: {e:?}");
                                    break;
                                }
                            }
                        }
                    }

                    Ok(Some(WebSocketMessage::Ping(payload))) => {
                        log::trace!("received ping");
                        idle = false;
                        record_metrics(payload.len());
                        // No need to explicitly respond with a `Pong`,
                        // as tungstenite handles this automatically.
                        // See [https://github.com/snapview/tokio-tungstenite/issues/88].
                    },

                    Ok(Some(WebSocketMessage::Pong(payload))) => {
                        log::trace!("received pong");
                        idle = false;
                        want_pong = false;
                        record_metrics(payload.len());
                    },

                    Ok(Some(other)) => {
                        debug_log(&extra_logging, |file| writeln!(file, "Unexpeccted WebSocket message {other:?}"));
                        log::warn!("Unexpected WebSocket message {other:?}");
                        idle = false;
                        record_metrics(other.len());
                    },
                },

                _ = idle_timeout_interval.tick() => {
                    if mem::replace(&mut idle, true) {
                        if want_pong {
                            // Nothing received while we were waiting for a pong.
                            debug_log(&extra_logging, |file| writeln!(file, "Connection timed out"));
                            log::warn!("Connection timed out");
                            break;
                        }

                        log::trace!("sending client ping");
                        let ping = WebSocketMessage::Ping(Bytes::new());
                        if let Err(e) = self.sock.send(ping).await {
                            debug_log(&extra_logging, |file| writeln!(file, "Error sending ping: {e:?}"));
                            log::warn!("Error sending ping: {e:?}");
                            break;
                        }
                        want_pong = true;
                    }
                },

                // Each Ping goes out in its own WebSocket message,
                // stamped with its send time just before it's written to the socket.
                Some(ping) = async {
                    let ping_interval = ping_interval.as_mut()?;
                    ping_interval.tick().await;
                    pings.on_tick()
                } => {
                    if let Err(e) = self.sock.send(Self::encode_message(ping)).await {
                        debug_log(&extra_logging, |file| writeln!(file, "Error sending Ping message: {e:?}"));
                        log::warn!("Error sending Ping message: {e:?}");
                        break;
                    }
                },

                Some(request_id) = ping_requests.next() => {
                    if let Some(ping) = pings.on_request(request_id)
                        && let Err(e) = self.sock.send(Self::encode_message(ping)).await
                    {
                        debug_log(&extra_logging, |file| writeln!(file, "Error sending Ping message: {e:?}"));
                        log::warn!("Error sending Ping message: {e:?}");
                        break;
                    }
                },

                // this is stupid. we want to handle the channel close *once*, and then disable this branch
                Some(outgoing) = async { Some(outgoing_messages.as_mut()?.next().await) } => match outgoing {
                    Some(outgoing) => {
                        let msg = Self::encode_message(outgoing);
                        if let Err(e) = self.sock.send(msg).await {
                            debug_log(&extra_logging, |file| writeln!(file, "Error sending outgoing message: {e:?}"));
                            log::warn!("Error sending outgoing message: {e:?}");
                            break;
                        }
                    }
                    None => {
                        maybe_log_error!(&extra_logging, "Error sending close frame", SinkExt::close(&mut self.sock).await);
                        break;
                    }
                },
            }
        }
        pings.close();
    }

    #[cfg(not(feature = "browser"))]
    pub(crate) fn spawn_message_loop(
        self,
        runtime: &runtime::Handle,
        ping_config: PingConfig,
        extra_logging: Option<Arc<Mutex<File>>>,
    ) -> (
        JoinHandle<()>,
        mpsc::UnboundedReceiver<Incoming>,
        mpsc::UnboundedSender<ws::v2::ClientMessage>,
        PingHandle,
    ) {
        let (outgoing_send, outgoing_recv) = mpsc::unbounded();
        let (incoming_send, incoming_recv) = mpsc::unbounded();
        let (ping_handle, pings, ping_requests) = ping::new(ping_config);
        let handle =
            runtime.spawn(self.message_loop(incoming_send, outgoing_recv, pings, ping_requests, extra_logging));
        (handle, incoming_recv, outgoing_send, ping_handle)
    }

    #[cfg(feature = "browser")]
    pub(crate) fn spawn_message_loop(
        self,
        ping_config: PingConfig,
    ) -> (
        mpsc::UnboundedReceiver<Incoming>,
        mpsc::UnboundedSender<ws::v2::ClientMessage>,
        PingHandle,
    ) {
        let websocket_received = CLIENT_METRICS.websocket_received.with_label_values(&self.db_name);
        let websocket_received_msg_size = CLIENT_METRICS
            .websocket_received_msg_size
            .with_label_values(&self.db_name);
        let record_metrics = move |msg_size: usize| {
            websocket_received.inc();
            websocket_received_msg_size.observe(msg_size as f64);
        };

        let (outgoing_tx, outgoing_rx) = mpsc::unbounded::<ws::v2::ClientMessage>();
        let (incoming_tx, incoming_rx) = mpsc::unbounded::<Incoming>();
        let (ping_handle, pings, mut ping_requests) = ping::new(ping_config);

        let (mut ws_writer, ws_reader) = self.sock.split();

        wasm_bindgen_futures::spawn_local(async move {
            let mut incoming = ws_reader.fuse();
            let mut outgoing = outgoing_rx.fuse();
            // Periodic protocol-level Pings, which measure the network stats,
            // and detect a dead connection, since the browser's WebSocket can't.
            let mut ping_ticks = match pings.interval() {
                Some(period) => {
                    let millis = u32::try_from(period.as_millis()).unwrap_or(u32::MAX).max(1);
                    gloo_timers::future::IntervalStream::new(millis).boxed_local()
                }
                None => futures::stream::pending().boxed_local(),
            }
            .fuse();

            loop {
                futures::select! {
                    // 1) inbound WS frames
                    inbound = incoming.next() => match inbound {
                        Some(Err(tokio_tungstenite_wasm::Error::ConnectionClosed)) | None => {
                            gloo_console::log!("Connection closed");
                            break;
                        },

                        Some(Ok(WebSocketMessage::Binary(bytes))) => {
                            // Timestamp the message before decoding it,
                            // so that client-side work doesn't inflate a Pong's round-trip time.
                            let received_at = network_stats::Instant::now();
                            record_metrics(bytes.len());
                            // parse + forward into `incoming_tx`
                            match Self::parse_response(&bytes) {
                                // Pongs are consumed here, rather than queued behind other messages for the parse loop.
                                Ok(ws::v2::ServerMessage::Pong(pong)) => pings.on_pong(received_at, pong),
                                Ok(msg) => {
                                    let first_ping = match msg {
                                        ws::v2::ServerMessage::InitialConnection(_) => pings.on_initial_connection(),
                                        _ => None,
                                    };
                                    if let Err(_e) = incoming_tx.unbounded_send(Ok(msg)) {
                                        gloo_console::warn!("Incoming receiver dropped.");
                                        break;
                                    }
                                    if let Some(ping) = first_ping
                                        && let Err(e) = ws_writer.send(Self::encode_message(ping)).await
                                    {
                                        gloo_console::warn!("Error sending Ping message:", format!("{:?}", e));
                                        break;
                                    }
                                },
                                Err(e) => {
                                    let _ = incoming_tx.unbounded_send(Err(e));
                                    break;
                                },
                            }
                        },

                        Some(Ok(WebSocketMessage::Close(r))) => {
                            if let Some(ref frame) = r {
                                let _ = incoming_tx.unbounded_send(Err(WsError::Closed {
                                    code: frame.code.into(), reason: frame.reason.to_string(),
                                }));
                            }
                            let reason: String = if let Some(r) = r {
                                format!("{}:{:?}", r, r.code)
                            } else {String::default()};
                            gloo_console::warn!("Connection Closed.", reason);
                            let _ = ws_writer.close().await;
                            break;
                        },

                        Some(Err(e)) => {
                            gloo_console::warn!(
                                "Error reading message from read WebSocket stream: ",
                                format!("{:?}",e)
                            );
                            break;
                        },

                        Some(Ok(other)) => {
                            record_metrics(other.len());
                            gloo_console::warn!("Unexpected WebSocket message: ", format!("{:?}",other));
                        }
                    },

                    // 2) periodic Pings, each in its own WebSocket message
                    _ = ping_ticks.next() => {
                        if let Some(error) = pings.check_unresponsive() {
                            gloo_console::warn!(format!("{error}; closing the connection"));
                            let _ = incoming_tx.unbounded_send(Err(error));
                            let _ = ws_writer.close().await;
                            break;
                        }
                        if let Some(ping) = pings.on_tick()
                            && let Err(e) = ws_writer.send(Self::encode_message(ping)).await
                        {
                            gloo_console::warn!("Error sending Ping message:", format!("{:?}", e));
                            break;
                        }
                    },

                    // 3) on-demand Pings from `DbConnection::ping`
                    request_id = ping_requests.next() => {
                        if let Some(request_id) = request_id
                            && let Some(ping) = pings.on_request(request_id)
                            && let Err(e) = ws_writer.send(Self::encode_message(ping)).await
                        {
                            gloo_console::warn!("Error sending Ping message:", format!("{:?}", e));
                            break;
                        }
                    },

                    // 4) outbound messages
                    outbound = outgoing.next() => if let Some(client_msg) = outbound {
                        let raw = Self::encode_message(client_msg);
                        if let Err(e) = ws_writer.send(raw).await {
                            gloo_console::warn!("Error sending outgoing message:", format!("{:?}",e));
                            break;
                        }
                    } else {
                        // channel closed, so we're done  sending
                        if let Err(e) = ws_writer.close().await {
                            gloo_console::warn!("Error sending close frame:", format!("{:?}", e));
                        }
                        break;
                    },
                }
            }
            pings.close();
        });

        (incoming_rx, outgoing_tx, ping_handle)
    }
}
