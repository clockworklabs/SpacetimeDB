use crate::execution_context::WorkloadType;
use once_cell::sync::Lazy;
use prometheus::{GaugeVec, HistogramVec, IntCounterVec, IntGaugeVec};
use spacetimedb_lib::Identity;
use spacetimedb_metrics::metrics_group;
use spacetimedb_primitives::TableId;

pub mod data_size;
pub mod page_cache;

metrics_group!(
    #[non_exhaustive]
    pub struct DbMetrics {
        #[name = spacetime_num_table_rows]
        #[help = "The number of rows in a table"]
        #[labels(db: Identity, table_id: u32, table_name: str)]
        pub rdb_num_table_rows: IntGaugeVec,

        #[name = spacetime_num_rows_inserted_total]
        #[help = "The cumulative number of rows inserted into a table"]
        #[labels(txn_type: WorkloadType, db: Identity, reducer_or_query: str, table_id: u32, table_name: str)]
        pub rdb_num_rows_inserted: IntCounterVec,

        #[name = spacetime_num_index_rows_inserted_total]
        #[help = "The cumulative number of index entries inserted. Does not count schema changes."]
        #[labels(txn_type: WorkloadType, db: Identity, reducer_or_query: str, table_id: u32, table_name: str)]
        pub rdb_num_index_entries_inserted: IntCounterVec,

        #[name = spacetime_num_rows_deleted_total]
        #[help = "The cumulative number of rows deleted from a table"]
        #[labels(txn_type: WorkloadType, db: Identity, reducer_or_query: str, table_id: u32, table_name: str)]
        pub rdb_num_rows_deleted: IntCounterVec,

        #[name = spacetime_num_index_rows_deleted_total]
        #[help = "The cumulative number of index entries deleted. Does not count schema changes."]
        #[labels(txn_type: WorkloadType, db: Identity, reducer_or_query: str, table_id: u32, table_name: str)]
        pub rdb_num_index_entries_deleted: IntCounterVec,

        #[name = spacetime_num_rows_scanned_total]
        #[help = "The cumulative number of rows scanned from the database"]
        #[labels(txn_type: WorkloadType, db: Identity)]
        pub rdb_num_rows_scanned: IntCounterVec,

        #[name = spacetime_num_bytes_scanned_total]
        #[help = "The cumulative number of bytes scanned from the database"]
        #[labels(txn_type: WorkloadType, db: Identity)]
        pub rdb_num_bytes_scanned: IntCounterVec,

        #[name = spacetime_num_bytes_written_total]
        #[help = "The cumulative number of bytes written to the database"]
        #[labels(txn_type: WorkloadType, db: Identity)]
        pub rdb_num_bytes_written: IntCounterVec,

        #[name = spacetime_num_index_seeks_total]
        #[help = "The cumulative number of index seeks"]
        #[labels(txn_type: WorkloadType, db: Identity)]
        pub rdb_num_index_seeks: IntCounterVec,

        #[name = spacetime_num_txns_total]
        #[help = "The cumulative number of transactions, including both commits and rollbacks"]
        #[labels(txn_type: WorkloadType, db: Identity, reducer: str, committed: bool)]
        pub rdb_num_txns: IntCounterVec,

        #[name = spacetime_txn_elapsed_time_sec]
        #[help = "The total elapsed (wall) time of a transaction (in seconds)"]
        #[labels(txn_type: WorkloadType, db: Identity, reducer: str)]
        // Prometheus histograms have default buckets,
        // which broadly speaking,
        // are tailored to measure the response time of a network service.
        //
        // However we expect a different value distribution for OLTP workloads.
        // In particular the smallest bucket value is 5ms by default.
        // But we expect many transactions to be on the order of microseconds.
        #[buckets(10e-6, 50e-6, 100e-6, 500e-6, 0.001, 0.005, 0.01, 0.05, 0.1, 0.5, 1, 5, 10)]
        pub rdb_txn_elapsed_time_sec: HistogramVec,

        #[name = spacetime_txn_cpu_time_sec]
        #[help = "The time spent executing a transaction (in seconds), excluding time spent waiting to acquire database locks"]
        #[labels(txn_type: WorkloadType, db: Identity, reducer: str)]
        // Prometheus histograms have default buckets,
        // which broadly speaking,
        // are tailored to measure the response time of a network service.
        //
        // However we expect a different value distribution for OLTP workloads.
        // In particular the smallest bucket value is 5ms by default.
        // But we expect many transactions to be on the order of microseconds.
        #[buckets(10e-6, 50e-6, 100e-6, 500e-6, 0.001, 0.005, 0.01, 0.05, 0.1, 0.5, 1, 5, 10)]
        pub rdb_txn_cpu_time_sec: HistogramVec,

        #[name = spacetime_message_log_size_bytes]
        #[help = "For a given database, the number of bytes occupied by its message log"]
        #[labels(db: Identity)]
        pub message_log_size: IntGaugeVec,

        #[name = spacetime_message_log_size_blocks]
        #[help = "For a given database, the number of 512-byte blocks allocated by its message log"]
        #[labels(db: Identity)]
        pub message_log_blocks: IntGaugeVec,

        #[name = spacetime_module_log_file_size_bytes]
        #[help = "For a given module, the size of its log file (in bytes)"]
        #[labels(db: Identity)]
        pub module_log_file_size: IntGaugeVec,

        #[name = spacetime_table_size_bytes]
        #[help = "The number of bytes in a table with the precision of a page size"]
        #[labels(db: Identity, table_id: u32, table_name: str)]
        pub rdb_table_size: IntGaugeVec,

        #[name = reducer_wasmtime_fuel_used]
        #[help = "The total wasmtime fuel used"]
        #[labels(db: Identity, reducer: str)]
        pub reducer_wasmtime_fuel_used: IntCounterVec,

        #[name = reducer_wasm_time_usec]
        #[help = "The total runtime of reducer calls"]
        #[labels(db: Identity, reducer: str)]
        pub reducer_duration_usec: IntCounterVec,

        #[name = view_call_time_usec]
        #[help = "The duration of view function calls, not counting materialization"]
        #[labels(db: Identity, view: str)]
        pub view_call_duration_usec: IntCounterVec,

        #[name = view_total_time_usec]
        #[help = "The total duration of view computation"]
        #[labels(db: Identity, view: str)]
        pub view_total_duration_usec: IntCounterVec,

        #[name = view_calls]
        #[help = "The total number of view function calls"]
        #[labels(db: Identity, view: str)]
        pub view_calls: IntCounterVec,

        #[name = view_calls_triggered_by_reducer]
        #[help = "The total number of view calls triggered by a reducer"]
        #[labels(db: Identity, reducer: str)]
        pub view_calls_triggered_by_reducer: IntCounterVec,

        #[name = reducer_abi_time_usec]
        #[help = "The total time spent in reducer ABI calls"]
        #[labels(db: Identity, reducer: str)]
        pub reducer_abi_time_usec: IntCounterVec,

        #[name = spacetime_num_delta_queries_evaluated]
        #[help = "The total number of times we performed incremental evaluation of a query"]
        #[labels(db: Identity)]
        pub delta_queries_evaluated: IntCounterVec,

        #[name = spacetime_num_delta_queries_matched]
        #[help = "The total number of times incremental evaluation resulted in a subscription update"]
        #[labels(db: Identity)]
        pub delta_queries_matched: IntCounterVec,

        #[name = spacetime_num_duplicate_rows_evaluated]
        #[help = "The number of times we evaluate the same row in a subscription update"]
        #[labels(db: Identity)]
        pub duplicate_rows_evaluated: IntCounterVec,

        #[name = spacetime_num_duplicate_rows_sent]
        #[help = "The number of duplicate rows we send in a subscription update"]
        #[labels(db: Identity)]
        pub duplicate_rows_sent: IntCounterVec,

        #[name = spacetime_subscription_connections]
        #[help = "Number of connections with active subscriptions"]
        #[labels(database_identity: Identity)]
        pub subscription_connections: IntGaugeVec,

        #[name = spacetime_subscription_sets]
        #[help = "Number of different subscription sets"]
        #[labels(database_identity: Identity)]
        pub subscription_sets: IntGaugeVec,

        #[name = spacetime_query_subscriptions]
        #[help = "Total number of subscriptions across all clients and queries"]
        #[labels(database_identity: Identity)]
        pub total_query_subscriptions: IntGaugeVec,

        #[name = spacetime_legacy_subscriptions]
        #[help = "Number of subscriptions via the legacy api"]
        #[labels(database_identity: Identity)]
        pub num_legacy_subscriptions: IntGaugeVec,

        #[name = spacetime_subscription_compile_time_sec]
        #[help = "How much time (in seconds) do we spend compiling subscriptions"]
        #[labels(db: Identity, workload: WorkloadType)]
        pub subscription_compile_time: HistogramVec,

        #[name = spacetime_subscription_lock_num_waiters]
        #[help = "The number of clients waiting to acquire the subscription lock"]
        #[labels(db: Identity, workload: WorkloadType)]
        pub subscription_lock_waiters: IntGaugeVec,

        #[name = spacetime_subscription_lock_wait_time_sec]
        #[help = "How much time (in seconds) do we spend waiting to acquire the subscription lock"]
        #[labels(db: Identity, workload: WorkloadType)]
        pub subscription_lock_wait_time: HistogramVec,

        #[name = spacetime_num_queries_subscribed]
        #[help = "How many total queries make up each subscribe call"]
        #[labels(db: Identity)]
        pub num_queries_subscribed: IntCounterVec,

        #[name = spacetime_num_new_queries_subscribed]
        #[help = "How many new (uncached) queries are make up each subscribe call"]
        #[labels(db: Identity)]
        pub num_new_queries_subscribed: IntCounterVec,

        #[name = spacetime_num_queries_evaluated]
        #[help = "How many queries are evaluated in each subscribe and unsubscribe"]
        #[labels(db: Identity, workload: WorkloadType)]
        pub num_queries_evaluated: IntCounterVec,

        #[name = spacetime_procedure_http_request_size_bytes]
        #[help = "Size in bytes of HTTP requests performed by procedures running in databases.

An individual HTTP request's size in bytes is the sum of the sizes of the URI, header names, header values and body."]
        #[labels(db: Identity)]
        pub procedure_http_request_size_bytes: IntCounterVec,

        #[name = spacetime_procedure_http_response_size_bytes]
        #[help = "Size in bytes of HTTP responses to requests performed by procedures running in databases.

An individual HTTP response's size in bytes is the sum of the sizes of the header names, header values and body."]
        #[labels(db: Identity)]
        pub procedure_http_response_size_bytes: IntCounterVec,

        #[name = spacetime_http_response_size_bytes_total]
        #[help = "Total logical bytes sent in HTTP responses for routes scoped to a specific database.

An individual HTTP response's size in bytes is the sum of the sizes of the header names, header values and body."]
        #[labels(db: Identity)]
        pub http_response_size_bytes: IntCounterVec,

        #[name = spacetime_file_storage_download_bytes_total]
        #[help = "Total bytes of file contents sent by File Storage downloads.

Counts only the body bytes actually sent: a ranged download counts its range, and `HEAD` and `304 Not Modified` responses count nothing."]
        #[labels(db: Identity)]
        pub file_storage_download_bytes: IntCounterVec,

        #[name = spacetime_procedure_num_http_requests]
        #[help = "Number of HTTP requests performed by procedures running in databases.

Should be the sum of `spacetime_procedure_num_successful_http_requests`,
`spacetime_procedure_num_failed_http_requests`, `spacetime_procedure_num_timeout_http_requests`
and `spacetime_procedure_num_in_progress_http_requests`."]
        #[labels(db: Identity)]
        pub procedure_num_http_requests: IntCounterVec,

        #[name = spacetime_procedure_num_successful_http_requests]
        #[help = "Number of HTTP requests performed by procedures which terminate successfully, returning a response.

Each HTTP request performed by a database will be counted either here, in `spacetime_procedure_num_failed_http_requests`,
`spacetime_procedure_num_timeout_http_requests` or in `spacetime_procedure_num_in_progress_http_requests`."]
        #[labels(db: Identity)]
        pub procedure_num_successful_http_requests: IntCounterVec,

        #[name = spacetime_procedure_num_failed_http_requests]
        #[help = "Number of HTTP requests performed by procedures which fail for reasons other than a timeout.

Each HTTP request performed by a database will be counted either here, in `spacetime_procedure_num_successful_http_requests`,
`spacetime_procedure_num_timeout_http_requests` or in `spacetime_procedure_num_in_progress_http_requests`."]
        #[labels(db: Identity)]
        pub procedure_num_failed_http_requests: IntCounterVec,

        #[name = spacetime_procedure_num_timeout_http_requests]
        #[help = "Number of HTTP requests performed by procedures which fail due to a timeout.

Each HTTP request performed by a database will be counted either here, in `spacetime_procedure_num_successful_http_requests`,
`spacetime_procedure_num_failed_http_requests`, or in `spacetime_procedure_num_in_progress_http_requests`."]
        #[labels(db: Identity)]
        pub procedure_num_timeout_http_requests: IntCounterVec,

        #[name = spacetime_procedure_num_in_progress_http_requests]
        #[help = "Number of HTTP requests currently in progress within procedures.

Each HTTP request performed by a database will be counted either here, in `spacetime_procedure_num_successful_http_requests`,
`spacetime_procedure_num_failed_http_requests`, or in `spacetime_procedure_num_timeout_http_requests`."]
        #[labels(db: Identity)]
        pub procedure_num_in_progress_http_requests: IntGaugeVec,

        #[name = spacetime_page_cache_lookups_total]
        #[help = "Page/blob cache lookups by tier and whether the object was found."]
        #[labels(database_identity: Identity, replica_id: u64, object_type: str, tier: str, hit: bool)]
        pub page_cache_lookups: IntCounterVec,

        #[name = spacetime_page_fault_wait_seconds]
        #[help = "Page/blob fault time; empty source means no backing read returned data."]
        #[labels(database_identity: Identity, replica_id: u64, object_type: str, source: str, success: bool)]
        #[buckets(0.00001, 0.0001, 0.001, 0.005, 0.01, 0.05, 0.1, 0.5, 1.0, 5.0, 30.0)]
        pub page_cache_faults: HistogramVec,

        #[name = spacetime_page_faults_in_flight]
        #[help = "Page or blob load attempts currently in progress."]
        #[labels(database_identity: Identity, replica_id: u64)]
        pub page_cache_in_flight: IntGaugeVec,

        #[name = spacetime_page_cache_budget_usage_bytes]
        #[help = "Bytes charged to the cache budget, including reservations."]
        #[labels(database_identity: Identity, replica_id: u64, tier: str)]
        pub page_cache_budget_usage: GaugeVec,

        #[name = spacetime_page_cache_budget_limit_bytes]
        #[help = "Page/blob cache budget in bytes"]
        #[labels(database_identity: Identity, replica_id: u64, tier: str)]
        pub page_cache_budget_limit: GaugeVec,

        #[name = spacetime_page_cache_budget_rejections_total]
        #[help = "Failed reservations against the page cache budget, including retries that fail."]
        #[labels(database_identity: Identity, replica_id: u64, tier: str)]
        pub page_cache_rejections: IntCounterVec,

        #[name = spacetime_page_cache_eviction_duration_seconds]
        #[help = "Time spent attempting to evict cached objects."]
        #[labels(database_identity: Identity, replica_id: u64, direction: str)]
        #[buckets(0.00001, 0.0001, 0.001, 0.005, 0.01, 0.05, 0.1, 0.5, 1.0, 5.0, 30.0)]
        pub page_cache_eviction_time: HistogramVec,

        #[name = spacetime_page_cache_evicted_objects_total]
        #[help = "Objects successfully evicted from the source tier."]
        #[labels(database_identity: Identity, replica_id: u64, object_type: str, direction: str)]
        pub page_cache_evicted_objects: IntCounterVec,

        #[name = spacetime_page_cache_evicted_bytes_total]
        #[help = "Bytes successfully freed from the source tier."]
        #[labels(database_identity: Identity, replica_id: u64, object_type: str, direction: str)]
        pub page_cache_evicted_bytes: IntCounterVec,

        #[name = spacetime_page_cache_disk_io_duration_seconds]
        #[help = "Local-cache read, write, and hardlink durations, including failed operations."]
        #[labels(database_identity: Identity, replica_id: u64, operation: str)]
        #[buckets(0.00001, 0.0001, 0.001, 0.005, 0.01, 0.05, 0.1, 0.5, 1.0, 5.0, 30.0)]
        pub page_cache_disk_time: HistogramVec,

        #[name = spacetime_page_cache_disk_io_bytes_total]
        #[help = "Payload bytes successfully read or written by the local disk adapter."]
        #[labels(database_identity: Identity, replica_id: u64, operation: str)]
        pub page_cache_disk_bytes: IntCounterVec,

        #[name = spacetime_page_cache_disk_operations_total]
        #[help = "Disk cache operations, including failed calls."]
        #[labels(database_identity: Identity, replica_id: u64, operation: str)]
        pub page_cache_disk_operations: IntCounterVec,

        #[name = spacetime_page_cache_disk_failures_total]
        #[help = "Disk cache operations that failed."]
        #[labels(database_identity: Identity, replica_id: u64, operation: str)]
        pub page_cache_disk_failures: IntCounterVec,

        #[name = spacetime_page_cache_reclaimed_bytes_total]
        #[help = "Bytes freed from the disk budget by deleting orphaned objects from the disk cache."]
        #[labels(database_identity: Identity, replica_id: u64, object_type: str)]
        pub page_cache_reclaimed_bytes: IntCounterVec,

        #[name = spacetime_page_cache_reclaimed_objects_total]
        #[help = "Orphaned objects removed from the disk cache."]
        #[labels(database_identity: Identity, replica_id: u64, object_type: str)]
        pub page_cache_reclaimed_objects: IntCounterVec,

        #[name = spacetime_page_cache_reclamation_duration_seconds]
        #[help = "Time spent trying to delete orphaned objects from the disk cache."]
        #[labels(database_identity: Identity, replica_id: u64, outcome: str)]
        #[buckets(0.00001, 0.0001, 0.001, 0.005, 0.01, 0.05, 0.1, 0.5, 1.0, 5.0, 30.0)]
        pub page_cache_reclamation_time: HistogramVec,

        #[name = spacetime_page_cache_ensure_local_duration_seconds]
        #[help = "Time spent promoting objects from remote to local storage."]
        #[labels(database_identity: Identity, replica_id: u64, object_type: str, outcome: str)]
        #[buckets(0.00001, 0.0001, 0.001, 0.005, 0.01, 0.05, 0.1, 0.5, 1.0, 5.0, 30.0)]
        pub page_cache_ensure_local_time: HistogramVec,

        #[name = spacetime_page_cache_ensure_local_promoted_bytes_total]
        #[help = "Total number of bytes installed to disk from remote storage."]
        #[labels(database_identity: Identity, replica_id: u64, object_type: str)]
        pub page_cache_ensure_local_bytes: IntCounterVec,
    }
);

pub static DB_METRICS: Lazy<DbMetrics> = Lazy::new(DbMetrics::new);

/// Returns the number of committed rows in the table named by `table_name` and identified by `table_id` in the database `db_identity`.
pub fn table_num_rows(db_identity: Identity, table_id: TableId, table_name: &str) -> u64 {
    DB_METRICS
        .rdb_num_table_rows
        .with_label_values(&db_identity, &table_id.0, table_name)
        .get() as _
}
