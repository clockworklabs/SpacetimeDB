use crate::hash::Hash;
use crate::messages::control_db::HostType;
use crate::subscription::row_list_builder_pool::BsatnRowListBuilderPool;
use once_cell::sync::Lazy;
use prometheus::{GaugeVec, HistogramVec, IntCounterVec, IntGaugeVec};
use spacetimedb_datastore::execution_context::WorkloadType;
use spacetimedb_lib::Identity;
use spacetimedb_metrics::metrics_group;
use spacetimedb_sats::memory_usage::MemoryUsage;
use spacetimedb_table::page_pool::PagePool;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Once,
    },
    time::Duration,
};
use tokio::{spawn, time::sleep};

// Used as a metrics label value, so private billing code needs access to it.
pub use crate::host::v8::JsWorkerKind;

/// Causes for websocket client connection endings.
///
/// These values are metric labels, so changes may require changes to dashboards and alerting rules.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ClientDisconnectCause {
    /// The client sent a websocket close frame.
    ClientClose,
    /// The accepted client stopped sending data, including keepalive pongs, until the idle timeout elapsed.
    IdleTimeout,
    /// The accepted client sent messages faster than the server could process and filled its incoming queue.
    IncomingQueueFull,
    /// The accepted client could not receive server messages quickly enough and filled its outgoing queue.
    OutgoingQueueFull,
    /// The database module exited and the server closed the websocket.
    ModuleExited,
    /// The accepted client sent a syntactically or semantically invalid websocket request.
    ClientMessageError,
    /// The websocket receive stream returned an error.
    WebsocketReceiveError,
    /// The websocket receive stream reported that the connection was already closed.
    WebsocketReceiveConnectionClosed,
    /// The websocket receive stream was polled after it had already closed.
    WebsocketReceiveAlreadyClosed,
    /// The websocket receive stream returned an IO error.
    WebsocketReceiveIo,
    /// The websocket receive stream returned a TLS error.
    WebsocketReceiveTls,
    /// The websocket receive stream returned a capacity error.
    WebsocketReceiveCapacity,
    /// The websocket receive stream returned a protocol error.
    WebsocketReceiveProtocol,
    /// The websocket receive stream reported a full write buffer while receiving.
    WebsocketReceiveWriteBufferFull,
    /// The websocket receive stream returned a UTF-8 error.
    WebsocketReceiveUtf8,
    /// The websocket receive stream detected an attack attempt.
    WebsocketReceiveAttackAttempt,
    /// The websocket receive stream returned a URL error.
    WebsocketReceiveUrl,
    /// The websocket receive stream returned an HTTP error.
    WebsocketReceiveHttp,
    /// The websocket receive stream returned an HTTP format error.
    WebsocketReceiveHttpFormat,
    /// The server failed while sending or flushing websocket data.
    WebsocketSendError,
    /// The websocket receive stream ended without a more specific cause.
    WebsocketStreamEnded,
    /// A newer connection for the same client session superseded this one.
    ConnectionSuperseded,
    /// The accepted websocket actor ended without a more specific recorded cause.
    Unknown,
}

impl ClientDisconnectCause {
    pub const ALL: [Self; 23] = [
        Self::ClientClose,
        Self::IdleTimeout,
        Self::IncomingQueueFull,
        Self::OutgoingQueueFull,
        Self::ModuleExited,
        Self::ClientMessageError,
        Self::WebsocketReceiveError,
        Self::WebsocketReceiveConnectionClosed,
        Self::WebsocketReceiveAlreadyClosed,
        Self::WebsocketReceiveIo,
        Self::WebsocketReceiveTls,
        Self::WebsocketReceiveCapacity,
        Self::WebsocketReceiveProtocol,
        Self::WebsocketReceiveWriteBufferFull,
        Self::WebsocketReceiveUtf8,
        Self::WebsocketReceiveAttackAttempt,
        Self::WebsocketReceiveUrl,
        Self::WebsocketReceiveHttp,
        Self::WebsocketReceiveHttpFormat,
        Self::WebsocketSendError,
        Self::WebsocketStreamEnded,
        Self::ConnectionSuperseded,
        Self::Unknown,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ClientClose => "client_close",
            Self::IdleTimeout => "idle_timeout",
            Self::IncomingQueueFull => "incoming_queue_full",
            Self::OutgoingQueueFull => "outgoing_queue_full",
            Self::ModuleExited => "module_exited",
            Self::ClientMessageError => "client_message_error",
            Self::WebsocketReceiveError => "websocket_receive_error",
            Self::WebsocketReceiveConnectionClosed => "websocket_receive_connection_closed",
            Self::WebsocketReceiveAlreadyClosed => "websocket_receive_already_closed",
            Self::WebsocketReceiveIo => "websocket_receive_io",
            Self::WebsocketReceiveTls => "websocket_receive_tls",
            Self::WebsocketReceiveCapacity => "websocket_receive_capacity",
            Self::WebsocketReceiveProtocol => "websocket_receive_protocol",
            Self::WebsocketReceiveWriteBufferFull => "websocket_receive_write_buffer_full",
            Self::WebsocketReceiveUtf8 => "websocket_receive_utf8",
            Self::WebsocketReceiveAttackAttempt => "websocket_receive_attack_attempt",
            Self::WebsocketReceiveUrl => "websocket_receive_url",
            Self::WebsocketReceiveHttp => "websocket_receive_http",
            Self::WebsocketReceiveHttpFormat => "websocket_receive_http_format",
            Self::WebsocketSendError => "websocket_send_error",
            Self::WebsocketStreamEnded => "websocket_stream_ended",
            Self::ConnectionSuperseded => "connection_superseded",
            Self::Unknown => "unknown",
        }
    }
}

/// Causes for websocket client connection attempts rejected before being counted as connected.
///
/// These values are metric labels, so changes may require changes to dashboards and alerting rules.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ClientRejectCause {
    /// The subscribe request did not negotiate a supported websocket protocol.
    InvalidProtocol,
    /// SQL authorization failed after the request was associated with a database.
    AuthorizationFailed,
    /// The HTTP upgrade to a websocket failed after the request was associated with a database.
    WebsocketUpgradeError,
    /// The module's client-connected lifecycle reducer rejected the connection.
    ClientConnectedRejected,
    /// The module rejected the connection because the caller was out of energy.
    OutOfEnergy,
    /// The client-connected lifecycle reducer or module host failed while accepting the connection.
    ClientConnectedError,
    /// The client actor function failed before completing setup.
    ActorStartupFailure,
}

impl ClientRejectCause {
    pub const ALL: [Self; 7] = [
        Self::InvalidProtocol,
        Self::AuthorizationFailed,
        Self::WebsocketUpgradeError,
        Self::ClientConnectedRejected,
        Self::OutOfEnergy,
        Self::ClientConnectedError,
        Self::ActorStartupFailure,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidProtocol => "invalid_protocol",
            Self::AuthorizationFailed => "authorization_failed",
            Self::WebsocketUpgradeError => "websocket_upgrade_error",
            Self::ClientConnectedRejected => "client_connected_rejected",
            Self::OutOfEnergy => "out_of_energy",
            Self::ClientConnectedError => "client_connected_error",
            Self::ActorStartupFailure => "actor_startup_failure",
        }
    }
}

pub fn record_client_disconnect(database_identity: Identity, cause: ClientDisconnectCause) {
    WORKER_METRICS
        .ws_client_disconnections
        .with_label_values(&database_identity, cause.as_str())
        .inc();
}

pub fn record_client_rejection(database_identity: Identity, cause: ClientRejectCause) {
    WORKER_METRICS
        .ws_client_rejections
        .with_label_values(&database_identity, cause.as_str())
        .inc();
}

pub fn record_module_host_init_attempt(database_identity: Identity) {
    WORKER_METRICS
        .module_host_init_attempts
        .with_label_values(&database_identity)
        .inc();
}

/// Causes of module host initialization failure.
///
/// These values are metric labels, so changes may require changes to dashboards and alerting rules.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ModuleHostInitFailureCause {
    /// The module's init reducer ran out of energy.
    OutOfEnergy,
    /// Any failure not covered by a more specific cause.
    Other,
}

impl ModuleHostInitFailureCause {
    pub const ALL: [Self; 2] = [Self::OutOfEnergy, Self::Other];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OutOfEnergy => "out_of_energy",
            Self::Other => "other",
        }
    }
}

pub fn record_module_host_init_failure(database_identity: Identity, cause: ModuleHostInitFailureCause) {
    WORKER_METRICS
        .module_host_init_failures
        .with_label_values(&database_identity, cause.as_str())
        .inc();
}

pub fn record_module_host_unexpected_exit(database_identity: Identity) {
    WORKER_METRICS
        .module_host_unexpected_exits
        .with_label_values(&database_identity)
        .inc();
}

/// Records at most one disconnect cause for a single accepted websocket client.
#[derive(Clone, Debug)]
pub struct ClientDisconnectRecorder {
    database_identity: Identity,
    recorded: Arc<AtomicBool>,
}

impl ClientDisconnectRecorder {
    pub fn new(database_identity: Identity) -> Self {
        Self {
            database_identity,
            recorded: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn record(&self, cause: ClientDisconnectCause) -> bool {
        if self
            .recorded
            .compare_exchange(false, true, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            record_client_disconnect(self.database_identity, cause);
            true
        } else {
            false
        }
    }
}

metrics_group!(
    pub struct WorkerMetrics {
        #[name = spacetime_worker_connected_clients]
        #[help = "Number of clients connected to the worker."]
        #[labels(database_identity: Identity)]
        pub connected_clients: IntGaugeVec,

        #[name = spacetime_worker_ws_clients_spawned]
        #[help = "Number of new ws client connections spawned. Counted after any on_connect reducers are run."]
        #[labels(database_identity: Identity)]
        pub ws_clients_spawned: IntGaugeVec,

        #[name = spacetime_worker_ws_clients_aborted]
        #[help = "Number of ws client connections aborted by either the server or the client"]
        #[labels(database_identity: Identity)]
        pub ws_clients_aborted: IntGaugeVec,

        #[name = spacetime_worker_ws_clients_closed_connection]
        #[help = "Number of ws client connections closed by the client as opposed to being termiated by the server"]
        #[labels(database_identity: Identity)]
        pub ws_clients_closed_connection: IntGaugeVec,

        #[name = spacetime_worker_ws_clients_idle_timed_out_total]
        #[help = "The cumulative number of ws client connections disconnected after becoming idle"]
        #[labels(database_identity: Identity)]
        pub ws_clients_idle_timed_out: IntCounterVec,

        #[name = spacetime_worker_ws_clients_session_busy_total]
        #[help = "The cumulative number of ws connections refused because their session was still held by a connection being torn down"]
        #[labels(database_identity: Identity)]
        pub ws_clients_session_busy: IntCounterVec,

        // Compatibility counters above continue to be emitted for existing dashboards.
        // Accepted-client disconnection `cause` label values are:
        // client_close, idle_timeout, incoming_queue_full, outgoing_queue_full,
        // module_exited, client_message_error, websocket_receive_error,
        // websocket_receive_connection_closed, websocket_receive_already_closed,
        // websocket_receive_io, websocket_receive_tls, websocket_receive_capacity,
        // websocket_receive_protocol, websocket_receive_write_buffer_full,
        // websocket_receive_utf8, websocket_receive_attack_attempt,
        // websocket_receive_url, websocket_receive_http,
        // websocket_receive_http_format, websocket_send_error,
        // websocket_stream_ended, unknown.
        #[name = spacetime_worker_ws_client_disconnections_total]
        #[help = "The cumulative number of accepted websocket client disconnections by cause. Cause values are documented by ClientDisconnectCause::ALL."]
        #[labels(database_identity: Identity, cause: str)]
        pub ws_client_disconnections: IntCounterVec,

        // Pre-connected rejection `cause` label values are:
        // invalid_protocol, authorization_failed, websocket_upgrade_error,
        // client_connected_rejected, out_of_energy, client_connected_error,
        // actor_startup_failure.
        #[name = spacetime_worker_ws_client_rejections_total]
        #[help = "The cumulative number of websocket client attempts rejected before being counted as connected. Cause values are documented by ClientRejectCause::ALL."]
        #[labels(database_identity: Identity, cause: str)]
        pub ws_client_rejections: IntCounterVec,

        #[name = spacetime_websocket_requests_total]
        #[help = "The cumulative number of websocket request messages"]
        #[labels(database_identity: Identity, protocol: str)]
        pub websocket_requests: IntCounterVec,

        #[name = spacetime_websocket_request_msg_size]
        #[help = "The size of messages received on connected sessions"]
        #[labels(database_identity: Identity, protocol: str)]
        pub websocket_request_msg_size: HistogramVec,

        #[name = jemalloc_active_bytes]
        #[help = "Number of bytes in jemallocs heap"]
        #[labels(node_id: str)]
        pub jemalloc_active_bytes: IntGaugeVec,

        #[name = jemalloc_allocated_bytes]
        #[help = "Number of bytes in use by the application"]
        #[labels(node_id: str)]
        pub jemalloc_allocated_bytes: IntGaugeVec,

        #[name = jemalloc_resident_bytes]
        #[help = "Total memory used by jemalloc"]
        #[labels(node_id: str)]
        pub jemalloc_resident_bytes: IntGaugeVec,

        #[name = spacetime_process_rss_anon_bytes]
        #[help = "Resident anonymous memory of the process (RssAnon in /proc/self/status); Linux only"]
        #[labels(node_id: str)]
        pub process_rss_anon_bytes: IntGaugeVec,

        #[name = spacetime_process_rss_file_bytes]
        #[help = "Resident file-backed memory of the process (RssFile in /proc/self/status); Linux only"]
        #[labels(node_id: str)]
        pub process_rss_file_bytes: IntGaugeVec,

        #[name = spacetime_process_rss_shmem_bytes]
        #[help = "Resident shared memory of the process (RssShmem in /proc/self/status); Linux only"]
        #[labels(node_id: str)]
        pub process_rss_shmem_bytes: IntGaugeVec,

        #[name = glibc_malloc_allocated_bytes]
        #[help = "Bytes in use from glibc malloc, which serves C/C++ code such as V8 and which jemalloc does not see; Linux with glibc only"]
        #[labels(node_id: str)]
        pub glibc_malloc_allocated_bytes: IntGaugeVec,

        #[name = glibc_malloc_system_bytes]
        #[help = "Bytes glibc malloc has obtained from the OS, including free space it has not returned; Linux with glibc only"]
        #[labels(node_id: str)]
        pub glibc_malloc_system_bytes: IntGaugeVec,

        #[name = glibc_mallinfo_duration_seconds]
        #[help = "How long the last glibc mallinfo2 call took; it walks every free list while holding each arena's lock; Linux with glibc only"]
        #[labels(node_id: str)]
        pub glibc_mallinfo_duration_seconds: GaugeVec,

        #[name = page_pool_resident_bytes]
        #[help = "Total memory used by the page pool"]
        #[labels(node_id: str)]
        pub page_pool_resident_bytes: IntGaugeVec,

        #[name = page_pool_dropped_pages]
        #[help = "Total number of pages dropped by the page pool"]
        #[labels(node_id: str)]
        pub page_pool_dropped_pages: IntGaugeVec,

        #[name = page_pool_new_pages_allocated]
        #[help = "Total number of fresh pages allocated by the page pool"]
        #[labels(node_id: str)]
        pub page_pool_new_pages_allocated: IntGaugeVec,

        #[name = page_pool_pages_reused]
        #[help = "Total number of pages reused by the page pool"]
        #[labels(node_id: str)]
        pub page_pool_pages_reused: IntGaugeVec,

        #[name = page_pool_pages_returned]
        #[help = "Total number of pages returned to the page pool"]
        #[labels(node_id: str)]
        pub page_pool_pages_returned: IntGaugeVec,

        #[name = bsatn_rlb_pool_resident_bytes]
        #[help = "Total memory used by the `BsatnRowListBuilderPool`"]
        #[labels(node_id: str)]
        pub bsatn_rlb_pool_resident_bytes: IntGaugeVec,

        #[name = bsatn_rlb_pool_dropped]
        #[help = "Total number of buffers dropped by the `BsatnRowListBuilderPool`"]
        #[labels(node_id: str)]
        pub bsatn_rlb_pool_dropped: IntGaugeVec,

        #[name = bsatn_rlb_pool_oversized_dropped]
        #[help = "Total number of buffers dropped by the `BsatnRowListBuilderPool` for being above its 64 KiB buffer cap"]
        #[labels(node_id: str)]
        pub bsatn_rlb_pool_oversized_dropped: IntGaugeVec,

        #[name = bsatn_rlb_pool_new_allocated]
        #[help = "Total number of fresh buffers allocated by the `BsatnRowListBuilderPool`"]
        #[labels(node_id: str)]
        pub bsatn_rlb_pool_new_allocated: IntGaugeVec,

        #[name = bsatn_rlb_pool_reused]
        #[help = "Total number of buffers reused by the `BsatnRowListBuilderPool`"]
        #[labels(node_id: str)]
        pub bsatn_rlb_pool_reused: IntGaugeVec,

        #[name = bsatn_rlb_pool_returned]
        #[help = "Total number of buffers returned to the `BsatnRowListBuilderPool`"]
        #[labels(node_id: str)]
        pub bsatn_rlb_pool_returned: IntGaugeVec,

        #[name = tokio_num_workers]
        #[help = "Number of core tokio workers"]
        #[labels(node_id: str, rt_id: str)]
        pub tokio_num_workers: IntGaugeVec,

        #[name = tokio_num_blocking_threads]
        #[help = "Number of extra tokio threads for blocking tasks"]
        #[labels(node_id: str, rt_id: str)]
        pub tokio_num_blocking_threads: IntGaugeVec,

        #[name = tokio_num_idle_blocking_threads]
        #[help = "Number of tokio blocking threads that are idle"]
        #[labels(node_id: str, rt_id: str)]
        pub tokio_num_idle_blocking_threads: IntGaugeVec,

        #[name = tokio_num_alive_tasks]
        #[help = "Number of tokio tasks that are still alive"]
        #[labels(node_id: str, rt_id: str)]
        pub tokio_num_alive_tasks: IntGaugeVec,

        #[name = tokio_global_queue_depth]
        #[help = "Number of tasks in tokios global queue"]
        #[labels(node_id: str, rt_id: str)]
        pub tokio_global_queue_depth: IntGaugeVec,

        #[name = tokio_blocking_queue_depth]
        #[help = "Number of tasks in tokios blocking task queue"]
        #[labels(node_id: str, rt_id: str)]
        pub tokio_blocking_queue_depth: IntGaugeVec,

        #[name = tokio_spawned_tasks_count]
        #[help = "Number of tokio tasks spawned"]
        #[labels(node_id: str, rt_id: str)]
        pub tokio_spawned_tasks_count: IntCounterVec,

        #[name = tokio_remote_schedule_count]
        #[help = "Number of tasks spawned from outside the tokio runtime"]
        #[labels(node_id: str, rt_id: str)]
        pub tokio_remote_schedule_count: IntCounterVec,

        #[name = tokio_local_queue_depth_total]
        #[help = "Total size of all tokio workers local queues"]
        #[labels(node_id: str, rt_id: str)]
        pub tokio_local_queue_depth_total: IntGaugeVec,

        #[name = tokio_local_queue_depth_max]
        #[help = "Length of the longest tokio worker local queue"]
        #[labels(node_id: str, rt_id: str)]
        pub tokio_local_queue_depth_max: IntGaugeVec,

        #[name = tokio_local_queue_depth_min]
        #[help = "Length of the shortest tokio worker local queue"]
        #[labels(node_id: str, rt_id: str)]
        pub tokio_local_queue_depth_min: IntGaugeVec,

        #[name = tokio_steal_total]
        #[help = "Total number of tasks stolen from other workers"]
        #[labels(node_id: str, rt_id: str)]
        pub tokio_steal_total: IntCounterVec,

        #[name = tokio_steal_operations_total]
        #[help = "Total number of times a worker tried to steal a chunk of tasks"]
        #[labels(node_id: str, rt_id: str)]
        pub tokio_steal_operations_total: IntCounterVec,

        #[name = tokio_local_schedule_total]
        #[help = "Total number of tasks scheduled from worker threads"]
        #[labels(node_id: str, rt_id: str)]
        pub tokio_local_schedule_total: IntCounterVec,

        #[name = tokio_overflow_total]
        #[help = "Total number of times a tokio worker overflowed its local queue"]
        #[labels(node_id: str, rt_id: str)]
        pub tokio_overflow_total: IntCounterVec,

        #[name = tokio_busy_ratio_min]
        #[help = "Busy ratio of the least busy tokio worker"]
        #[labels(node_id: str, rt_id: str)]
        pub tokio_busy_ratio_min: GaugeVec,

        #[name = tokio_busy_ratio_max]
        #[help = "Busy ratio of the most busy tokio worker"]
        #[labels(node_id: str, rt_id: str)]
        pub tokio_busy_ratio_max: GaugeVec,

        #[name = tokio_busy_ratio_avg]
        #[help = "Avg busy ratio of tokio workers"]
        #[labels(node_id: str, rt_id: str)]
        pub tokio_busy_ratio_avg: GaugeVec,

        #[name = tokio_mean_polls_per_park]
        #[help = "Number of tasks polls divided by the times an idle worker was parked"]
        #[labels(node_id: str, rt_id: str)]
        pub tokio_mean_polls_per_park: GaugeVec,

        #[name = spacetime_websocket_sent_msg_size_bytes]
        #[help = "The size of websocket payloads sent to connected sessions"]
        #[labels(db: Identity)]
        // Prometheus histograms have default buckets,
        // which broadly speaking,
        // are tailored to measure the response time of a network service.
        //
        // Therefore we define specific buckets for this metric,
        // since it has a different unit and a different distribution.
        //
        // In particular incremental update payloads could be smaller than 1KB,
        // whereas initial subscription payloads could exceed 10MB.
        #[buckets(100, 500, 1e3, 10e3, 100e3, 500e3, 1e6, 5e6, 10e6, 25e6, 50e6, 75e6, 100e6, 500e6)]
        pub websocket_sent_msg_size: HistogramVec,

        #[name = spacetime_websocket_sent_num_rows]
        #[help = "The number of rows sent in websocket payloads"]
        #[labels(db: Identity)]
        // Prometheus histograms have default buckets,
        // which broadly speaking,
        // are tailored to measure the response time of a network service.
        //
        // Therefore we define specific buckets for this metric,
        // since it has a different unit and a different distribution.
        //
        // In particular incremental updates could have fewer than 10 rows,
        // whereas initial subscriptions could exceed 100K rows.
        #[buckets(5, 10, 50, 100, 500, 1e3, 5e3, 10e3, 50e3, 100e3, 250e3, 500e3, 750e3, 1e6, 5e6)]
        pub websocket_sent_num_rows: HistogramVec,

        #[name = spacetime_websocket_serialize_secs]
        #[help = "How long it took to serialize and maybe compress an outgoing websocket message"]
        #[labels(db: Identity)]
        #[buckets(0.001, 0.01, 0.05, 0.1, 0.25, 0.5, 1.0)]
        pub websocket_serialize_secs: HistogramVec,

        #[name = spacetime_websocket_pong_rtt_secs]
        #[help = "Time from writing a Ping frame to the socket until the client's Pong is processed"]
        #[labels(db: Identity)]
        #[buckets(0.005, 0.025, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0, 120.0)]
        pub websocket_pong_rtt: HistogramVec,

        #[name = spacetime_worker_instance_operation_queue_length]
        #[help = "Length of the wait queue for access to a module instance."]
        #[labels(database_identity: Identity)]
        pub instance_queue_length: IntGaugeVec,

        #[name = spacetime_worker_instance_operation_queue_length_histogram]
        #[help = "Length of the wait queue for access to a module instance."]
        #[labels(database_identity: Identity)]
        // Prometheus histograms have default buckets,
        // which broadly speaking,
        // are tailored to measure the response time of a network service.
        // Hence we need to define specific buckets for queue length.
        #[buckets(0, 1, 2, 5, 10, 25, 50, 75, 100, 200, 300, 400, 500, 1000)]
        pub instance_queue_length_histogram: HistogramVec,

        #[name = spacetime_module_instances]
        #[help = "Current number of live module instances (WASM or V8) for this database"]
        #[labels(database_identity: Identity, module_type: HostType)]
        pub module_instances: IntGaugeVec,

        #[name = spacetime_module_host_init_attempts_total]
        #[help = "The cumulative number of module host initialization attempts"]
        #[labels(database_identity: Identity)]
        pub module_host_init_attempts: IntCounterVec,

        #[name = spacetime_module_host_init_failures_total]
        #[help = "The cumulative number of failed module host initialization attempts"]
        #[labels(database_identity: Identity, cause: str)]
        pub module_host_init_failures: IntCounterVec,

        #[name = spacetime_module_host_unexpected_exits_total]
        #[help = "The cumulative number of unexpected module host exits"]
        #[labels(database_identity: Identity)]
        pub module_host_unexpected_exits: IntCounterVec,

        #[name = spacetime_reducer_wait_time_sec]
        #[help = "The amount of time (in seconds) a reducer spends in the queue waiting to run"]
        #[labels(db: Identity, reducer: str)]
        // Prometheus histograms have default buckets,
        // which broadly speaking,
        // are tailored to measure the response time of a network service.
        //
        // However we expect a different value distribution for this metric.
        // In particular the smallest bucket value is 5ms by default.
        // But we expect many wait times to be on the order of microseconds.
        #[buckets(100e-6, 500e-6, 0.001, 0.005, 0.01, 0.05, 0.1, 0.5, 1, 5, 10)]
        pub reducer_wait_time: HistogramVec,

        #[name = spacetime_scheduled_function_delay_seconds]
        #[help = "The amount of time (in seconds) between when a scheduled function was due and when the scheduler began invoking it"]
        #[labels(db: Identity, function: str)]
        #[buckets(0.001, 0.005, 0.01, 0.05, 0.1, 0.5, 1, 5, 10, 30, 60, 300)]
        pub scheduled_function_delay: HistogramVec,

        #[name = spacetime_scheduler_active_scheduled_functions]
        #[help = "The number of scheduled functions dispatched by the scheduler and not yet completed"]
        #[labels(db: Identity)]
        pub scheduler_active_scheduled_functions: IntGaugeVec,

        #[name = spacetime_idc_in_flight_messages]
        #[help = "Messages admitted by IDC actors that have not finished delivery, callback, and cleanup"]
        #[labels(database_identity: Identity)]
        pub idc_in_flight_messages: IntGaugeVec,

        #[name = spacetime_idc_in_flight_bytes]
        #[help = "Estimated retained IDC message bytes: outbox heap, encoded arguments, and completed response bodies; excludes transient HTTP and callback buffers"]
        #[labels(database_identity: Identity)]
        pub idc_in_flight_bytes: IntGaugeVec,

        #[name = spacetime_idc_notification_queue_depth]
        #[help = "Insert notifications waiting in IDC actor channels"]
        #[labels(database_identity: Identity)]
        pub idc_notification_queue_depth: IntGaugeVec,

        #[name = spacetime_idc_delivery_attempts_total]
        #[help = "IDC delivery attempts, including retries"]
        #[labels(database_identity: Identity, table_name: str)]
        pub idc_delivery_attempts: IntCounterVec,

        #[name = spacetime_idc_delivery_failures_total]
        #[help = "IDC attempts that failed to obtain and store a receiver result; excludes terminal reducer errors"]
        #[labels(database_identity: Identity, table_name: str)]
        pub idc_delivery_failures: IntCounterVec,

        #[name = spacetime_idc_delivery_duration_seconds]
        #[help = "Time spent obtaining and storing an IDC receiver result, in seconds"]
        #[labels(database_identity: Identity, table_name: str)]
        pub idc_delivery_duration_seconds: HistogramVec,

        #[name = spacetime_idc_retries_total]
        #[help = "IDC retries scheduled after an unsuccessful delivery, callback, or cleanup attempt"]
        #[labels(database_identity: Identity, table_name: str)]
        pub idc_retries: IntCounterVec,

        #[name = spacetime_idc_callback_failures_total]
        #[help = "IDC callbacks that failed preparation or execution"]
        #[labels(database_identity: Identity, table_name: str)]
        pub idc_callback_failures: IntCounterVec,

        #[name = spacetime_idc_actor_errors_total]
        #[help = "IDC actors that failed startup or exited with an error"]
        #[labels(database_identity: Identity)]
        pub idc_actor_errors: IntCounterVec,

        #[name = spacetime_worker_wasm_instance_errors_total]
        #[help = "The number of fatal WASM instance errors, such as reducer panics."]
        #[labels(database_identity: Identity, module_hash: Hash, reducer_symbol: str)]
        pub wasm_instance_errors: IntCounterVec,

        #[name = spacetime_worker_sender_errors_total]
        #[help = "The number of sender errors returned from reducers."]
        #[labels(database_identity: Identity, module_hash: Hash, reducer_symbol: str)]
        pub sender_errors: IntCounterVec,

        #[name = spacetime_worker_wasm_memory_bytes]
        #[help = "The total number of bytes of linear memory allocated by all of the database's WASM module instances"]
        #[labels(database_identity: Identity)]
        pub wasm_memory_bytes: IntGaugeVec,

        #[name = spacetime_worker_v8_total_heap_size_bytes]
        #[help = "The total size of the V8 heap for a database's JS workers"]
        #[labels(database_identity: Identity, worker_kind: JsWorkerKind)]
        pub v8_total_heap_size_bytes: IntGaugeVec,

        #[name = spacetime_worker_v8_total_physical_size_bytes]
        #[help = "The total committed physical V8 heap memory for a database's JS workers"]
        #[labels(database_identity: Identity, worker_kind: JsWorkerKind)]
        pub v8_total_physical_size_bytes: IntGaugeVec,

        #[name = spacetime_worker_v8_used_global_handles_size_bytes]
        #[help = "The used size of V8 global handles for a database's JS workers"]
        #[labels(database_identity: Identity, worker_kind: JsWorkerKind)]
        pub v8_used_global_handles_size_bytes: IntGaugeVec,

        #[name = spacetime_worker_v8_used_heap_size_bytes]
        #[help = "The live V8 heap size for a database's JS workers"]
        #[labels(database_identity: Identity, worker_kind: JsWorkerKind)]
        pub v8_used_heap_size_bytes: IntGaugeVec,

        #[name = spacetime_worker_v8_heap_size_limit_bytes]
        #[help = "The V8 heap size limit for a database's JS workers"]
        #[labels(database_identity: Identity, worker_kind: JsWorkerKind)]
        pub v8_heap_size_limit_bytes: IntGaugeVec,

        #[name = spacetime_worker_v8_heap_limit_hit]
        #[help = "The number of times the V8 heap size limit for a has been hit"]
        #[labels(database_identity: Identity)]
        pub v8_heap_limit_hit: IntCounterVec,

        #[name = spacetime_worker_v8_external_memory_bytes]
        #[help = "The external memory tracked by V8 for a database's JS workers"]
        #[labels(database_identity: Identity, worker_kind: JsWorkerKind)]
        pub v8_external_memory_bytes: IntGaugeVec,

        #[name = spacetime_worker_v8_malloced_memory_bytes]
        #[help = "Memory V8 has allocated with malloc for a database's JS workers (compiler and parser zones, string table); not part of the V8 heap or jemalloc"]
        #[labels(database_identity: Identity, worker_kind: JsWorkerKind)]
        pub v8_malloced_memory_bytes: IntGaugeVec,

        #[name = spacetime_worker_v8_peak_malloced_memory_bytes]
        #[help = "Sum over a database's live JS isolates of each isolate's peak V8 zone malloc usage"]
        #[labels(database_identity: Identity, worker_kind: JsWorkerKind)]
        pub v8_peak_malloced_memory_bytes: IntGaugeVec,

        #[name = spacetime_worker_v8_native_contexts]
        #[help = "The number of native V8 contexts for a database's JS workers"]
        #[labels(database_identity: Identity, worker_kind: JsWorkerKind)]
        pub v8_native_contexts: IntGaugeVec,

        #[name = spacetime_worker_v8_detached_contexts]
        #[help = "The number of detached V8 contexts for a database's JS workers"]
        #[labels(database_identity: Identity, worker_kind: JsWorkerKind)]
        pub v8_detached_contexts: IntGaugeVec,

        #[name = spacetime_worker_v8_request_queue_length]
        #[help = "The number of requests waiting in a database's tracked JS worker request queue"]
        #[labels(database_identity: Identity)]
        pub v8_request_queue_length: IntGaugeVec,

        #[name = spacetime_active_queries]
        #[help = "The number of active subscription queries"]
        #[labels(database_identity: Identity)]
        pub subscription_queries: IntGaugeVec,

        #[name = spacetime_request_round_trip_time]
        #[help = "The total time it takes for request to complete"]
        #[labels(txn_type: WorkloadType, database_identity: Identity, reducer_symbol: str)]
        pub request_round_trip: HistogramVec,

        #[name = spacetime_reducer_plus_query_duration_sec]
        #[help = "The time spent executing a reducer (in seconds), plus the time spent evaluating its subscription queries"]
        #[labels(db: Identity, reducer: str)]
        pub reducer_plus_query_duration: HistogramVec,

        #[name = spacetime_subscription_send_queue_length]
        #[help = "The number of `ComputedQueries` waiting in the queue to be aggregated and broadcast by the `send_worker`"]
        #[labels(database_identity: Identity)]
        pub subscription_send_queue_length: IntGaugeVec,

        #[name = spacetime_total_incoming_queue_length]
        #[help = "The number of client -> server WebSocket messages waiting any client's incoming queue"]
        #[labels(db: Identity)]
        pub total_incoming_queue_length: IntGaugeVec,

        #[name = spacetime_total_outgoing_queue_length]
        #[help = "The number of server -> client WebSocket messages waiting in any client's outgoing queue"]
        #[labels(db: Identity)]
        pub total_outgoing_queue_length: IntGaugeVec,

        #[name = spacetime_client_outgoing_queue_disconnects_total]
        #[help = "The number of clients disconnected because their outgoing WebSocket message queue filled up"]
        #[labels(db: Identity)]
        pub client_outgoing_queue_disconnects: IntCounterVec,

        #[name = spacetime_module_create_instance_time_seconds]
        #[help = "Time taken to construct a WASM instance or V8 isolate to run module code"]
        #[labels(db: Identity, module_type: HostType)]
        // As of writing (pgoldman 2025-09-25), calls to `create_instance` are rare,
        // as they happen only when an instance traps (panics).
        // However, this is not once-per-process, unlike the above replay metrics.
        // I (pgoldman 2025-09-25) am not sure what range or distribution of values to expect,
        // so I'm making up some buckets based on what I imagine are the upper and lower bounds of plausibility.
        #[buckets(0.001, 0.005, 0.01, 0.05, 0.1, 0.5, 1, 5, 10, 50, 100)]
        pub module_create_instance_time_seconds: HistogramVec,

        #[name = spacetime_subscription_rows_examined]
        #[help = "Distribution of rows examined per subscription query"]
        #[labels(db: Identity, scan_type: str, table: str, unindexed_columns: str)]
        #[buckets(100, 500, 1000, 5000, 10000, 50000, 100000, 500000, 1000000)]
        pub subscription_rows_examined: HistogramVec,

        #[name = spacetime_subscription_query_execution_time_micros]
        #[help = "Time taken to execute and fetch records for an initial subscription query (in microseconds)"]
        #[labels(db: Identity, scan_type: str, table: str, unindexed_columns: str)]
        #[buckets(100, 500, 1000, 5000, 10000, 50000, 100000, 500000, 1000000, 5000000, 10000000)]
        pub subscription_query_execution_time_micros: HistogramVec,

        #[name = spacetime_subscription_queries_total]
        #[help = "Total number of subscription queries by scan strategy"]
        #[labels(db: Identity, scan_type: str, table: str, unindexed_columns: str)]
        pub subscription_queries_total: IntCounterVec,
    }
);

pub static WORKER_METRICS: Lazy<WorkerMetrics> = Lazy::new(WorkerMetrics::new);

#[cfg(not(target_env = "msvc"))]
use tikv_jemalloc_ctl::{epoch, stats};

#[cfg(not(target_env = "msvc"))]
static SPAWN_JEMALLOC_GUARD: Once = Once::new();
pub fn spawn_jemalloc_stats(_node_id: String) {
    #[cfg(not(target_env = "msvc"))]
    SPAWN_JEMALLOC_GUARD.call_once(|| {
        // Also report process-wide memory, so it can be compared against jemalloc.
        #[cfg(target_os = "linux")]
        process_memory::spawn_sampler(_node_id.clone());

        spawn(async move {
            let allocated_bytes = WORKER_METRICS.jemalloc_allocated_bytes.with_label_values(&_node_id);
            let resident_bytes = WORKER_METRICS.jemalloc_resident_bytes.with_label_values(&_node_id);
            let active_bytes = WORKER_METRICS.jemalloc_active_bytes.with_label_values(&_node_id);

            let e = epoch::mib().unwrap();
            loop {
                e.advance().unwrap();

                let allocated = stats::allocated::read().unwrap();
                let resident = stats::resident::read().unwrap();
                let active = stats::active::read().unwrap();

                allocated_bytes.set(allocated as i64);
                resident_bytes.set(resident as i64);
                active_bytes.set(active as i64);

                sleep(Duration::from_secs(10)).await;
            }
        });
    });
}

/// Process-wide memory stats that jemalloc can't see.
///
/// jemalloc only serves Rust allocations.
/// C/C++ code (notably V8) allocates through glibc malloc,
/// and wasmtime maps linear memory, code and stacks directly with `mmap`.
/// Comparing RSS against jemalloc and glibc shows how much memory is outside both allocators.
#[cfg(target_os = "linux")]
mod process_memory {
    use super::WORKER_METRICS;
    use prometheus::IntGauge;
    use std::time::Duration;

    /// How often to sample.
    ///
    /// `mallinfo2` takes time proportional to the number of free chunks glibc holds,
    /// and blocks allocations in each arena while it walks it.
    /// On a heavily fragmented heap that can be hundreds of milliseconds,
    /// so sample rarely; this metric is for spotting slow growth.
    const INTERVAL: Duration = Duration::from_secs(60);

    /// Samples on a dedicated thread rather than a tokio task,
    /// so a slow `mallinfo2` can't stall an async worker.
    pub(super) fn spawn_sampler(node_id: String) {
        let spawned = std::thread::Builder::new()
            .name("proc-mem-stats".into())
            .spawn(move || {
                let gauges = Gauges::new(&node_id);
                loop {
                    gauges.record();
                    std::thread::sleep(INTERVAL);
                }
            });
        if let Err(e) = spawned {
            log::warn!("failed to spawn process memory stats thread: {e}");
        }
    }

    struct Gauges {
        rss_anon: IntGauge,
        rss_file: IntGauge,
        rss_shmem: IntGauge,
        #[cfg(target_env = "gnu")]
        glibc_allocated: IntGauge,
        #[cfg(target_env = "gnu")]
        glibc_system: IntGauge,
        #[cfg(target_env = "gnu")]
        glibc_mallinfo_duration: prometheus::Gauge,
    }

    impl Gauges {
        fn new(node_id: &str) -> Self {
            Self {
                rss_anon: WORKER_METRICS.process_rss_anon_bytes.with_label_values(node_id),
                rss_file: WORKER_METRICS.process_rss_file_bytes.with_label_values(node_id),
                rss_shmem: WORKER_METRICS.process_rss_shmem_bytes.with_label_values(node_id),
                #[cfg(target_env = "gnu")]
                glibc_allocated: WORKER_METRICS.glibc_malloc_allocated_bytes.with_label_values(node_id),
                #[cfg(target_env = "gnu")]
                glibc_system: WORKER_METRICS.glibc_malloc_system_bytes.with_label_values(node_id),
                #[cfg(target_env = "gnu")]
                glibc_mallinfo_duration: WORKER_METRICS
                    .glibc_mallinfo_duration_seconds
                    .with_label_values(node_id),
            }
        }

        fn record(&self) {
            match std::fs::read_to_string("/proc/self/status") {
                Ok(status) => {
                    let rss = Rss::parse(&status);
                    self.rss_anon.set(rss.anon as i64);
                    self.rss_file.set(rss.file as i64);
                    self.rss_shmem.set(rss.shmem as i64);
                }
                Err(e) => log::warn!("failed to read /proc/self/status: {e}"),
            }

            #[cfg(target_env = "gnu")]
            {
                let start = std::time::Instant::now();
                // SAFETY: `mallinfo2` has no preconditions; it only reads allocator state.
                let info = unsafe { nix::libc::mallinfo2() };
                self.glibc_mallinfo_duration.set(start.elapsed().as_secs_f64());
                // `uordblks` and `arena` cover the malloc arenas,
                // `hblkhd` covers large chunks that glibc maps directly.
                self.glibc_allocated.set((info.uordblks + info.hblkhd) as i64);
                self.glibc_system.set((info.arena + info.hblkhd) as i64);
            }
        }
    }

    /// Resident memory breakdown from `/proc/self/status`, in bytes.
    #[derive(Debug, Default, PartialEq, Eq)]
    struct Rss {
        anon: u64,
        file: u64,
        shmem: u64,
    }

    impl Rss {
        fn parse(status: &str) -> Self {
            let mut rss = Self::default();
            for line in status.lines() {
                let Some((key, value)) = line.split_once(':') else {
                    continue;
                };
                let field = match key {
                    "RssAnon" => &mut rss.anon,
                    "RssFile" => &mut rss.file,
                    "RssShmem" => &mut rss.shmem,
                    _ => continue,
                };
                if let Some(kb) = value
                    .trim()
                    .strip_suffix("kB")
                    .and_then(|v| v.trim().parse::<u64>().ok())
                {
                    *field = kb * 1024;
                }
            }
            rss
        }
    }

    #[cfg(test)]
    mod tests {
        use super::Rss;

        #[test]
        fn parses_rss_fields() {
            let status = "Name:\tspacetimedb\nVmRSS:\t   12345 kB\nRssAnon:\t    1000 kB\nRssFile:\t     200 kB\nRssShmem:\t       3 kB\nThreads:\t42\n";
            assert_eq!(
                Rss::parse(status),
                Rss {
                    anon: 1000 * 1024,
                    file: 200 * 1024,
                    shmem: 3 * 1024,
                }
            );
        }

        #[test]
        fn reads_own_status() {
            let status = std::fs::read_to_string("/proc/self/status").unwrap();
            assert!(Rss::parse(&status).anon > 0);
        }
    }
}

static SPAWN_PAGE_POOL_GUARD: Once = Once::new();
pub fn spawn_page_pool_stats(node_id: String, page_pool: PagePool) {
    SPAWN_PAGE_POOL_GUARD.call_once(|| {
        spawn(async move {
            let resident_bytes = WORKER_METRICS.page_pool_resident_bytes.with_label_values(&node_id);
            let dropped_pages = WORKER_METRICS.page_pool_dropped_pages.with_label_values(&node_id);
            let new_pages = WORKER_METRICS.page_pool_new_pages_allocated.with_label_values(&node_id);
            let reused_pages = WORKER_METRICS.page_pool_pages_reused.with_label_values(&node_id);
            let returned_pages = WORKER_METRICS.page_pool_pages_returned.with_label_values(&node_id);

            loop {
                resident_bytes.set(page_pool.heap_usage() as i64);
                dropped_pages.set(page_pool.dropped_count() as i64);
                new_pages.set(page_pool.new_allocated_count() as i64);
                reused_pages.set(page_pool.reused_count() as i64);
                returned_pages.set(page_pool.returned_count() as i64);

                sleep(Duration::from_secs(10)).await;
            }
        });
    });
}

static SPAWN_BSATN_RLB_POOL_GUARD: Once = Once::new();
pub fn spawn_bsatn_rlb_pool_stats(node_id: String, pool: BsatnRowListBuilderPool) {
    SPAWN_BSATN_RLB_POOL_GUARD.call_once(|| {
        spawn(async move {
            let resident_bytes = WORKER_METRICS.bsatn_rlb_pool_resident_bytes.with_label_values(&node_id);
            let dropped_pages = WORKER_METRICS.bsatn_rlb_pool_dropped.with_label_values(&node_id);
            let oversized_dropped = WORKER_METRICS
                .bsatn_rlb_pool_oversized_dropped
                .with_label_values(&node_id);
            let new_pages = WORKER_METRICS.bsatn_rlb_pool_new_allocated.with_label_values(&node_id);
            let reused_pages = WORKER_METRICS.bsatn_rlb_pool_reused.with_label_values(&node_id);
            let returned_pages = WORKER_METRICS.bsatn_rlb_pool_returned.with_label_values(&node_id);

            loop {
                resident_bytes.set(pool.heap_usage() as i64);
                dropped_pages.set(pool.dropped_count() as i64);
                oversized_dropped.set(pool.oversized_dropped_count() as i64);
                new_pages.set(pool.new_allocated_count() as i64);
                reused_pages.set(pool.reused_count() as i64);
                returned_pages.set(pool.returned_count() as i64);

                sleep(Duration::from_secs(10)).await;
            }
        });
    });
}

// Some of these metrics could still be reported without these settings,
// but it is simpler to just skip all the tokio metrics if they aren't set.
#[cfg(not(all(target_has_atomic = "64", tokio_unstable)))]
pub fn spawn_tokio_stats(node_id: String, _: String, _: tokio::runtime::Handle) {
    log::info!("Skipping tokio metrics for {node_id}, as they are not enabled in this build.");
}

#[cfg(all(target_has_atomic = "64", tokio_unstable))]
pub fn spawn_tokio_stats(node_id: String, rt_id: String, rt: tokio::runtime::Handle) {
    use spacetimedb_data_structures::map::HashMap;
    use std::sync::{Arc, Mutex};

    // How frequently to update the tokio stats.
    const TOKIO_STATS_INTERVAL: Duration = Duration::from_secs(10);
    // Map of tokio runtimes to `Once` guards, so that only a single stats
    // task is spawned per runtime.
    static TOKIO_RUNTIMES: Lazy<Mutex<HashMap<tokio::runtime::Id, Arc<Once>>>> =
        Lazy::new(|| Mutex::new(HashMap::default()));

    let once_guard: Arc<Once> = {
        TOKIO_RUNTIMES
            .lock()
            .unwrap()
            .entry(rt.id())
            .or_insert_with(|| Arc::new(Once::new()))
            .clone()
    };
    once_guard.call_once(|| {
        spawn(async move {
            // Set up our metric handles, so we don't keep calling `with_label_values`.
            let num_worker_metric = WORKER_METRICS.tokio_num_workers.with_label_values(&node_id, &rt_id);
            let num_blocking_threads_metric = WORKER_METRICS
                .tokio_num_blocking_threads
                .with_label_values(&node_id, &rt_id);
            let num_alive_tasks_metric = WORKER_METRICS.tokio_num_alive_tasks.with_label_values(&node_id, &rt_id);
            let global_queue_depth_metric = WORKER_METRICS
                .tokio_global_queue_depth
                .with_label_values(&node_id, &rt_id);
            let num_idle_blocking_threads_metric = WORKER_METRICS
                .tokio_num_idle_blocking_threads
                .with_label_values(&node_id, &rt_id);
            let blocking_queue_depth_metric = WORKER_METRICS
                .tokio_blocking_queue_depth
                .with_label_values(&node_id, &rt_id);
            let spawned_tasks_count_metric = WORKER_METRICS
                .tokio_spawned_tasks_count
                .with_label_values(&node_id, &rt_id);
            let remote_schedule_count_metric = WORKER_METRICS
                .tokio_remote_schedule_count
                .with_label_values(&node_id, &rt_id);

            let local_queue_depth_total_metric = WORKER_METRICS
                .tokio_local_queue_depth_total
                .with_label_values(&node_id, &rt_id);
            let local_queue_depth_max_metric = WORKER_METRICS
                .tokio_local_queue_depth_max
                .with_label_values(&node_id, &rt_id);
            let local_queue_depth_min_metric = WORKER_METRICS
                .tokio_local_queue_depth_min
                .with_label_values(&node_id, &rt_id);
            let steal_total_metric = WORKER_METRICS.tokio_steal_total.with_label_values(&node_id, &rt_id);
            let steal_operations_total_metric = WORKER_METRICS
                .tokio_steal_operations_total
                .with_label_values(&node_id, &rt_id);
            let local_schedule_total_metric = WORKER_METRICS
                .tokio_local_schedule_total
                .with_label_values(&node_id, &rt_id);
            let overflow_total_metric = WORKER_METRICS.tokio_overflow_total.with_label_values(&node_id, &rt_id);
            let busy_ratio_min_metric = WORKER_METRICS.tokio_busy_ratio_min.with_label_values(&node_id, &rt_id);
            let busy_ratio_max_metric = WORKER_METRICS.tokio_busy_ratio_max.with_label_values(&node_id, &rt_id);
            let busy_ratio_avg_metric = WORKER_METRICS.tokio_busy_ratio_avg.with_label_values(&node_id, &rt_id);
            let mean_polls_per_park_metric = WORKER_METRICS
                .tokio_mean_polls_per_park
                .with_label_values(&node_id, &rt_id);

            // The tokio_metrics library gives us some helpers for aggregating per-worker metrics.
            let runtime_monitor = tokio_metrics::RuntimeMonitor::new(&rt);
            let mut intervals = runtime_monitor.intervals();
            loop {
                let metrics = rt.metrics();
                let interval_delta = intervals.next();

                num_worker_metric.set(metrics.num_workers() as i64);
                num_alive_tasks_metric.set(metrics.num_alive_tasks() as i64);
                global_queue_depth_metric.set(metrics.global_queue_depth() as i64);
                num_blocking_threads_metric.set(metrics.num_blocking_threads() as i64);
                num_idle_blocking_threads_metric.set(metrics.num_idle_blocking_threads() as i64);
                blocking_queue_depth_metric.set(metrics.blocking_queue_depth() as i64);

                // The spawned tasks count and remote schedule count are cumulative,
                // so we need to increment them by the difference from the last value.
                {
                    let current_count = metrics.spawned_tasks_count();
                    let previous_value = spawned_tasks_count_metric.get();
                    // The tokio metric should be monotonically increasing, but we are checking just in case.
                    if let Some(diff) = current_count.checked_sub(previous_value) {
                        spawned_tasks_count_metric.inc_by(diff);
                    }
                }
                {
                    let current_count = metrics.remote_schedule_count();
                    let previous_value = remote_schedule_count_metric.get();
                    // The tokio metric should be monotonically increasing, but we are checking just in case.
                    if let Some(diff) = current_count.checked_sub(previous_value) {
                        remote_schedule_count_metric.inc_by(diff);
                    }
                }

                if let Some(interval_delta) = interval_delta {
                    local_queue_depth_total_metric.set(interval_delta.total_local_queue_depth as i64);
                    local_queue_depth_max_metric.set(interval_delta.max_local_queue_depth as i64);
                    local_queue_depth_min_metric.set(interval_delta.min_local_queue_depth as i64);
                    steal_total_metric.inc_by(interval_delta.total_steal_count);
                    steal_operations_total_metric.inc_by(interval_delta.total_steal_operations);
                    local_schedule_total_metric.inc_by(interval_delta.total_local_schedule_count);
                    overflow_total_metric.inc_by(interval_delta.total_overflow_count);
                    mean_polls_per_park_metric.set(interval_delta.mean_polls_per_park());

                    // This is mostly to make sure we don't divide by zero, but we also want to skip the first interval if it is very short.
                    if interval_delta.elapsed.as_millis() > 100 {
                        busy_ratio_avg_metric.set(interval_delta.busy_ratio());
                        busy_ratio_min_metric.set(
                            interval_delta.min_busy_duration.as_nanos() as f64
                                / interval_delta.elapsed.as_nanos() as f64,
                        );
                        busy_ratio_max_metric.set(
                            interval_delta.max_busy_duration.as_nanos() as f64
                                / interval_delta.elapsed.as_nanos() as f64,
                        );
                    }
                }
                sleep(TOKIO_STATS_INTERVAL).await;
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn client_disconnect_cause_labels_are_unique() {
        let mut labels = HashSet::new();
        for cause in ClientDisconnectCause::ALL {
            assert!(labels.insert(cause.as_str()), "duplicate label for {cause:?}");
        }
    }

    #[test]
    fn client_reject_cause_labels_are_unique() {
        let mut labels = HashSet::new();
        for cause in ClientRejectCause::ALL {
            assert!(labels.insert(cause.as_str()), "duplicate label for {cause:?}");
        }
    }

    #[test]
    fn module_host_init_failure_cause_labels_are_unique() {
        let mut labels = HashSet::new();
        for cause in ModuleHostInitFailureCause::ALL {
            assert!(labels.insert(cause.as_str()), "duplicate label for {cause:?}");
        }
    }

    #[test]
    fn client_disconnect_recorder_records_only_first_cause() {
        let recorder = ClientDisconnectRecorder::new(Identity::ZERO);

        assert!(recorder.record(ClientDisconnectCause::ClientClose));
        assert!(!recorder.record(ClientDisconnectCause::Unknown));
    }
}
