use super::idc_actor::IdcActorSender;
use super::scheduler::{get_schedule_from_row, scheduled_row_hash, ScheduleError, Scheduler};
use crate::database_logger::{BacktraceFrame, BacktraceProvider, LogLevel, ModuleBacktrace, Record};
use crate::db::relational_db::{MutTx, RelationalDB};
use crate::error::{DBError, DatastoreError, IndexError, NodesError};
use crate::host::module_host::{
    DatabaseUpdate, EventStatus, ModuleEvent, ModuleFunctionCall, TRANSACTION_CONFIRMATION_TIMEOUT,
};
use crate::host::wasm_common::TimingSpan;
use crate::replica_context::ReplicaContext;
use crate::subscription::module_subscription_actor::{commit_and_broadcast_event, ModuleSubscriptions};
use crate::subscription::module_subscription_manager::{from_tx_offset, TransactionOffset};
use anyhow::Context as _;
use chrono::{DateTime, Utc};
use core::mem;
use futures::TryFutureExt;
use parking_lot::{Mutex, MutexGuard};
use smallvec::SmallVec;
use spacetimedb_client_api_messages::energy::FunctionBudget;
use spacetimedb_datastore::db_metrics::DB_METRICS;
use spacetimedb_datastore::execution_context::Workload;
use spacetimedb_datastore::locking_tx_datastore::state_view::StateView;
use spacetimedb_datastore::locking_tx_datastore::{FuncCallType, IndexScanPointOrRange, MutTxId};
use spacetimedb_datastore::system_tables::{is_module_restricted_index, is_module_restricted_table};
use spacetimedb_datastore::traits::IsolationLevel;
use spacetimedb_lib::{http as st_http, ConnectionId, Identity, Timestamp};
use spacetimedb_metrics::utils::IntGaugeExt;
use spacetimedb_primitives::{ColId, ColList, IndexId, TableId};
use spacetimedb_sats::{
    bsatn::{self, ToBsatn},
    buffer::CountWriter,
    AlgebraicValue, ProductValue,
};
use spacetimedb_schema::identifier::NamespacedIdentifier;
use spacetimedb_table::indexes::RowPointer;
use spacetimedb_table::table::RowRef;
use std::fmt::Display;
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::ops::DerefMut;
use std::sync::Arc;
use std::time::{Duration, Instant};
use std::vec::IntoIter;

pub struct InstanceEnv {
    pub replica_ctx: Arc<ReplicaContext>,
    pub scheduler: Scheduler,
    pub idc_sender: IdcActorSender,
    pub tx: TxSlot,
    /// The timestamp the current function began running.
    pub start_time: Timestamp,
    /// The instant the current function began running.
    pub start_instant: Instant,
    /// When the current transaction began: when a reducer began running, or when a procedure
    /// started the transaction.
    tx_start_time: Timestamp,
    /// The bytes of the files the current transaction has created.
    tx_created_file_bytes: u64,
    /// The type of the last, including current, function to be executed by this environment.
    pub func_type: FuncCallType,
    /// The name of the last, including current, function to be executed by this environment.
    pub func_name: Option<NamespacedIdentifier>,
    /// Bound by the host after validating this instance's module metadata.
    environment_module: Option<(spacetimedb_lib::Hash, Arc<spacetimedb_schema::def::ModuleDef>)>,
    environment_call_active: bool,
    /// Are we in an anonymous tx context?
    in_anon_tx: bool,
    /// A procedure's last known transaction offset.
    procedure_last_tx_offset: Option<TransactionOffset>,
    /// Whether this invocation must confirm transactions before returning to module code.
    pub procedure_confirmed_reads: bool,
}

/// `InstanceEnv` needs to be `Send` because it is created on the host thread
/// and moved to module threads for execution (see [`ModuleHost::with_instance`]).
///
/// `TxSlot` must be `None` whenever `InstanceEnv` is moved across threads, which is
/// not enforced at compile time but seems to be upheld in practice.
///
/// In the future, we may push to use `InstanceEnv` only within a module thread,
/// but this still helps prevent a set of bugs that occurred due to `MutTxId` being `Send`,
/// such as:
/// https://github.com/clockworklabs/SpacetimeDB/pull/3938 and
/// https://github.com/clockworklabs/SpacetimeDB/pull/3968.
/// `InstanceEnv` needs to be `Send` because it is created on the host thread
/// and moved to module threads for execution (see [`ModuleHost::with_instance`]).
///
/// `TxSlot` must be `None` whenever `InstanceEnv` is moved across threads, which is
/// not enforced at compile time but seems to be upheld in practice.
///
/// In the future, we may push to use `InstanceEnv` only within a module thread,
/// but this still helps prevent a set of bugs that occurred due to `MutTxId` being `Send`,
/// such as:
/// https://github.com/clockworklabs/SpacetimeDB/pull/3938 and
/// https://github.com/clockworklabs/SpacetimeDB/pull/3968.
///
/// # Safety
///
/// `InstanceEnv` doesn't auto-derive `Send` because it may hold a `MutTxId`,
/// which we've manually made `!Send` to preserve logical invariants.
/// As described above, sending an `InstanceEnv` while it holds a `MutTxId` will violate logical invariants,
/// but this is not a safety concern.
/// Transferring a `MutTxId` between threads will never cause Undefined Behavior,
/// though it is likely to lead to deadlocks.
unsafe impl Send for InstanceEnv {}

#[derive(Clone, Default)]
pub struct TxSlot {
    // Wrapped in Mutex for interior mutability.
    inner: Arc<Mutex<Option<MutTxId>>>,
}

/// The maximum number of chunks stored in a single [`ChunkPool`].
///
/// When returning a chunk to the pool via [`ChunkPool::put`],
/// if the pool contains more than [`MAX_CHUNKS_IN_POOL`] chunks,
/// the returned chunk will be freed rather than added to the pool.
///
/// This, together with [`MAX_CHUNK_SIZE_IN_BYTES`],
/// prevents the heap usage of a [`ChunkPool`] from growing without bound.
///
/// This number chosen completely arbitrarily by pgoldman 2025-04-10.
const MAX_CHUNKS_IN_POOL: usize = 32;

/// The maximum size of chunks which can be saved in a [`ChunkPool`].
///
/// When returning a chunk to the pool via [`ChunkPool::put`],
/// if the returned chunk is larger than [`MAX_CHUNK_SIZE_IN_BYTES`],
/// the returned chunk will be freed rather than added to the pool.
///
/// This, together with [`MAX_CHUNKS_IN_POOL`],
/// prevents the heap usage of a [`ChunkPool`] from growing without bound.
///
/// We switch to a new chunk when we pass ROW_ITER_CHUNK_SIZE, so this adds a buffer of 4x.
const MAX_CHUNK_SIZE_IN_BYTES: usize = spacetimedb_primitives::ROW_ITER_CHUNK_SIZE * 4;

/// A pool of available unused chunks.
///
/// The number of chunks stored in a `ChunkPool` is limited by [`MAX_CHUNKS_IN_POOL`],
/// and the size of each individual saved chunk is limited by [`MAX_CHUNK_SIZE_IN_BYTES`].
#[derive(Default)]
pub struct ChunkPool {
    free_chunks: Vec<Vec<u8>>,
}

impl ChunkPool {
    /// Takes an unused chunk from this pool
    /// or creates a new chunk if none are available.
    /// New chunks are not actually allocated,
    /// but will be, on first use.
    fn take(&mut self) -> Vec<u8> {
        self.free_chunks.pop().unwrap_or_default()
    }

    /// Return a chunk back to the pool, or frees it, as appropriate.
    ///
    /// `chunk` will be freed if either:
    ///
    /// - `self` already contains at least [`MAX_CHUNKS_IN_POOL`] chunks, or
    /// - `chunk.capacity()` is greater than [`MAX_CHUNK_SIZE_IN_BYTES`].
    ///
    /// These limits place an upper bound on the memory usage of a single [`ChunkPool`].
    pub fn put(&mut self, mut chunk: Vec<u8>) {
        if chunk.capacity() > MAX_CHUNK_SIZE_IN_BYTES {
            return;
        }
        if self.free_chunks.len() > MAX_CHUNKS_IN_POOL {
            return;
        }
        chunk.clear();
        self.free_chunks.push(chunk);
    }
}

/// Construct a new `ChunkedWriter` using [`Self::new`].
/// Do not impl `Default` for this struct or construct it manually;
/// it is important that all allocated chunks are taken from the [`ChunkPool`],
/// rather than directly from the global allocator.
struct ChunkedWriter {
    /// Chunks collected thus far.
    chunks: Vec<Vec<u8>>,
    /// Current in progress chunk that will be added to `chunks`.
    curr: Vec<u8>,
}

impl ChunkedWriter {
    /// Flushes the data collected in the current chunk
    /// if it's larger than our chunking threshold.
    fn flush(&mut self, pool: &mut ChunkPool) {
        if self.curr.len() > spacetimedb_primitives::ROW_ITER_CHUNK_SIZE {
            let curr = mem::replace(&mut self.curr, pool.take());
            self.chunks.push(curr);
        }
    }

    /// Creates a new `ChunkedWriter` with an empty chunk allocated from the pool.
    fn new(pool: &mut ChunkPool) -> Self {
        Self {
            chunks: Vec::new(),
            curr: pool.take(),
        }
    }

    /// Finalises the writer and returns all the chunks.
    fn into_chunks(mut self) -> Vec<Vec<u8>> {
        if !self.curr.is_empty() {
            self.chunks.push(self.curr);
        }
        self.chunks
    }

    pub fn collect_iter<T: ToBsatn>(
        pool: &mut ChunkPool,
        iter: impl Iterator<Item = Result<T, DatastoreError>>,
    ) -> Result<(Vec<Vec<u8>>, usize, usize), DatastoreError> {
        // Track the number of rows and the number of bytes scanned by the iterator.
        let mut rows_scanned = 0;
        let mut bytes_scanned = 0;

        let mut chunked_writer = Self::new(pool);
        // Consume the iterator, serializing each `item`,
        // while allowing a chunk to be created at boundaries.
        for item in iter {
            let item = item?;
            // Write the item directly to the BSATN `chunked_writer` buffer.
            item.to_bsatn_extend(&mut chunked_writer.curr).unwrap();
            // Flush at item boundaries.
            chunked_writer.flush(pool);
            // Update rows scanned.
            rows_scanned += 1;
        }

        let chunks = chunked_writer.into_chunks();

        // Update (BSATN) bytes scanned
        bytes_scanned += chunks.iter().map(|chunk| chunk.len()).sum::<usize>();

        Ok((chunks, rows_scanned, bytes_scanned))
    }
}

// Generic 'instance environment' delegated to from various host types.
impl InstanceEnv {
    pub fn new(replica_ctx: Arc<ReplicaContext>, scheduler: Scheduler, idc_sender: IdcActorSender) -> Self {
        Self {
            replica_ctx,
            scheduler,
            idc_sender,
            tx: TxSlot::default(),
            start_time: Timestamp::now(),
            tx_start_time: Timestamp::now(),
            tx_created_file_bytes: 0,
            start_instant: Instant::now(),
            // arbitrary - change if we need to recognize that an `InstanceEnv` has never
            // run a function
            func_type: FuncCallType::Reducer,
            func_name: None,
            environment_module: None,
            environment_call_active: false,
            in_anon_tx: false,
            procedure_last_tx_offset: None,
            procedure_confirmed_reads: true,
        }
    }

    /// Returns the database's identity.
    pub fn database_identity(&self) -> &Identity {
        &self.replica_ctx.database.database_identity
    }

    /// Signal to this `InstanceEnv` that a function call is beginning.
    pub fn start_funcall(&mut self, name: NamespacedIdentifier, ts: Timestamp, func_type: FuncCallType) {
        self.procedure_confirmed_reads = true;
        self.start_time = ts;
        self.tx_start_time = ts;
        self.tx_created_file_bytes = 0;
        self.start_instant = Instant::now();
        self.func_type = func_type;
        self.func_name = Some(name);
        self.environment_call_active = true;
    }

    /// Returns the name of the most recent reducer to be run in this environment,
    /// or `None` if no reducer is actively being invoked.
    pub fn log_record_function(&self) -> Option<&str> {
        self.func_name.as_deref()
    }

    pub(crate) fn bind_environment_module(
        &mut self,
        hash: spacetimedb_lib::Hash,
        def: Arc<spacetimedb_schema::def::ModuleDef>,
    ) {
        self.environment_module = Some((hash, def));
    }

    pub(crate) fn finish_funcall(&mut self) {
        self.environment_call_active = false;
    }

    /// Nested host-dispatched view refreshes must use the view's namespace,
    /// then restore the enclosing procedure's namespace and dependency tracking.
    pub(crate) fn swap_func_context(
        &mut self,
        name: Option<NamespacedIdentifier>,
        func_type: FuncCallType,
    ) -> (Option<NamespacedIdentifier>, FuncCallType) {
        (
            mem::replace(&mut self.func_name, name),
            mem::replace(&mut self.func_type, func_type),
        )
    }

    fn get_tx(&self) -> Result<impl DerefMut<Target = MutTxId> + '_, GetTxError> {
        self.tx.get()
    }

    /// True if `self` is holding an open transaction, or false if it is not.
    pub fn in_tx(&self) -> bool {
        self.get_tx().is_ok()
    }

    pub(crate) fn take_tx(&self) -> Result<MutTxId, GetTxError> {
        self.tx.take()
    }

    pub(crate) fn relational_db(&self) -> &Arc<RelationalDB> {
        self.replica_ctx.relational_db()
    }

    /// Read configuration using the schema of this exact module instance.
    /// Missing optional reads also register a view dependency on `st_env`.
    pub(crate) fn env_get(&self, key: &str) -> Result<Option<String>, NodesError> {
        use spacetimedb_datastore::system_tables::ST_ENV_ID;
        spacetimedb_lib::environment::validate_key(key).map_err(|_| NodesError::InvalidEnvironmentKey)?;
        if !self.environment_call_active || self.func_name.as_ref().is_none_or(|name| name.is_namespaced()) {
            return Err(DBError::Other(anyhow::anyhow!(
                "environment access requires a host-dispatched root module function"
            ))
            .into());
        }
        if let Ok(mut tx) = self.get_tx() {
            tx.record_table_scan(&self.func_type, ST_ENV_ID);
            return self.read_declared_environment(&*tx, key);
        }
        if !matches!(self.func_type, FuncCallType::Procedure) {
            return Err(NodesError::NotInTransaction);
        }
        self.relational_db()
            .with_read_only(Workload::Internal, |tx| self.read_declared_environment(tx, key))
    }

    fn read_declared_environment(&self, state: &impl StateView, key: &str) -> Result<Option<String>, NodesError> {
        use spacetimedb_datastore::system_tables::{StModuleFields, ST_MODULE_ID};
        let fail = |message| NodesError::from(DBError::Other(anyhow::anyhow!("{message}")));
        let (hash, module) = self
            .environment_module
            .as_ref()
            .ok_or_else(|| fail("environment schema is not available"))?;
        let declaration = module
            .environment()
            .get(key)
            .ok_or_else(|| fail("environment key is not declared"))?;
        // Check inside this same snapshot. A suspended old procedure must never
        // combine its declarations with values installed for a different module.
        let row = state
            .iter(ST_MODULE_ID)
            .map_err(DBError::from)?
            .next()
            .ok_or_else(|| fail("database program is not initialized"))?
            .map_err(DBError::from)?;
        let current_hash = spacetimedb_datastore::system_tables::read_hash_from_col(&row, StModuleFields::ProgramHash)
            .map_err(DBError::from)?;
        if current_hash != *hash {
            return Err(fail("module was replaced while this function was running"));
        }
        let value = crate::db::environment::get(state, key).map_err(|error| DBError::Other(error.into()))?;
        if value.is_none() && !declaration.optional {
            return Err(fail(
                "required environment value is missing from the published configuration",
            ));
        }
        Ok(value)
    }

    pub(crate) fn get_jwt_payload(&self, connection_id: ConnectionId) -> Result<Option<String>, NodesError> {
        let tx = &mut *self.get_tx()?;
        Ok(tx.get_jwt_payload(connection_id).map_err(DBError::from)?)
    }

    #[tracing::instrument(level = "trace", skip_all)]
    pub(crate) fn console_log(&self, level: LogLevel, record: &Record, bt: &dyn BacktraceProvider) {
        self.replica_ctx.logger.write(level, record, bt);
        log::trace!(
            "MOD({}): {}",
            self.replica_ctx.database_identity.to_abbreviated_hex(),
            record.message
        );
    }

    /// Logs a simple `message` at `level`.
    pub(crate) fn console_log_simple_message(&self, level: LogLevel, function: Option<&str>, message: &str) {
        /// A backtrace provider that provides nothing.
        struct Noop;
        impl BacktraceProvider for Noop {
            fn capture(&self) -> Box<dyn ModuleBacktrace> {
                Box::new(Noop)
            }
        }
        impl ModuleBacktrace for Noop {
            fn frames(&self) -> Vec<BacktraceFrame<'_>> {
                Vec::new()
            }
        }

        let record = Record {
            ts: Self::now_for_logging(),
            target: None,
            filename: None,
            line_number: None,
            function,
            message,
        };
        self.console_log(level, &record, &Noop);
    }

    /// End a console timer by logging the span at INFO level.
    pub(crate) fn console_timer_end(&self, span: &TimingSpan, function: Option<&str>) {
        let elapsed = span.start.elapsed();
        let message = format!("Timing span {:?}: {:?}", span.name, elapsed);

        self.console_log_simple_message(LogLevel::Info, function, &message);
    }

    /// Returns the current time suitable for logging.
    pub fn now_for_logging() -> DateTime<Utc> {
        // TODO: figure out whether to use walltime now or logical reducer now (env.reducer_start).
        chrono::Utc::now()
    }

    /// Project `cols` in `row_ref` encoded in BSATN to `buffer`
    /// and return the full length of the BSATN.
    ///
    /// Assumes that the full encoding of `cols` will fit in `buffer`.
    fn project_cols_bsatn(buffer: &mut [u8], cols: ColList, row_ref: &RowRef<'_>) -> usize {
        // We get back a col-list with the columns with generated values.
        // Write those back to `buffer` and then the encoded length to `row_len`.
        let (_, count) = CountWriter::run(buffer, |writer| {
            for col in cols.iter() {
                // Read the column value to AV and then serialize.
                let val = row_ref
                    .read_col::<AlgebraicValue>(col)
                    .expect("reading col as AV never panics");
                bsatn::to_writer(writer, &val).unwrap();
            }
        });
        count
    }

    /// Environment values are reachable only through their dedicated host interface.
    fn require_module_table(table_id: TableId) -> Result<(), NodesError> {
        if is_module_restricted_table(table_id) {
            Err(NodesError::TableNotFound)
        } else {
            Ok(())
        }
    }

    pub fn insert(&self, table_id: TableId, buffer: &mut [u8]) -> Result<usize, NodesError> {
        let stdb = self.relational_db();
        let tx = &mut *self.get_tx()?;
        Self::require_module_table(table_id)?;

        let (row_len, row_ptr, insert_flags) = stdb
            .insert(tx, table_id, buffer)
            .map(|(gen_cols, row_ref, insert_flags)| {
                let row_len = Self::project_cols_bsatn(buffer, gen_cols, &row_ref);
                (row_len, row_ref.pointer(), insert_flags)
            })
            .inspect_err(
                #[cold]
                #[inline(never)]
                |e| match e {
                    DBError::Datastore(DatastoreError::Index(IndexError::UniqueConstraintViolation(_))) => {}
                    _ => {
                        let res = stdb.table_name_from_id_mut(tx, table_id);
                        if let Ok(Some(table_name)) = res {
                            log::debug!("insert(table: {table_name}, table_id: {table_id}): {e}")
                        } else {
                            log::debug!("insert(table_id: {table_id}): {e}")
                        }
                    }
                },
            )?;

        if insert_flags.has_post_write_work() {
            if insert_flags.is_scheduler_table {
                self.schedule_row(stdb, tx, table_id, row_ptr)?;
            }
            if insert_flags.is_outbox_table {
                let msg = tx.record_outbox_insert(table_id, row_ptr).map_err(DBError::from)?;
                // The actor rechecks committed state, so a rolled-back insert is harmless.
                let _ = self.idc_sender.send(msg);
            }
        }

        // Note, we update the metric for bytes written after the insert.
        // This is to capture auto-inc columns.
        tx.metrics.bytes_written += buffer.len();

        Ok(row_len)
    }

    #[cold]
    #[inline(never)]
    fn schedule_row(
        &self,
        stdb: &RelationalDB,
        tx: &mut MutTx,
        table_id: TableId,
        row_ptr: RowPointer,
    ) -> Result<(), NodesError> {
        let function_name: Arc<str> = {
            let table = stdb.schema_for_table_mut(tx, table_id)?;
            let schedule = table
                .schedule
                .as_ref()
                .expect("schedule_row should only be called for scheduled tables");
            Arc::from(&schedule.function_name[..])
        };
        let (id_column, at_column) = stdb
            .table_scheduled_id_and_at(tx, table_id)?
            .expect("schedule_row should only be called when we know its a scheduler table");

        let row_ref = tx.get(table_id, row_ptr).map_err(DBError::from)?.unwrap();
        let (schedule_id, schedule_at) = get_schedule_from_row(&row_ref, id_column, at_column)
            // NOTE(centril): Should never happen,
            // as we successfully inserted and thus `ret` is verified against the table schema.
            .map_err(|e| NodesError::ScheduleError(ScheduleError::DecodingError(e)))?;
        let row_hash =
            scheduled_row_hash(&row_ref).map_err(|e| NodesError::ScheduleError(ScheduleError::DecodingError(e)))?;
        self.scheduler
            .schedule(
                table_id,
                schedule_id,
                schedule_at,
                id_column,
                at_column,
                function_name,
                row_hash,
                self.start_time,
            )
            .map_err(NodesError::ScheduleError)?;

        Ok(())
    }

    pub fn update(&self, table_id: TableId, index_id: IndexId, buffer: &mut [u8]) -> Result<usize, NodesError> {
        let stdb = self.relational_db();
        let tx = &mut *self.get_tx()?;
        Self::require_module_table(table_id)?;

        let (row_len, row_ptr, update_flags) = stdb
            .update(tx, table_id, index_id, buffer)
            .map(|(gen_cols, row_ref, update_flags)| {
                let row_len = Self::project_cols_bsatn(buffer, gen_cols, &row_ref);
                (row_len, row_ref.pointer(), update_flags)
            })
            .inspect_err(
                #[cold]
                #[inline(never)]
                |e| match e {
                    DBError::Datastore(DatastoreError::Index(IndexError::UniqueConstraintViolation(_))) => {}
                    _ => {
                        let res = stdb.table_name_from_id_mut(tx, table_id);
                        if let Ok(Some(table_name)) = res {
                            log::debug!("update(table: {table_name}, table_id: {table_id}, index_id: {index_id}): {e}")
                        } else {
                            log::debug!("update(table_id: {table_id}, index_id: {index_id}): {e}")
                        }
                    }
                },
            )?;

        if update_flags.is_scheduler_table {
            self.schedule_row(stdb, tx, table_id, row_ptr)?;
        }
        tx.metrics.bytes_written += buffer.len();
        tx.metrics.rows_updated += 1;

        Ok(row_len)
    }

    #[tracing::instrument(level = "trace", skip_all)]
    pub fn datastore_delete_by_index_scan_point_bsatn(
        &self,
        index_id: IndexId,
        point: &[u8],
    ) -> Result<u32, NodesError> {
        let stdb = self.relational_db();
        let tx = &mut *self.get_tx()?;

        // Find all rows in the table to delete.
        let (table_id, _, iter) = stdb.index_scan_point(tx, index_id, point)?;
        Self::require_module_table(table_id)?;
        // Re. `SmallVec`, `delete_by_field` only cares about 1 element, so optimize for that.
        let rows_to_delete = iter
            .map(|row_ref| row_ref.map(|rr| rr.pointer()))
            .collect::<Result<SmallVec<[_; 1]>, DatastoreError>>()
            .map_err(DBError::from)?;

        Ok(Self::datastore_delete_by_index_scan(stdb, tx, table_id, rows_to_delete))
    }

    #[tracing::instrument(level = "trace", skip_all)]
    pub fn datastore_delete_by_index_scan_range_bsatn(
        &self,
        index_id: IndexId,
        prefix: &[u8],
        prefix_elems: ColId,
        rstart: &[u8],
        rend: &[u8],
    ) -> Result<u32, NodesError> {
        let stdb = self.relational_db();
        let tx = &mut *self.get_tx()?;

        // Find all rows in the table to delete.
        let (table_id, iter) = stdb.index_scan_range(tx, index_id, prefix, prefix_elems, rstart, rend)?;
        Self::require_module_table(table_id)?;
        // Re. `SmallVec`, `delete_by_field` only cares about 1 element, so optimize for that.
        let rows_to_delete = match iter {
            IndexScanPointOrRange::Point(_, iter) => iter
                .map(|row_ref| row_ref.map(|rr| rr.pointer()))
                .collect::<Result<_, DatastoreError>>()
                .map_err(DBError::from)?,
            IndexScanPointOrRange::Range(iter) => iter
                .map(|row_ref| row_ref.map(|rr| rr.pointer()))
                .collect::<Result<_, DatastoreError>>()
                .map_err(DBError::from)?,
        };

        Ok(Self::datastore_delete_by_index_scan(stdb, tx, table_id, rows_to_delete))
    }

    /// Deletes `rows_to_delete` in `tx`
    /// and assumes `rows_to_delete` came from an index scan.
    fn datastore_delete_by_index_scan(
        stdb: &RelationalDB,
        tx: &mut MutTxId,
        table_id: TableId,
        rows_to_delete: SmallVec<[RowPointer; 1]>,
    ) -> u32 {
        // Note, we're deleting rows based on the result of an index scan.
        // Hence we must update our `index_seeks` and `rows_scanned` metrics.
        //
        // Note that we're not updating `bytes_scanned` at all,
        // because we never dereference any of the returned `RowPointer`s.
        tx.metrics.index_seeks += 1;
        tx.metrics.rows_scanned += rows_to_delete.len();

        // Delete them and count how many we deleted.
        stdb.delete(tx, table_id, rows_to_delete)
    }

    /// Deletes all rows in the table identified by `table_id`
    /// where the rows match one in `relation`
    /// which is a bsatn encoding of `Vec<ProductValue>`.
    ///
    /// Returns an error if
    /// - not in a transaction.
    /// - the table didn't exist.
    /// - a row couldn't be decoded to the table schema type.
    #[tracing::instrument(level = "trace", skip(self, relation))]
    pub fn datastore_delete_all_by_eq_bsatn(&self, table_id: TableId, relation: &[u8]) -> Result<u32, NodesError> {
        let stdb = self.relational_db();
        let tx = &mut *self.get_tx()?;
        Self::require_module_table(table_id)?;

        // Track the number of bytes coming from the caller
        tx.metrics.bytes_scanned += relation.len();

        // Find the row schema using it to decode a vector of product values.
        let row_ty = stdb.row_schema_for_table(tx, table_id)?;
        // `TableType::delete` cares about a single element
        // so in that case we can avoid the allocation by using `smallvec`.
        let relation = ProductValue::decode_smallvec(&row_ty, &mut &*relation).map_err(NodesError::DecodeRow)?;

        // Note, we track the number of rows coming from the caller,
        // regardless of whether or not we actually delete them,
        // since we have to derive row ids for each one of them.
        tx.metrics.rows_scanned += relation.len();

        // Delete them and return how many we deleted.
        Ok(stdb.delete_by_rel(tx, table_id, relation))
    }

    /// Refuses a file operation that changes the database from a view, which runs in a mutable
    /// transaction only so that its results can be materialized.
    fn require_not_view(&self) -> Result<(), NodesError> {
        match self.func_type {
            FuncCallType::View(_) => Err(NodesError::ReadOnlyTransaction),
            _ => Ok(()),
        }
    }

    /// Records that a view reads the file `id`, so it's re-evaluated when that file changes.
    fn record_file_read(&self, tx: &mut MutTxId, id: spacetimedb_lib::FileId) {
        use spacetimedb_datastore::system_tables::{StFileFields, ST_FILE_ID};
        let id = AlgebraicValue::U128(id.0.into());
        tx.record_column_eq(&self.func_type, ST_FILE_ID, StFileFields::FileId.into(), id);
    }

    /// Creates a file from `bytes` in the current transaction, and returns its ID.
    ///
    /// The bytes are staged in the transaction, and so in the commitlog, until the host persists them,
    /// so the database's [`FileLimits`](crate::db::files::FileLimits) apply.
    pub fn file_create(
        &mut self,
        bytes: &[u8],
        content_type: Option<String>,
    ) -> Result<spacetimedb_lib::FileId, NodesError> {
        use crate::db::files::MAX_CREATED_FILE_BYTES;
        self.require_not_view()?;
        if bytes.len() > MAX_CREATED_FILE_BYTES {
            return Err(NodesError::FileTooLarge {
                size: bytes.len(),
                max: MAX_CREATED_FILE_BYTES,
            });
        }
        if content_type
            .as_deref()
            .is_some_and(|ty| !spacetimedb_lib::file::is_valid_content_type(ty))
        {
            return Err(NodesError::InvalidContentType);
        }
        let files = self.relational_db().files().ok_or(NodesError::FilesUnavailable)?;
        let created = self.tx_created_file_bytes + bytes.len() as u64;
        let max = files.limits().max_tx_created_bytes;
        if created > max {
            return Err(NodesError::FileTooLarge {
                size: created as usize,
                max: max as usize,
            });
        }
        if !files.has_room_to_stage(created) {
            return Err(NodesError::FileStoreBusy);
        }
        let file_ref = {
            let tx = &mut *self.get_tx()?;
            let file_ref = crate::db::files::create_file(files, tx, bytes, content_type, self.tx_start_time)?;
            tx.metrics.bytes_written += bytes.len();
            file_ref
        };
        self.tx_created_file_bytes = created;
        Ok(file_ref.id_unchecked())
    }

    /// Creates a new file that shares the bytes of the live file `source`, and returns its ID.
    pub fn file_copy(&self, source: spacetimedb_lib::FileId) -> Result<spacetimedb_lib::FileId, NodesError> {
        use crate::db::files::CopyFileError;
        self.require_not_view()?;
        let files = self.relational_db().files().ok_or(NodesError::FilesUnavailable)?;
        let tx = &mut *self.get_tx()?;
        match crate::db::files::copy_file(files, tx, source, self.tx_start_time) {
            Ok(copy) => Ok(copy.id_unchecked()),
            Err(CopyFileError::NoSuchFile) => Err(NodesError::NoSuchFile),
            Err(CopyFileError::BytesMissing) => Err(NodesError::FileBytesMissing),
            Err(CopyFileError::Db(e)) => Err(e.into()),
        }
    }

    /// Deletes the live file `id`. Returns whether there was one.
    pub fn file_delete(&self, id: spacetimedb_lib::FileId) -> Result<bool, NodesError> {
        self.require_not_view()?;
        let stdb = self.relational_db();
        let tx = &mut *self.get_tx()?;
        Ok(crate::db::files::delete_file(stdb, tx, id)?)
    }

    /// The metadata of the live file `id`, if any. It contains the file's reference, so the module
    /// must authorize the requester before disclosing it.
    pub fn file_metadata(
        &self,
        id: spacetimedb_lib::FileId,
    ) -> Result<Option<spacetimedb_lib::FileMetadata>, NodesError> {
        let tx = &mut *self.get_tx()?;
        self.record_file_read(tx, id);
        let row = crate::db::files::live_file_row(&*tx, id).map_err(DBError::from)?;
        Ok(row.map(|row| row.metadata()))
    }

    /// Resolves a file's ID to its reference. The caller must authorize the requester before disclosing it.
    pub fn file_reference(&self, id: spacetimedb_lib::FileId) -> Result<spacetimedb_lib::FileRef, NodesError> {
        let tx = &mut *self.get_tx()?;
        self.record_file_read(tx, id);
        let row = crate::db::files::live_file_row(&*tx, id).map_err(DBError::from)?;
        row.map(|row| row.file_ref()).ok_or(NodesError::NoSuchFile)
    }

    /// Deletes all rows in the table identified by `table_id`.
    pub fn clear(&self, table_id: TableId) -> Result<u64, NodesError> {
        let stdb = self.relational_db();
        let tx = &mut *self.get_tx()?;
        Self::require_module_table(table_id)?;

        let rows_deleted = stdb.clear_table(tx, table_id).map_err(NodesError::from)?;

        // To clear a table, we must find all the row pointers,
        // so we have scanned that many rows.
        tx.metrics.rows_scanned += rows_deleted as usize;

        Ok(rows_deleted)
    }

    /// Returns the `table_id` associated with the given `table_name`.
    ///
    /// Errors with `GetTxError` if not in a transaction
    /// and `TableNotFound` if the table does not exist.
    #[tracing::instrument(level = "trace", skip_all)]
    pub fn table_id_from_name(&self, table_name: &str) -> Result<TableId, NodesError> {
        let stdb = self.relational_db();
        let tx = &mut *self.get_tx()?;

        // Query the table id from the name.
        stdb.table_id_from_name_mut(tx, table_name)?
            .filter(|id| !is_module_restricted_table(*id))
            .ok_or(NodesError::TableNotFound)
    }

    /// Returns the `index_id` associated with the given `index_name`.
    ///
    /// Errors with `GetTxError` if not in a transaction
    /// and `IndexNotFound` if the index does not exist.
    #[tracing::instrument(level = "trace", skip_all)]
    pub fn index_id_from_name(&self, index_name: &str) -> Result<IndexId, NodesError> {
        let stdb = self.relational_db();
        let tx = &mut *self.get_tx()?;

        // Query the index id from the name.
        stdb.index_id_from_name_mut(tx, index_name)?
            .filter(|id| !is_module_restricted_index(*id))
            .ok_or(NodesError::IndexNotFound)
    }

    /// Returns the number of rows in the table identified by `table_id`.
    ///
    /// Errors with `GetTxError` if not in a transaction
    /// and `TableNotFound` if the table does not exist.
    #[tracing::instrument(level = "trace", skip_all)]
    pub fn datastore_table_row_count(&self, table_id: TableId) -> Result<u64, NodesError> {
        let stdb = self.relational_db();
        let tx = &mut *self.get_tx()?;
        Self::require_module_table(table_id)?;

        // Query the row count for id.
        stdb.table_row_count_mut(tx, table_id)
            .ok_or(NodesError::TableNotFound)
            .inspect(|_| {
                tx.record_table_scan(&self.func_type, table_id);
            })
    }

    #[tracing::instrument(level = "trace", skip_all)]
    pub fn datastore_table_scan_bsatn_chunks(
        &self,
        pool: &mut ChunkPool,
        table_id: TableId,
    ) -> Result<Vec<Vec<u8>>, NodesError> {
        let tx = &mut *self.get_tx()?;
        Self::require_module_table(table_id)?;

        // Open the iterator.
        let iter = self.relational_db().iter_mut(tx, table_id)?;

        // Scan the index and serialize rows to BSATN.
        let (chunks, rows_scanned, bytes_scanned) = ChunkedWriter::collect_iter(pool, iter).map_err(DBError::from)?;

        // Record the number of rows and the number of bytes scanned by the iterator.
        tx.metrics.bytes_scanned += bytes_scanned;
        tx.metrics.rows_scanned += rows_scanned;

        tx.record_table_scan(&self.func_type, table_id);

        Ok(chunks)
    }

    #[tracing::instrument(level = "trace", skip_all)]
    pub fn datastore_index_scan_point_bsatn_chunks(
        &self,
        pool: &mut ChunkPool,
        index_id: IndexId,
        point: &[u8],
    ) -> Result<Vec<Vec<u8>>, NodesError> {
        let tx = &mut *self.get_tx()?;

        // Open index iterator
        let (table_id, point, iter) = self.relational_db().index_scan_point(tx, index_id, point)?;
        Self::require_module_table(table_id)?;

        // Scan the index and serialize rows to BSATN.
        let (chunks, rows_scanned, bytes_scanned) = ChunkedWriter::collect_iter(pool, iter).map_err(DBError::from)?;

        // Record the number of rows and the number of bytes scanned by the iterator.
        tx.metrics.index_seeks += 1;
        tx.metrics.bytes_scanned += bytes_scanned;
        tx.metrics.rows_scanned += rows_scanned;

        tx.record_index_scan_point(&self.func_type, table_id, index_id, point);

        Ok(chunks)
    }

    #[tracing::instrument(level = "trace", skip_all)]
    pub fn datastore_index_scan_range_bsatn_chunks(
        &self,
        pool: &mut ChunkPool,
        index_id: IndexId,
        prefix: &[u8],
        prefix_elems: ColId,
        rstart: &[u8],
        rend: &[u8],
    ) -> Result<Vec<Vec<u8>>, NodesError> {
        let tx = &mut *self.get_tx()?;

        // Open index iterator
        let (table_id, iter) =
            self.relational_db()
                .index_scan_range(tx, index_id, prefix, prefix_elems, rstart, rend)?;
        Self::require_module_table(table_id)?;

        // Scan the index and serialize rows to BSATN.
        let (point, (chunks, rows_scanned, bytes_scanned)) = match iter {
            IndexScanPointOrRange::Point(point, iter) => (
                Some(point),
                ChunkedWriter::collect_iter(pool, iter).map_err(DBError::from)?,
            ),
            IndexScanPointOrRange::Range(iter) => {
                (None, ChunkedWriter::collect_iter(pool, iter).map_err(DBError::from)?)
            }
        };

        // Record the number of rows and the number of bytes scanned by the iterator.
        tx.metrics.index_seeks += 1;
        tx.metrics.bytes_scanned += bytes_scanned;
        tx.metrics.rows_scanned += rows_scanned;

        tx.record_index_scan_range(&self.func_type, table_id, index_id, point);

        Ok(chunks)
    }

    pub fn fill_buffer_from_iter(
        iter: &mut IntoIter<Vec<u8>>,
        mut buffer: &mut [u8],
        chunk_pool: &mut ChunkPool,
    ) -> usize {
        let mut written = 0;
        // Fill the buffer as much as possible.
        while let Some(chunk) = iter.as_slice().first() {
            let Some((buf_chunk, rest)) = buffer.split_at_mut_checked(chunk.len()) else {
                // Cannot fit chunk into the buffer,
                // either because we already filled it too much,
                // or because it is too small.
                break;
            };
            buf_chunk.copy_from_slice(chunk);
            written += chunk.len();
            buffer = rest;

            // Advance the iterator, as we used a chunk.
            // SAFETY: We peeked one `chunk`, so there must be one at least.
            let chunk = unsafe { iter.next().unwrap_unchecked() };
            chunk_pool.put(chunk);
        }

        written
    }

    // Async procedure syscalls return a `Result<impl Future>`, so that we can check `get_tx()`
    // *before* requiring an async runtime. Otherwise, the v8 module host would have to call
    // on `tokio::runtime::Handle::try_current()` before being able to run the `get_tx()` check.

    /// Starts a procedure's transaction, and returns when it started.
    pub fn start_mutable_tx(&mut self) -> Result<Timestamp, NodesError> {
        if self.get_tx().is_ok() {
            return Err(NodesError::WouldBlockTransaction(
                super::AbiCall::ProcedureStartMutTransaction,
            ));
        }

        let tx = self
            .relational_db()
            .begin_mut_tx(IsolationLevel::Serializable, Workload::Procedure);
        // Checked after acquiring the lock, so that `HostController::exit_module_host`
        // can wait for procedure transactions by acquiring the lock itself.
        if self.replica_ctx.procedures_running.is_cancelled() {
            self.rollback_procedure_tx(tx);
            return Err(NodesError::ShuttingDown);
        }
        self.tx.set_raw(tx);
        self.in_anon_tx = true;
        self.tx_start_time = Timestamp::now();
        self.tx_created_file_bytes = 0;

        Ok(self.tx_start_time)
    }

    /// Finishes an anonymous transaction,
    /// returning `Some(_)` if there was no ongoing one,
    /// in which case the caller should return early.
    fn finish_anon_tx(&mut self) -> Result<(), NodesError> {
        if self.in_anon_tx {
            self.in_anon_tx = false;
            Ok(())
        } else {
            // Not in an anon tx context.
            // This can happen if a reducer calls this ABI
            // and tries to commit its own transaction early.
            // We refuse to do this, as it would cause a later panic in the host.
            Err(NodesError::NotInAnonTransaction)
        }
    }

    // Async procedure syscalls return a `Result<impl Future>`, so that we can check `get_tx()`
    // *before* requiring an async runtime. Otherwise, the v8 module host would have to call
    // on `tokio::runtime::Handle::try_current()` before being able to run the `get_tx()` check.

    pub fn commit_mutable_tx(&mut self) -> Result<(), NodesError> {
        let tx = self.take_mutable_tx_for_commit()?;
        self.commit_procedure_tx(tx)
    }

    /// Extract an anonymous mutable tx so callers can perform extra work before commit.
    pub fn take_mutable_tx_for_commit(&mut self) -> Result<MutTxId, NodesError> {
        self.finish_anon_tx()?;
        Ok(self.take_tx()?)
    }

    /// Commit an anonymous procedure tx and broadcast resulting updates.
    pub fn commit_procedure_tx(&mut self, tx: MutTxId) -> Result<(), NodesError> {
        let stdb = self.relational_db().clone();
        let subs = self.replica_ctx.subscriptions.clone();

        let event = ModuleEvent {
            timestamp: Timestamp::now(),
            caller_identity: stdb.database_identity(),
            caller_connection_id: None,
            function_call: ModuleFunctionCall::default(),
            status: EventStatus::Committed(DatabaseUpdate::default()),
            reducer_return_value: None,
            request_id: None,
            timer: None,
            // The procedure will pick up the tab for the energy.
            execution_budget_used: FunctionBudget::ZERO,
            host_execution_duration: Duration::from_millis(0),
        };
        // Commit the tx and broadcast it.
        let event = commit_and_broadcast_event(&subs, None, event, tx)?;
        self.procedure_last_tx_offset = Some(event.tx_offset);

        Ok(())
    }

    pub fn abort_mutable_tx(&mut self) -> Result<(), NodesError> {
        self.finish_anon_tx()?;
        let tx = self.take_tx()?;
        self.rollback_procedure_tx(tx);
        Ok(())
    }

    /// Roll back an anonymous procedure tx and record the resulting offset.
    pub fn rollback_procedure_tx(&mut self, tx: MutTxId) {
        let stdb = self.relational_db().clone();
        let offset = ModuleSubscriptions::rollback_mut_tx(&stdb, tx);
        self.procedure_last_tx_offset = Some(from_tx_offset(offset));
    }

    /// In-case there is a anonymous tx at the end of a procedure,
    /// it must be terminated.
    ///
    /// This represents a misuse by the module author of the module ABI.
    pub fn terminate_dangling_anon_tx(&mut self) {
        // Try to abort the anon tx.
        match self.abort_mutable_tx() {
            // There was no dangling anon tx. Yay!
            Err(NodesError::NotInAnonTransaction) => {}
            // There was one, which has been aborted.
            // The module is using the ABI wrong! 😭
            Ok(()) => {
                let message = format!(
                    "aborting dangling anonymous transaction in procedure {}",
                    self.func_name.as_deref().unwrap_or("<unknown>")
                );
                self.console_log_simple_message(LogLevel::Error, None, &message);
            }
            res => unreachable!("should've had a tx to close; {res:?}"),
        }
    }

    /// After a procedure has finished, take its known last tx offset, if any.
    pub fn take_procedure_tx_offset(&mut self) -> Option<TransactionOffset> {
        self.procedure_last_tx_offset.take()
    }

    /// Owns no transaction locks or reference to the environment. Keep the offset
    /// available for the eventual response, even after this wait completes.
    pub(super) fn procedure_confirmation(&mut self) -> impl Future<Output = anyhow::Result<()>> + use<> {
        let confirmation: anyhow::Result<_> = (|| {
            if !self.procedure_confirmed_reads {
                return Ok(None);
            }
            let Some(durable) = self.relational_db().durable_tx_offset() else {
                return Ok(None); // In-memory database.
            };
            let mut tx_offset = self
                .procedure_last_tx_offset
                .take()
                .context("missing committed transaction offset")?;
            // The commit resolves this receiver when its read guard is released,
            // before returning. Never suspend while that guard is held.
            let offset = tx_offset
                .try_recv()
                .context("committed transaction offset was not resolved")?;
            self.procedure_last_tx_offset = Some(from_tx_offset(offset));
            Ok(Some((offset, durable)))
        })();
        async move {
            if let Some((offset, mut durable)) = confirmation? {
                tokio::time::timeout(TRANSACTION_CONFIRMATION_TIMEOUT, durable.wait_for(offset))
                    .await
                    .context("durability confirmation timed out; outcome unknown, do not retry without deduplication")?
                    .context(
                        "transaction committed, but durability could not be confirmed; outcome unknown, do not retry without deduplication",
                    )?;
            }
            Ok(())
        }
    }

    /// Perform an HTTP request.
    /// Exposed to modules via the `ProcedureContext`.
    ///
    /// It's very important that the error returned from this function
    /// not contain any potentially sensitive data from `request`,
    /// such as the query parameters or header values.
    /// This way, it's safe to log the errors (either for us to do so, or for module code to do so),
    /// and less dangerous to send them to the calling client of a procedure.
    pub fn http_request(
        &mut self,
        request: st_http::Request,
        body: bytes::Bytes,
    ) -> Result<impl Future<Output = Result<(st_http::Response, bytes::Bytes), NodesError>> + use<>, NodesError> {
        if !self.replica_ctx.module_http.enabled {
            return Err(NodesError::HttpError(MODULE_HTTP_DISABLED_ERROR.to_string()));
        }

        if self.in_tx() {
            // If we're holding a transaction open, refuse to perform this blocking operation.
            return Err(NodesError::WouldBlockTransaction(super::AbiCall::ProcedureHttpRequest));
        }

        if self.replica_ctx.procedures_running.is_cancelled() {
            return Err(NodesError::ShuttingDown);
        }

        // Record in metrics that we're starting an HTTP request.
        DB_METRICS
            .procedure_num_http_requests
            .with_label_values(self.database_identity())
            .inc();
        DB_METRICS
            .procedure_http_request_size_bytes
            .with_label_values(self.database_identity())
            .inc_by((request.size_in_bytes() + body.len()) as _);
        // Make a guard for the `in_progress` metric that will be decremented on exit.
        let _in_progress_metric = DB_METRICS
            .procedure_num_in_progress_http_requests
            .with_label_values(self.database_identity())
            .inc_scope();

        /// Strip the query part out of the URL in `err`, as query parameters may be sensitive
        /// and we'd like it to be safe to directly log errors from this method.
        fn strip_query_params_from_reqwest_error(mut err: reqwest::Error) -> reqwest::Error {
            if let Some(url) = err.url_mut() {
                // `set_query` of `None` clears the query part.
                url.set_query(None);
            }
            err
        }

        fn http_error<E: std::error::Error>(err: E) -> NodesError {
            // Include the full error chain, not just the top-level message.
            // `reqwest::Error` wraps underlying causes (DNS failure, connection refused,
            // timeout, TLS errors, etc.) which are essential for debugging.
            use std::fmt::Write;
            let mut message = err.to_string();
            let mut source = err.source();
            while let Some(cause) = source {
                write!(message, ": {cause}").unwrap();
                source = cause.source();
            }
            NodesError::HttpError(message)
        }

        // Then convert the request into an `http::Request`, a semi-standard "lingua franca" type in the Rust ecosystem,
        // and map its body into a type `reqwest` will like.
        //
        // See comments on and in `convert_http_request` for justification that there's no sensitive info in this error.
        let (request, timeout) = convert_http_request(request).map_err(http_error)?;

        let request = http::Request::from_parts(request, body);

        let mut reqwest: reqwest::Request = request
            .try_into()
            // `reqwest::Error` may contain sensitive info, namely the full URL with query params.
            // Strip those out before returning the error.
            .map_err(strip_query_params_from_reqwest_error)
            .map_err(http_error)?;

        // If the user requested a timeout using our extension, slot it in to reqwest's timeout.
        // Clamp to the range `0..HTTP_MAX_TIMEOUT`.
        let timeout = timeout.unwrap_or(HTTP_DEFAULT_TIMEOUT).min(HTTP_MAX_TIMEOUT);

        // reqwest's timeout covers from the start of the request to the end of reading the body,
        // so there's no need to do our own timeout operation.
        *reqwest.timeout_mut() = Some(timeout);

        let reqwest = reqwest;

        // Private or special-purpose destinations that the operator explicitly allowed for this database.
        let allowed_private = self
            .replica_ctx
            .module_http
            .allowed_private_targets(self.database_identity());

        // Check hard-denied and blocked IP literals before DNS resolution.
        if let Some(ip) = url_literal_ip(reqwest.url())
            && (crate::config::is_disallowed_target_ip(ip)
                || (is_blocked_ip(ip) && !is_allowed_private_literal(&allowed_private, reqwest.url())))
        {
            return Err(NodesError::HttpError(BLOCKED_HTTP_ADDRESS_ERROR.to_string()));
        }
        let initial_is_public_literal = url_literal_ip(reqwest.url())
            .is_some_and(|ip| !crate::config::is_disallowed_target_ip(ip) && !is_blocked_ip(ip));

        // Prevent a public origin from redirecting into an allow-listed private endpoint or network.
        // Once any hop targets a public address, private allow-list exceptions are disabled for subsequent hops.
        let allow_private_hops = Arc::new(std::sync::atomic::AtomicBool::new(!initial_is_public_literal));
        let dns_resolver = Arc::new(FilteredDnsResolver::allowing(
            allowed_private.clone(),
            allow_private_hops.clone(),
        ));

        // TODO(procedure-metrics): record size in bytes of response, time spent awaiting response.

        // Actually execute the HTTP request!
        // TODO(perf): Stash a long-lived `Client` in the env somewhere, rather than building a new one for each call.
        let execute_fut = build_module_http_client(allowed_private, allow_private_hops, dns_resolver)
            .map_err(http_error)?
            .execute(reqwest);

        // Run the future that does IO work on a tokio worker thread, where it's more efficent.
        let response_fut = tokio::spawn(async {
            // `reqwest::Error` may contain sensitive info, namely the full URL with query params.
            // We'll strip those with `strip_query_params_from_eqwest_error`
            // after `await`ing `response_fut` below.
            let response = execute_fut.await?;

            // Download the response body, which in all likelihood will be a stream,
            // as reqwest seems to prefer that.
            let (response, body) = http::Response::from(response).into_parts();

            // This error may also contain the full URL with query params.
            // Again, we'll strip them after `await`ing `response_fut` below.
            let body = http_body_util::BodyExt::collect(body).await?.to_bytes();

            Ok((response, body))
        })
        .unwrap_or_else(|e| std::panic::resume_unwind(e.into_panic()));

        let database_identity = *self.database_identity();
        let procedures_running = self.replica_ctx.procedures_running.clone();

        Ok(async move {
            let (response, body) = procedures_running
                .run_until_cancelled(response_fut)
                .await
                .ok_or(NodesError::ShuttingDown)?
                .inspect_err(|err: &reqwest::Error| {
                    // Report the request's failure in our metrics as either a timeout or a misc. failure, as appropriate.
                    if err.is_timeout() {
                        DB_METRICS
                            .procedure_num_timeout_http_requests
                            .with_label_values(&database_identity)
                            .inc();
                    } else {
                        DB_METRICS
                            .procedure_num_failed_http_requests
                            .with_label_values(&database_identity)
                            .inc();
                    }
                })
                // `response_fut` returns a `reqwest::Error`, which may contain the full URL including query params.
                // Strip them out to clean the error of potentially sensitive info.
                .map_err(strip_query_params_from_reqwest_error)
                .map_err(http_error)?;

            // Transform the `http::Response` into our `spacetimedb_lib::http::Response` type,
            // which has a stable BSATN encoding to pass across the WASM boundary.
            let response = convert_http_response(response);

            // Record the response size in bytes.
            DB_METRICS
                .procedure_http_response_size_bytes
                .with_label_values(&database_identity)
                .inc_by((response.size_in_bytes() + body.len()) as _);

            Ok((response, body))
        })
    }
}

/// Default timeout for HTTP requests performed by [`InstanceEnv::http_request`].
///
/// Applied when the module does not specify a timeout.
/// 30 seconds is generous enough for most external API calls (including LLM APIs)
/// without silently hanging forever on a broken endpoint.
const HTTP_DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
/// Maximum timeout for HTTP requests performed by [`InstanceEnv::http_request`].
///
/// If the user requests a timeout longer than this, we will clamp to this value.
/// 180 seconds accommodates long-running LLM and AI API calls,
/// which routinely take 30-120 seconds for complex requests.
const HTTP_MAX_TIMEOUT: Duration = Duration::from_secs(180);
const MODULE_HTTP_DISABLED_ERROR: &str = "module outbound HTTP requests are disabled";
const BLOCKED_HTTP_ADDRESS_ERROR: &str = "refusing to connect to private or special-purpose addresses";

fn build_module_http_client<R: reqwest::dns::Resolve + 'static>(
    allowed_private: Arc<[crate::config::PrivateTarget]>,
    allow_private_hops: Arc<std::sync::atomic::AtomicBool>,
    dns_resolver: Arc<R>,
) -> reqwest::Result<reqwest::Client> {
    let has_private_exceptions = !allowed_private.is_empty();
    let redirect_policy = build_redirect_policy(allowed_private, allow_private_hops);
    let mut builder = reqwest::Client::builder()
        .dns_resolver(dns_resolver)
        .redirect(redirect_policy);
    if has_private_exceptions {
        // Disable idle keep-alive pooling when private allow-list exceptions are active so a
        // redirect chain (private-host -> public-host -> private-host) cannot reuse an idle
        // connection opened before `allow_private_hops` flipped to `false`.
        builder = builder.pool_max_idle_per_host(0);
    }
    builder.build()
}

fn build_redirect_policy(
    allowed_private: Arc<[crate::config::PrivateTarget]>,
    allow_private_hops: Arc<std::sync::atomic::AtomicBool>,
) -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(move |attempt| {
        if !should_allow_redirect(
            attempt.url(),
            &allowed_private,
            allow_private_hops.load(std::sync::atomic::Ordering::Acquire),
        ) {
            attempt.error(BLOCKED_HTTP_ADDRESS_ERROR)
        } else {
            if matches!(attempt.url().host(), Some(url::Host::Ipv4(_) | url::Host::Ipv6(_)))
                && !is_blocked_ip_literal(attempt.url())
            {
                allow_private_hops.store(false, std::sync::atomic::Ordering::Release);
            }
            reqwest::redirect::Policy::default().redirect(attempt)
        }
    })
}

fn should_allow_redirect(
    next_url: &reqwest::Url,
    allowed_private: &[crate::config::PrivateTarget],
    allow_private_hops: bool,
) -> bool {
    let Some(ip) = url_literal_ip(next_url) else {
        return true;
    };
    if crate::config::is_disallowed_target_ip(ip) {
        return false;
    }
    if !is_blocked_ip(ip) {
        return true;
    }
    allow_private_hops && is_allowed_private_literal(allowed_private, next_url)
}

struct FilteredDnsResolver {
    allowed: Arc<[crate::config::PrivateTarget]>,
    allow_private_hops: Arc<std::sync::atomic::AtomicBool>,
}

impl FilteredDnsResolver {
    fn allowing(
        allowed: Arc<[crate::config::PrivateTarget]>,
        allow_private_hops: Arc<std::sync::atomic::AtomicBool>,
    ) -> Self {
        Self {
            allowed,
            allow_private_hops,
        }
    }
}

fn filter_resolved_addrs(
    addrs: impl Iterator<Item = SocketAddr>,
    allowed: &[crate::config::PrivateTarget],
    allow_private: bool,
) -> (Vec<SocketAddr>, bool) {
    let mut filtered = Vec::new();
    let mut saw_public = false;
    for addr in addrs {
        if crate::config::is_disallowed_target_ip(addr.ip()) {
            continue;
        }
        if !is_blocked_ip(addr.ip()) {
            saw_public = true;
            filtered.push(addr);
        } else if allow_private && allowed.iter().any(|target| target.allows(addr.ip(), None)) {
            filtered.push(addr);
        }
    }
    (filtered, saw_public)
}

impl FilteredDnsResolver {
    fn apply_resolved_addrs(&self, addrs: impl Iterator<Item = SocketAddr>) -> std::io::Result<Vec<SocketAddr>> {
        let allow_private = self.allow_private_hops.load(std::sync::atomic::Ordering::Acquire);
        let (filtered_addrs, saw_public) = filter_resolved_addrs(addrs, &self.allowed, allow_private);

        if filtered_addrs.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                BLOCKED_HTTP_ADDRESS_ERROR,
            ));
        }

        if saw_public {
            // Any hop whose DNS response includes a public address conservatively disables
            // private allow-list exceptions for subsequent redirects (even if a mixed answer
            // also contained an allow-listed private address).
            self.allow_private_hops
                .store(false, std::sync::atomic::Ordering::Release);
        }

        Ok(filtered_addrs)
    }
}

impl reqwest::dns::Resolve for FilteredDnsResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_owned();
        let resolver = FilteredDnsResolver {
            allowed: self.allowed.clone(),
            allow_private_hops: self.allow_private_hops.clone(),
        };
        Box::pin(async move {
            let addrs = tokio::net::lookup_host((host.as_str(), 0)).await?;
            let filtered_addrs = resolver.apply_resolved_addrs(addrs)?;
            Ok(Box::new(filtered_addrs.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

fn url_literal_ip(url: &reqwest::Url) -> Option<IpAddr> {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => Some(IpAddr::V4(ip)),
        Some(url::Host::Ipv6(ip)) => Some(IpAddr::V6(ip)),
        Some(url::Host::Domain(_)) | None => None,
    }
}

fn is_allowed_private_literal(allowed: &[crate::config::PrivateTarget], url: &reqwest::Url) -> bool {
    let Some(ip) = url_literal_ip(url) else {
        return false;
    };
    if crate::config::is_disallowed_target_ip(ip) {
        return false;
    }
    allowed
        .iter()
        .any(|target| target.allows(ip, url.port_or_known_default()))
}

fn is_blocked_ip_literal(url: &reqwest::Url) -> bool {
    url_literal_ip(url).is_some_and(|ip| crate::config::is_disallowed_target_ip(ip) || is_blocked_ip(ip))
}

fn is_blocked_ip(ip: IpAddr) -> bool {
    if crate::config::is_disallowed_target_ip(ip) {
        return true;
    }
    match ip {
        IpAddr::V4(ip) => is_blocked_ipv4(ip),
        IpAddr::V6(ip) => is_blocked_ipv6(ip),
    }
}

fn is_blocked_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, c, d] = ip.octets();
    let block_loopback = !cfg!(feature = "allow_loopback_http_for_tests");
    // RFC 6890 Section 2.2.2, Table 1: "This host on this network" (0.0.0.0/8).
    let is_this_host_on_this_network = a == 0;
    // RFC 6890 Section 2.2.2, Table 2: "Private-Use" (10.0.0.0/8).
    let is_private_use_10 = a == 10;
    // RFC 6890 Section 2.2.2, Table 3: "Shared Address Space" (100.64.0.0/10).
    let is_shared_address_space = a == 100 && (b & 0b1100_0000) == 0b0100_0000;
    // RFC 6890 Section 2.2.2, Table 4: "Loopback" (127.0.0.0/8).
    let is_loopback = block_loopback && a == 127;
    // RFC 6890 Section 2.2.2, Table 5: "Link Local" (169.254.0.0/16).
    let is_link_local = a == 169 && b == 254;
    // RFC 6890 Section 2.2.2, Table 6: "Private-Use" (172.16.0.0/12).
    let is_private_use_172 = a == 172 && (b & 0b1111_0000) == 16;
    // RFC 6890 Section 2.2.2, Table 7: "IETF Protocol Assignments" (192.0.0.0/24).
    let is_ietf_protocol_assignments = a == 192 && b == 0 && c == 0;
    // RFC 6890 Section 2.2.2, Table 8: "Documentation (TEST-NET-1)" (192.0.2.0/24).
    let is_test_net_1 = a == 192 && b == 0 && c == 2;
    // RFC 6890 Section 2.2.2, Table 9: "AS112-v4" (192.31.196.0/24).
    let is_as112_v4 = a == 192 && b == 31 && c == 196;
    // RFC 6890 Section 2.2.2, Table 10: "AMT" (192.52.193.0/24).
    let is_amt = a == 192 && b == 52 && c == 193;
    // RFC 6890 Section 2.2.2, Table 11: "6to4 Relay Anycast" (192.88.99.0/24).
    let is_6to4_relay_anycast = a == 192 && b == 88 && c == 99;
    // RFC 6890 Section 2.2.2, Table 12: "Private-Use" (192.168.0.0/16).
    let is_private_use_192 = a == 192 && b == 168;
    // RFC 6890 Section 2.2.2, Table 13: "Direct Delegation AS112 Service" (192.175.48.0/24).
    let is_direct_delegation_as112_service = a == 192 && b == 175 && c == 48;
    // RFC 6890 Section 2.2.2, Table 14: "Benchmarking" (198.18.0.0/15).
    let is_benchmarking = a == 198 && (b & 0b1111_1110) == 18;
    // RFC 6890 Section 2.2.2, Table 15: "Documentation (TEST-NET-2)" (198.51.100.0/24).
    let is_test_net_2 = a == 198 && b == 51 && c == 100;
    // RFC 6890 Section 2.2.2, Table 16: "Documentation (TEST-NET-3)" (203.0.113.0/24).
    let is_test_net_3 = a == 203 && b == 0 && c == 113;
    // RFC 6890 Section 2.2.2, Table 17: "Reserved" (240.0.0.0/4).
    let is_reserved = (a & 0b1111_0000) == 0b1111_0000;
    // RFC 6890 Section 2.2.2, Table 18: "Limited Broadcast" (255.255.255.255/32).
    let is_limited_broadcast = a == 255 && b == 255 && c == 255 && d == 255;

    is_this_host_on_this_network
        || is_private_use_10
        || is_shared_address_space
        || is_loopback
        || is_link_local
        || is_private_use_172
        || is_ietf_protocol_assignments
        || is_test_net_1
        || is_as112_v4
        || is_amt
        || is_6to4_relay_anycast
        || is_private_use_192
        || is_direct_delegation_as112_service
        || is_benchmarking
        || is_test_net_2
        || is_test_net_3
        || is_reserved
        || is_limited_broadcast
}

fn is_blocked_ipv6(ip: Ipv6Addr) -> bool {
    let segments = ip.segments();
    let block_loopback = !cfg!(feature = "allow_loopback_http_for_tests");
    // RFC 6890 Section 2.2.3, Table 17: "Loopback Address" (::1/128).
    let is_loopback_address = block_loopback && ip == Ipv6Addr::LOCALHOST;
    // RFC 6890 Section 2.2.3, Table 18: "Unspecified Address" (::/128).
    let is_unspecified_address = ip.is_unspecified();
    // RFC 6890 Section 2.2.3, Table 19: "IPv4-IPv6 Translat." (64:ff9b::/96).
    let is_ipv4_ipv6_translation = segments[0] == 0x0064
        && segments[1] == 0xff9b
        && segments[2] == 0
        && segments[3] == 0
        && segments[4] == 0
        && segments[5] == 0;
    // IANA IPv6 Special-Purpose Address Space: "IPv4-IPv6 Translat." (64:ff9b:1::/48), RFC 8215.
    let is_ipv4_ipv6_translation_local_use = segments[0] == 0x0064 && segments[1] == 0xff9b && segments[2] == 0x0001;
    // RFC 6890 Section 2.2.3, Table 20: "IPv4-mapped Address" (::ffff:0:0/96).
    let is_ipv4_mapped = segments[0] == 0
        && segments[1] == 0
        && segments[2] == 0
        && segments[3] == 0
        && segments[4] == 0
        && segments[5] == 0xffff;
    // RFC 6890 Section 2.2.3, Table 21: "Discard-Only Address Block" (100::/64).
    let is_discard_only_prefix = segments[0] == 0x0100 && segments[1] == 0 && segments[2] == 0 && segments[3] == 0;
    // IANA IPv6 Special-Purpose Address Space: "Dummy IPv6 Prefix" (100:0:0:1::/64), RFC 9780.
    let is_dummy_ipv6_prefix = segments[0] == 0x0100 && segments[1] == 0 && segments[2] == 0 && segments[3] == 1;
    // RFC 6890 Section 2.2.3, Table 22: "IETF Protocol Assignments" (2001::/23).
    // This broader prefix also covers newer IANA entries including:
    // `2001:1::1/128`, `2001:1::2/128`, `2001:1::3/128`, `2001:3::/32`,
    // `2001:4:112::/48`, `2001:20::/28`, and `2001:30::/28`.
    let is_ietf_protocol_assignments = segments[0] == 0x2001 && (segments[1] & 0xfe00) == 0;
    // RFC 6890 Section 2.2.3, Table 23: "TEREDO" (2001::/32).
    let is_teredo = segments[0] == 0x2001 && segments[1] == 0;
    // RFC 6890 Section 2.2.3, Table 24: "Benchmarking" (2001:2::/48).
    let is_benchmarking = segments[0] == 0x2001 && segments[1] == 0x0002 && segments[2] == 0;
    // RFC 6890 Section 2.2.3, Table 25: "Documentation" (2001:db8::/32).
    let is_documentation = segments[0] == 0x2001 && segments[1] == 0x0db8;
    // RFC 6890 Section 2.2.3, Table 26: "ORCHID" (2001:10::/28).
    let is_orchid = segments[0] == 0x2001 && (segments[1] & 0xfff0) == 0x0010;
    // RFC 6890 Section 2.2.3, Table 27: "6to4" (2002::/16).
    let is_6to4 = segments[0] == 0x2002;
    // IANA IPv6 Special-Purpose Address Space: "Direct Delegation AS112 Service" (2620:4f:8000::/48), RFC 7534.
    let is_direct_delegation_as112_service = segments[0] == 0x2620 && segments[1] == 0x004f && segments[2] == 0x8000;
    // IANA IPv6 Special-Purpose Address Space: "Documentation" (3fff::/20), RFC 9637.
    let is_documentation_3fff = segments[0] == 0x3fff && (segments[1] & 0xf000) == 0;
    // IANA IPv6 Special-Purpose Address Space: "Segment Routing (SRv6) SIDs" (5f00::/16), RFC 9602.
    let is_segment_routing_srv6_sids = segments[0] == 0x5f00;
    // RFC 6890 Section 2.2.3, Table 28: "Unique-Local" (fc00::/7).
    let is_unique_local = (segments[0] & 0xfe00) == 0xfc00;
    // RFC 6890 Section 2.2.3, Table 29: "Linked-Scoped Unicast" (fe80::/10).
    let is_link_scoped_unicast = (segments[0] & 0xffc0) == 0xfe80;

    is_loopback_address
        || is_unspecified_address
        || is_ipv4_ipv6_translation
        || is_ipv4_ipv6_translation_local_use
        || is_ipv4_mapped
        || is_discard_only_prefix
        || is_dummy_ipv6_prefix
        || is_ietf_protocol_assignments
        || is_teredo
        || is_benchmarking
        || is_documentation
        || is_orchid
        || is_6to4
        || is_direct_delegation_as112_service
        || is_documentation_3fff
        || is_segment_routing_srv6_sids
        || is_unique_local
        || is_link_scoped_unicast
}

/// Unpack `request` and convert it into an [`http::request::Parts`],
/// and a [`Duration`] from its `timeout` if supplied.
///
/// It's very important that the error return from this function
/// not contain any potentially sensitive data from `request`,
/// such as the query parameters or header values.
/// See comment on [`InstanceEnv::http_request`].
fn convert_http_request(request: st_http::Request) -> http::Result<(http::request::Parts, Option<Duration>)> {
    let st_http::Request {
        method,
        headers,
        timeout,
        uri,
        version,
    } = request;

    let (mut request, ()) = http::Request::new(()).into_parts();
    request.method = match method {
        st_http::Method::Get => http::Method::GET,
        st_http::Method::Head => http::Method::HEAD,
        st_http::Method::Post => http::Method::POST,
        st_http::Method::Put => http::Method::PUT,
        st_http::Method::Delete => http::Method::DELETE,
        st_http::Method::Connect => http::Method::CONNECT,
        st_http::Method::Options => http::Method::OPTIONS,
        st_http::Method::Trace => http::Method::TRACE,
        st_http::Method::Patch => http::Method::PATCH,
        st_http::Method::Extension(method) => http::Method::from_bytes(method.as_bytes()).expect("Invalid HTTP method"),
    };
    // The error type here, `http::uri::InvalidUri`, doesn't contain the URI itself,
    // so it's safe to return and to log.
    // See https://docs.rs/http/1.3.1/src/http/uri/mod.rs.html#120-141 .
    request.uri = uri.try_into()?;
    request.version = match version {
        st_http::Version::Http09 => http::Version::HTTP_09,
        st_http::Version::Http10 => http::Version::HTTP_10,
        st_http::Version::Http11 => http::Version::HTTP_11,
        st_http::Version::Http2 => http::Version::HTTP_2,
        st_http::Version::Http3 => http::Version::HTTP_3,
    };
    request.headers = headers
        .into_iter()
        .map(|(k, v)| {
            Ok((
                // The error type here, `http::header::InvalidHeaderName`, doesn't contain the header name itself,
                // so it's safe to return and to log.
                // See https://docs.rs/http/1.3.1/src/http/header/name.rs.html#60-63 .
                k.into_string().try_into()?,
                // The error type here, `http::header::InvalidHeaderValue`, doesn't contain the header value itself,
                // so it's safe to return and to log.
                // See https://docs.rs/http/1.3.1/src/http/header/value.rs.html#27-31 .
                v.into_vec().try_into()?,
            ))
        })
        // Collecting into a `HeaderMap` doesn't add any new possible errors,
        // the `?` here is just to propogate the errors from converting the individual header names and values.
        // We know those are free from sensitive info, so this result is clean.
        .collect::<http::Result<_>>()?;

    let timeout = timeout.map(|d| d.to_duration_saturating());

    Ok((request, timeout))
}

fn convert_http_response(response: http::response::Parts) -> st_http::Response {
    let http::response::Parts {
        extensions,
        headers,
        status,
        version,
        ..
    } = response;

    // there's a good chance that reqwest inserted some extensions into this request,
    // but we can't control that and don't care much about it.
    let _ = extensions;

    st_http::Response {
        headers: headers
            .into_iter()
            .map(|(k, v)| (k.map(|k| k.as_str().into()), v.as_bytes().into()))
            .collect(),
        version: match version {
            http::Version::HTTP_09 => st_http::Version::Http09,
            http::Version::HTTP_10 => st_http::Version::Http10,
            http::Version::HTTP_11 => st_http::Version::Http11,
            http::Version::HTTP_2 => st_http::Version::Http2,
            http::Version::HTTP_3 => st_http::Version::Http3,
            _ => unreachable!("Unknown HTTP version: {version:?}"),
        },
        code: status.as_u16(),
    }
}

impl TxSlot {
    /// Sets the slot to `tx`, ensuring that there was no tx before.
    pub fn set_raw(&mut self, tx: MutTxId) {
        let prev = self.inner.lock().replace(tx);
        assert!(prev.is_none(), "reentrant TxSlot::set");
    }

    /// Sets the slot to `tx` runs `work`, and returns back `tx`.
    pub fn set<T>(&mut self, tx: MutTxId, work: impl FnOnce() -> T) -> (MutTxId, T) {
        self.set_raw(tx);

        let remove_tx = || self.take().expect("tx was removed during transaction");

        let res = {
            scopeguard::defer_on_unwind! { remove_tx(); }
            work()
        };

        let tx = remove_tx();
        (tx, res)
    }

    /// Returns the tx in the slot.
    pub fn get(&self) -> Result<impl DerefMut<Target = MutTxId> + '_, GetTxError> {
        MutexGuard::try_map(self.inner.lock(), |map| map.as_mut()).map_err(|_| GetTxError)
    }

    /// Steals the tx from the slot.
    pub fn take(&self) -> Result<MutTxId, GetTxError> {
        self.inner.lock().take().ok_or(GetTxError)
    }
}

#[derive(Debug)]
pub struct GetTxError;
impl From<GetTxError> for NodesError {
    fn from(_: GetTxError) -> Self {
        NodesError::NotInTransaction
    }
}

impl Display for GetTxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "not in a transaction")
    }
}
impl std::error::Error for GetTxError {}

#[cfg(test)]
pub(super) mod test {
    use super::*;

    use std::{ops::Bound, sync::Arc};

    use crate::{
        database_logger::DatabaseLogger,
        db::relational_db::{
            tests_utils::{begin_mut_tx, with_auto_commit, with_read_only, TestDB},
            RelationalDB,
        },
        host::Scheduler,
        messages::control_db::{Database, HostType},
        replica_context::ReplicaContext,
        resource::ModuleInstanceMemoryTracker,
        subscription::module_subscription_actor::ModuleSubscriptions,
    };
    use anyhow::{anyhow, Result};
    use spacetimedb_datastore::execution_context::WorkloadType;
    use spacetimedb_lib::db::auth::StAccess;
    use spacetimedb_lib::{bsatn::to_vec, AlgebraicType, AlgebraicValue, Hash, Identity, ProductValue};
    use spacetimedb_primitives::{IndexId, TableId};
    use spacetimedb_sats::product;
    use spacetimedb_table::tiered::TieredStorageConfig;

    /// An `InstanceEnv` requires a `DatabaseLogger`
    fn temp_logger() -> DatabaseLogger {
        DatabaseLogger::in_memory(64 * 1024)
    }

    /// An `InstanceEnv` requires a `ReplicaContext`.
    /// For our purposes this is just a wrapper for `RelationalDB`.
    fn replica_ctx(
        relational_db: Arc<RelationalDB>,
        module_http: crate::config::ModuleHttpConfig,
    ) -> Result<(ReplicaContext, tokio::runtime::Runtime)> {
        let (subs, runtime) = ModuleSubscriptions::for_test_new_runtime(relational_db);
        let logger = {
            let _rt = runtime.enter();
            Arc::new(temp_logger())
        };
        Ok((
            ReplicaContext {
                database: Database {
                    id: 0,
                    database_identity: Identity::ZERO,
                    owner_identity: Identity::ZERO,
                    host_type: HostType::Wasm,
                    initial_program: Hash::ZERO,
                    bootstrap_generation: 0,
                },
                replica_id: 0,
                logger,
                subscriptions: subs,
                module_instance_memory_tracker: ModuleInstanceMemoryTracker::new(Identity::ZERO, Arc::new(())),
                module_http,
                procedures_running: Default::default(),
            },
            runtime,
        ))
    }

    /// An `InstanceEnv` used for testing the database syscalls.
    pub(in crate::host) fn instance_env(db: Arc<RelationalDB>) -> Result<(InstanceEnv, tokio::runtime::Runtime)> {
        let (scheduler, _) = Scheduler::open(db.clone());
        let (_, idc_sender) = crate::host::idc_actor::channel(&db.database_identity());
        let (replica_context, runtime) = replica_ctx(db, crate::config::ModuleHttpConfig::default())?;
        Ok((
            InstanceEnv::new(Arc::new(replica_context), scheduler, idc_sender),
            runtime,
        ))
    }

    struct PendingDurability(tokio::sync::watch::Receiver<Option<u64>>);

    impl spacetimedb_durability::Durability for PendingDurability {
        type TxData = crate::db::relational_db::Txdata;

        fn append_tx(&self, _: spacetimedb_durability::PreparedTx<Self::TxData>) {}

        fn durable_tx_offset(&self) -> spacetimedb_durability::DurableOffset {
            self.0.clone().into()
        }

        fn close(&self) -> spacetimedb_durability::Close {
            Box::pin(std::future::ready(*self.0.borrow()))
        }
    }

    #[test]
    fn procedure_confirmation_waits_without_blocking_transactions() -> Result<()> {
        use crate::db::relational_db::Persistence;
        use std::pin::pin;

        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        let (durable, rx) = tokio::sync::watch::channel(None);
        let persistence = Persistence::persistent(
            Arc::new(PendingDurability(rx)),
            Arc::new(|| Ok(Default::default())),
            None,
            TieredStorageConfig::new_for_test(),
            spacetimedb_runtime::Handle::tokio(runtime.handle().clone()),
        );
        let db = Arc::new(TestDB::open_db(
            spacetimedb_durability::EmptyHistory::new(),
            persistence,
            None,
            0,
        )?);
        let (table, _) = create_table_with_index(&db)?;
        let (mut env, _subscription_runtime) = instance_env(db.clone())?;
        env.start_mutable_tx()?;
        env.insert(table, &mut bsatn_row(6)?)?;
        env.commit_mutable_tx()?;
        let confirmation = env.procedure_confirmation();
        let offset = env.take_procedure_tx_offset().unwrap().try_recv()?;
        durable.send_replace(Some(offset - 1));

        runtime.block_on(async {
            tokio::time::pause();
            let mut confirmation = pin!(confirmation);
            assert!(futures::poll!(&mut confirmation).is_pending());

            // A second transaction can commit while confirmation is pending.
            let mut tx = db
                .try_begin_mut_tx(IsolationLevel::Serializable, Workload::Procedure)
                .expect("confirmation must release transaction locks");
            db.insert(&mut tx, table, &bsatn_row(7)?)?;
            db.commit_tx(tx)?;
            assert!(futures::poll!(&mut confirmation).is_pending());

            durable.send_replace(Some(offset));
            confirmation.await?;

            // This read observes the second transaction, which is still unconfirmed.
            env.start_mutable_tx()?;
            env.commit_mutable_tx()?;
            let mut confirmation = pin!(env.procedure_confirmation());
            assert!(futures::poll!(&mut confirmation).is_pending());
            tokio::time::advance(TRANSACTION_CONFIRMATION_TIMEOUT + Duration::from_millis(1)).await;
            let std::task::Poll::Ready(Err(error)) = futures::poll!(confirmation) else {
                panic!("confirmation must time out even while the durability sender is alive");
            };
            assert!(error.to_string().contains("outcome unknown"));
            Ok(())
        })
    }

    #[test]
    fn files_created_in_a_procedure_transaction_record_when_it_started() -> Result<()> {
        let stdb = TestDB::durable_with_files()?;
        let (mut env, _runtime) = instance_env((*stdb).clone())?;
        env.start_time = Timestamp::UNIX_EPOCH;

        let started = env.start_mutable_tx()?;
        let id = env.file_create(b"created in with_tx", None)?;
        let row = crate::db::files::live_file_row(&*env.get_tx()?, id)?.expect("the file exists");
        assert_eq!(row.created_at.0, started);
        assert_ne!(started, env.start_time);
        env.abort_mutable_tx()?;
        Ok(())
    }

    #[test]
    fn a_transaction_may_create_only_so_many_file_bytes() -> Result<()> {
        use crate::db::files::MAX_CREATED_FILE_BYTES;
        let stdb = TestDB::durable_with_files()?;
        let max = stdb.files().expect("files are enabled").limits().max_tx_created_bytes as usize;
        let (mut env, _runtime) = instance_env((*stdb).clone())?;
        let file = |n: usize| vec![n as u8; MAX_CREATED_FILE_BYTES];

        env.start_mutable_tx()?;
        for n in 0..max / MAX_CREATED_FILE_BYTES {
            env.file_create(&file(n), None)?;
        }
        let err = env.file_create(&file(usize::MAX), None).unwrap_err();
        assert!(matches!(err, NodesError::FileTooLarge { .. }), "{err}");
        env.abort_mutable_tx()?;

        // The limit is per transaction.
        env.start_mutable_tx()?;
        env.file_create(&file(usize::MAX), None)?;
        env.abort_mutable_tx()?;
        Ok(())
    }

    #[test]
    fn views_cannot_create_copy_or_delete_files() -> Result<()> {
        use spacetimedb_datastore::locking_tx_datastore::ViewCallInfo;
        use spacetimedb_primitives::ViewId;
        let stdb = TestDB::durable_with_files()?;
        let (mut env, _runtime) = instance_env((*stdb).clone())?;
        env.start_mutable_tx()?;
        let id = env.file_create(b"made by a reducer", None)?;
        env.start_funcall(
            NamespacedIdentifier::from(spacetimedb_schema::identifier::Identifier::new("view".into())?),
            Timestamp::now(),
            FuncCallType::View(ViewCallInfo::anonymous(ViewId(1))),
        );
        let read_only = |result: Result<(), NodesError>| matches!(result, Err(NodesError::ReadOnlyTransaction));
        assert!(read_only(env.file_create(b"made by a view", None).map(drop)));
        assert!(read_only(env.file_copy(id).map(drop)));
        assert!(read_only(env.file_delete(id).map(drop)));
        assert!(env.file_metadata(id)?.is_some(), "views can still read files");
        env.abort_mutable_tx()?;
        Ok(())
    }

    #[test]
    fn views_that_read_a_file_are_refreshed_only_when_that_file_changes() -> Result<()> {
        use spacetimedb_datastore::locking_tx_datastore::ViewCallInfo;
        use spacetimedb_primitives::ViewId;
        let stdb = TestDB::durable_with_files()?;
        let db: Arc<RelationalDB> = (*stdb).clone();
        let files = stdb.files().unwrap();
        let (mut env, _runtime) = instance_env(db.clone())?;
        env.start_mutable_tx()?;
        let id = env.file_create(b"watched", None)?;
        let view = ViewCallInfo::anonymous(ViewId(1));
        env.start_funcall(
            NamespacedIdentifier::from(spacetimedb_schema::identifier::Identifier::new("view".into())?),
            Timestamp::now(),
            FuncCallType::View(view.clone()),
        );
        assert!(env.file_metadata(id)?.is_some());
        db.commit_tx(env.tx.take()?)?;

        let now = Timestamp::now();
        let mut tx = begin_mut_tx(&db);
        crate::db::files::create_file(files, &mut tx, b"unrelated", None, now)?;
        assert!(!tx.views_for_refresh()?.any(|dependency| dependency == &view));
        crate::db::files::delete_file(&db, &mut tx, id)?;
        assert!(tx.views_for_refresh()?.any(|dependency| dependency == &view));
        let _ = db.rollback_mut_tx(tx);
        Ok(())
    }

    #[test]
    fn anonymous_procedure_transactions_are_labeled_as_procedure() -> Result<()> {
        let db = relational_db()?;
        let (mut env, _runtime) = instance_env(db)?;

        env.start_mutable_tx()?;
        let workload = env.get_tx()?.ctx.workload();
        assert!(matches!(workload, WorkloadType::Procedure));
        env.abort_mutable_tx()?;

        Ok(())
    }

    #[test]
    fn module_http_config_disables_requests() -> Result<()> {
        let db = relational_db()?;
        let (scheduler, _) = Scheduler::open(db.clone());
        let (_, idc_sender) = crate::host::idc_actor::channel(&db.database_identity());
        let (replica_context, _runtime) = replica_ctx(
            db,
            crate::config::ModuleHttpConfig {
                enabled: false,
                ..Default::default()
            },
        )?;
        let mut env = InstanceEnv::new(Arc::new(replica_context), scheduler, idc_sender);
        let request = st_http::Request {
            method: st_http::Method::Get,
            headers: std::iter::empty().collect(),
            timeout: None,
            uri: "https://example.com".to_owned(),
            version: st_http::Version::Http11,
        };

        match env.http_request(request, bytes::Bytes::new()) {
            Err(NodesError::HttpError(message)) => assert_eq!(message, MODULE_HTTP_DISABLED_ERROR),
            _ => panic!("module HTTP request was not rejected by configuration"),
        }

        Ok(())
    }

    #[test]
    fn module_http_allows_listed_private_endpoints() -> Result<()> {
        use crate::config::{AllowPrivateConfig, ModuleHttpConfig, PrivateTarget};
        use std::io::{Read, Write};

        let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
        let port = listener.local_addr()?.port();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut request = [0u8; 1024];
                let _ = stream.read(&mut request);
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
            }
        });
        let get = |env: &mut InstanceEnv, runtime: &tokio::runtime::Runtime, url: String| {
            let request = st_http::Request {
                method: st_http::Method::Get,
                headers: std::iter::empty().collect(),
                timeout: None,
                uri: url,
                version: st_http::Version::Http11,
            };
            runtime.block_on(async { env.http_request(request, bytes::Bytes::new())?.await })
        };
        let env_with = |allow_private: Vec<AllowPrivateConfig>| -> Result<(InstanceEnv, tokio::runtime::Runtime)> {
            let db = relational_db()?;
            let (scheduler, _) = Scheduler::open(db.clone());
            let (_, idc_sender) = crate::host::idc_actor::channel(&db.database_identity());
            let config = ModuleHttpConfig {
                enabled: true,
                allow_private,
            };
            let (replica_context, runtime) = replica_ctx(db, config)?;
            Ok((
                InstanceEnv::new(Arc::new(replica_context), scheduler, idc_sender),
                runtime,
            ))
        };
        let is_blocked = |result: Result<(st_http::Response, bytes::Bytes), NodesError>| matches!(result, Err(NodesError::HttpError(message)) if message == BLOCKED_HTTP_ADDRESS_ERROR);
        let target: PrivateTarget = format!("127.0.0.1:{port}").parse().unwrap();

        // An entry scoped to a different database does not apply to this database.
        let (mut other_env, other_runtime) = env_with(vec![AllowPrivateConfig {
            database: Some(Identity::ONE),
            targets: vec![target, "10.0.5.0/24".parse().unwrap()],
        }])?;
        assert!(is_blocked(get(
            &mut other_env,
            &other_runtime,
            "http://10.0.5.1/".to_owned(),
        )));
        #[cfg(not(feature = "allow_loopback_http_for_tests"))]
        assert!(is_blocked(get(
            &mut other_env,
            &other_runtime,
            format!("http://127.0.0.1:{port}/"),
        )));

        // An entry scoped to this database's exact identity allows its endpoint.
        let db = relational_db()?;
        let db_id = db.database_identity();
        let (scheduler, _) = Scheduler::open(db.clone());
        let (_, idc_sender) = crate::host::idc_actor::channel(&db_id);
        let (replica_context, scoped_runtime) = replica_ctx(
            db,
            ModuleHttpConfig {
                enabled: true,
                allow_private: vec![AllowPrivateConfig {
                    database: Some(db_id),
                    targets: vec![target],
                }],
            },
        )?;
        let mut scoped_env = InstanceEnv::new(Arc::new(replica_context), scheduler, idc_sender);
        let (response, body) = get(&mut scoped_env, &scoped_runtime, format!("http://127.0.0.1:{port}/"))?;
        assert_eq!(response.code, 200);
        assert_eq!(&body[..], b"ok");

        // A host-wide entry (database = None) allows the listed endpoint while keeping other targets blocked.
        let (mut env, runtime) = env_with(vec![AllowPrivateConfig {
            database: None,
            targets: vec![target],
        }])?;
        let (response, body) = get(&mut env, &runtime, format!("http://127.0.0.1:{port}/"))?;
        assert_eq!(response.code, 200);
        assert_eq!(&body[..], b"ok");

        let blocked_urls = vec![
            "http://10.0.0.1/".to_owned(),
            "http://169.254.169.254/latest/meta-data/".to_owned(),
            #[cfg(not(feature = "allow_loopback_http_for_tests"))]
            format!("http://127.0.0.1:{}/", port.wrapping_add(1).max(1)),
        ];

        for url in blocked_urls {
            assert!(is_blocked(get(&mut env, &runtime, url.clone())), "{url}");
        }

        let _ = server.join();
        Ok(())
    }

    #[test]
    fn module_http_enforces_allow_private_on_redirects() -> Result<()> {
        use crate::config::{AllowPrivateConfig, ModuleHttpConfig, PrivateTarget};
        use std::io::{Read, Write};

        let target_listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
        let target_port = target_listener.local_addr()?.port();
        let target_server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = target_listener.accept() {
                let mut req = [0u8; 1024];
                let _ = stream.read(&mut req);
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nallowed");
            }
        });

        #[cfg(not(feature = "allow_loopback_http_for_tests"))]
        let unlisted_port = {
            let unused_listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
            unused_listener.local_addr()?.port()
        };

        let redirect_listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
        let redirect_port = redirect_listener.local_addr()?.port();
        let redirect_locations = vec![
            "http://169.254.169.254/latest/meta-data/".to_owned(),
            "http://10.0.0.1/secret".to_owned(),
            #[cfg(not(feature = "allow_loopback_http_for_tests"))]
            format!("http://127.0.0.1:{unlisted_port}/"),
            format!("http://127.0.0.1:{target_port}/ok"),
        ];
        let blocked_count = redirect_locations.len() - 1;
        let redirect_server = std::thread::spawn(move || {
            for location in redirect_locations {
                let Ok((mut stream, _)) = redirect_listener.accept() else {
                    break;
                };
                let mut req = [0u8; 1024];
                let _ = stream.read(&mut req);
                let response = format!(
                    "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });

        let db = relational_db()?;
        let (scheduler, _) = Scheduler::open(db.clone());
        let (_, idc_sender) = crate::host::idc_actor::channel(&db.database_identity());
        let allow_targets: Vec<PrivateTarget> = vec![
            format!("127.0.0.1:{redirect_port}").parse().unwrap(),
            format!("127.0.0.1:{target_port}").parse().unwrap(),
        ];
        let (replica_context, runtime) = replica_ctx(
            db,
            ModuleHttpConfig {
                enabled: true,
                allow_private: vec![AllowPrivateConfig {
                    database: None,
                    targets: allow_targets,
                }],
            },
        )?;
        let mut env = InstanceEnv::new(Arc::new(replica_context), scheduler, idc_sender);
        let get = |env: &mut InstanceEnv| {
            let request = st_http::Request {
                method: st_http::Method::Get,
                headers: std::iter::empty().collect(),
                timeout: None,
                uri: format!("http://127.0.0.1:{redirect_port}/"),
                version: st_http::Version::Http11,
            };
            runtime.block_on(async { env.http_request(request, bytes::Bytes::new())?.await })
        };

        for idx in 0..blocked_count {
            match get(&mut env) {
                Err(NodesError::HttpError(message)) => {
                    assert!(
                        message.contains(BLOCKED_HTTP_ADDRESS_ERROR),
                        "redirect case {idx} should fail with blocked-address error, got: {message}"
                    );
                }
                Ok((resp, _)) => panic!("redirect case {idx} should have been refused, got HTTP {}", resp.code),
                Err(other) => panic!("redirect case {idx} failed with unexpected error: {other:?}"),
            }
        }

        // Redirect to a second explicitly allowed private endpoint succeeds.
        let (response, body) = get(&mut env)?;
        assert_eq!(response.code, 200);
        assert_eq!(&body[..], b"allowed");

        let _ = redirect_server.join();
        let _ = target_server.join();
        Ok(())
    }

    #[test]
    fn filtered_dns_resolver_allows_only_configured_networks() {
        use crate::config::PrivateTarget;

        let resolved = [
            SocketAddr::from(([10, 0, 5, 7], 0)),
            SocketAddr::from(([169, 254, 169, 254], 0)),
            SocketAddr::from(([192, 168, 1, 10], 0)),
            SocketAddr::from(([93, 184, 216, 34], 0)),
        ];

        // With no allow-list, only the public address survives.
        let (public_only, saw_public) = filter_resolved_addrs(resolved.into_iter(), &[], true);
        assert_eq!(public_only, vec![SocketAddr::from(([93, 184, 216, 34], 0))]);
        assert!(saw_public);

        // An endpoint entry never allows a DNS-resolved address because DNS has no port.
        let endpoint: PrivateTarget = "10.0.5.7:9000".parse().unwrap();
        let (with_endpoint, saw_public) = filter_resolved_addrs(resolved.into_iter(), &[endpoint], true);
        assert_eq!(with_endpoint, vec![SocketAddr::from(([93, 184, 216, 34], 0))]);
        assert!(saw_public);

        // A network entry allows matching private addresses while keeping others and metadata blocked;
        // mixed public+private answers still flag `saw_public` so subsequent redirects cannot hop to private targets.
        let network: PrivateTarget = "10.0.5.0/24".parse().unwrap();
        let (with_network, saw_public) = filter_resolved_addrs(resolved.into_iter(), &[network], true);
        assert_eq!(
            with_network,
            vec![
                SocketAddr::from(([10, 0, 5, 7], 0)),
                SocketAddr::from(([93, 184, 216, 34], 0)),
            ]
        );
        assert!(saw_public);

        // A private-only resolution does not set `saw_public`, permitting private-to-private redirects.
        let (private_only, saw_public) =
            filter_resolved_addrs([SocketAddr::from(([10, 0, 5, 7], 0))].into_iter(), &[network], true);
        assert_eq!(private_only, vec![SocketAddr::from(([10, 0, 5, 7], 0))]);
        assert!(!saw_public);

        // After a public hop (`allow_private == false`), even configured private networks are refused.
        let (after_public, saw_public) = filter_resolved_addrs(resolved.into_iter(), &[network], false);
        assert_eq!(after_public, vec![SocketAddr::from(([93, 184, 216, 34], 0))]);
        assert!(saw_public);

        // Public-origin redirects into an allow-listed private endpoint are refused,
        // while private-to-private redirects between allow-listed endpoints remain permitted.
        let private_url = reqwest::Url::parse("http://10.0.5.7:9000/kms").unwrap();
        assert!(should_allow_redirect(&private_url, &[endpoint], true));
        assert!(!should_allow_redirect(&private_url, &[endpoint], false));

        // Hard-denied cloud metadata (Alibaba `100.100.100.200`, Oracle `fd00:c1::a9fe:a9fe`,
        // AWS EC2 `fd00:ec2::254`, GCP `fd20:ce::254`), multicast, and IPv4-compatible IPv6
        // are always rejected at runtime (both DNS-resolved and literal URLs), even with an empty
        // `allow_private` list.
        let hard_denied = [
            IpAddr::V4(Ipv4Addr::new(100, 100, 100, 200)),
            IpAddr::V6(Ipv6Addr::new(0xfd00, 0x00c1, 0, 0, 0, 0, 0xa9fe, 0xa9fe)),
            IpAddr::V6(Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254)),
            IpAddr::V6(Ipv6Addr::new(0xfd20, 0x00ce, 0, 0, 0, 0, 0, 0x0254)),
            IpAddr::V4(Ipv4Addr::new(224, 0, 0, 1)),
            IpAddr::V6(Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 1)),
            IpAddr::V6(Ipv6Addr::new(0, 0, 0, 0, 0, 0, 0x0102, 0x0304)),
        ];
        let ula_subnet: PrivateTarget = "fd12:3456::/32".parse().unwrap();
        for ip in hard_denied {
            let (filtered, saw_public) =
                filter_resolved_addrs([SocketAddr::new(ip, 0)].into_iter(), &[ula_subnet], true);
            assert!(filtered.is_empty(), "hard-denied {ip} must be dropped from DNS answers");
            assert!(!saw_public, "hard-denied {ip} must not classify as public");
            let url = match ip {
                IpAddr::V4(v4) => reqwest::Url::parse(&format!("http://{v4}:80/")).unwrap(),
                IpAddr::V6(v6) => reqwest::Url::parse(&format!("http://[{v6}]:80/")).unwrap(),
            };
            assert!(is_blocked_ip_literal(&url), "hard-denied {url} must be blocked");
            assert!(
                !should_allow_redirect(&url, &[], true),
                "hard-denied {url} must be refused on redirect even with empty allow_private"
            );
        }

        // Resolver-driven public-hop transition: feeding a public DNS answer through
        // `FilteredDnsResolver::apply_resolved_addrs` clears `allow_private_hops` so a subsequent
        // redirect into an allow-listed private address is refused on the same request state.
        let allow_private_hops = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let priv_net: PrivateTarget = "10.0.5.0/24".parse().unwrap();
        let resolver = FilteredDnsResolver {
            allowed: Arc::from([priv_net]),
            allow_private_hops: allow_private_hops.clone(),
        };
        let priv_addr = SocketAddr::from(([10, 0, 5, 9], 0));
        let pub_addr = SocketAddr::from(([93, 184, 216, 34], 0));
        // Private-only resolution keeps private hops enabled.
        assert_eq!(
            resolver.apply_resolved_addrs([priv_addr].into_iter()).unwrap(),
            vec![priv_addr]
        );
        assert!(allow_private_hops.load(std::sync::atomic::Ordering::Acquire));
        // A public (or mixed public+private) DNS answer clears `allow_private_hops`.
        let resolved = resolver
            .apply_resolved_addrs([priv_addr, pub_addr].into_iter())
            .unwrap();
        assert_eq!(resolved, vec![priv_addr, pub_addr]);
        assert!(!allow_private_hops.load(std::sync::atomic::Ordering::Acquire));
        // Subsequent private-only resolution and private literal redirects are now refused.
        assert!(resolver.apply_resolved_addrs([priv_addr].into_iter()).is_err());
        let priv_url = reqwest::Url::parse("http://10.0.5.9:8080/secret").unwrap();
        assert!(!should_allow_redirect(
            &priv_url,
            &[priv_net],
            allow_private_hops.load(std::sync::atomic::Ordering::Acquire),
        ));
    }

    #[cfg(not(feature = "allow_loopback_http_for_tests"))]
    #[test]
    fn module_http_blocks_keepalive_redirect_reuse_after_public_hop() -> Result<()> {
        use crate::config::PrivateTarget;
        use std::io::{Read, Write};
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        // Keep-alive private server: `/hop1` redirects to an intermediate hop while keeping the TCP
        // connection open (`Connection: keep-alive`), and `/secret` counts any bypassed second hit.
        let priv_listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
        let priv_port = priv_listener.local_addr()?.port();
        let pub_listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
        let pub_port = pub_listener.local_addr()?.port();
        let secret_hits = Arc::new(AtomicUsize::new(0));
        let secret_hits_server = secret_hits.clone();
        let allow_private_hops = Arc::new(AtomicBool::new(true));
        let allow_private_hops_bounce = allow_private_hops.clone();

        let priv_server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = priv_listener.accept() {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0u8; 2048];
                if let Ok(n) = stream.read(&mut buf)
                    && n > 0
                {
                    let resp = format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{pub_port}/bounce\r\nContent-Length: 0\r\nConnection: keep-alive\r\n\r\n"
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                }
                // Wait briefly to detect whether the client reuses this keep-alive connection for `/secret`.
                if let Ok(n) = stream.read(&mut buf)
                    && n > 0
                {
                    secret_hits_server.fetch_add(1, Ordering::SeqCst);
                    let _ =
                        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\nleaked");
                }
            }
        });

        let pub_server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = pub_listener.accept() {
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf);
                // Simulate that this intermediate hop traversed a public address, disabling
                // private allow-list exceptions for subsequent hops before redirecting back.
                allow_private_hops_bounce.store(false, Ordering::Release);
                let resp = format!(
                    "HTTP/1.1 302 Found\r\nLocation: http://localhost:{priv_port}/secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let rt = tokio::runtime::Runtime::new()?;
        let allowed: Arc<[PrivateTarget]> = vec!["127.0.0.1/32".parse().unwrap()].into();
        let resolver = Arc::new(FilteredDnsResolver::allowing(
            allowed.clone(),
            allow_private_hops.clone(),
        ));
        let client = build_module_http_client(allowed, allow_private_hops, resolver)?;
        let res = rt.block_on(client.get(format!("http://localhost:{priv_port}/hop1")).send());
        let err = res.expect_err("redirect back to private host after public hop must be refused");
        assert!(
            format!("{err:?}").contains(BLOCKED_HTTP_ADDRESS_ERROR),
            "unexpected error: {err:?}"
        );
        let _ = pub_server.join();
        let _ = priv_server.join();
        assert_eq!(
            secret_hits.load(Ordering::SeqCst),
            0,
            "private server must not receive a second request over a reused keep-alive socket"
        );
        Ok(())
    }

    #[cfg(not(feature = "allow_loopback_http_for_tests"))]
    #[test]
    fn module_http_dns_resolution_requires_network_entry() -> Result<()> {
        use crate::config::{AllowPrivateConfig, ModuleHttpConfig, PrivateTarget};
        use std::io::{Read, Write};

        let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
        let port = listener.local_addr()?.port();
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req = [0u8; 1024];
                let _ = stream.read(&mut req);
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\ndns-ok");
            }
        });

        let get_localhost = |targets: Vec<PrivateTarget>| -> Result<(st_http::Response, bytes::Bytes), NodesError> {
            let db = relational_db().unwrap();
            let (scheduler, _) = Scheduler::open(db.clone());
            let (_, idc_sender) = crate::host::idc_actor::channel(&db.database_identity());
            let (replica_context, runtime) = replica_ctx(
                db,
                ModuleHttpConfig {
                    enabled: true,
                    allow_private: vec![AllowPrivateConfig {
                        database: None,
                        targets,
                    }],
                },
            )
            .unwrap();
            let mut env = InstanceEnv::new(Arc::new(replica_context), scheduler, idc_sender);
            let request = st_http::Request {
                method: st_http::Method::Get,
                headers: std::iter::empty().collect(),
                timeout: None,
                uri: format!("http://localhost:{port}/"),
                version: st_http::Version::Http11,
            };
            runtime.block_on(async { env.http_request(request, bytes::Bytes::new())?.await })
        };

        // An endpoint entry does not authorize DNS-resolved host names.
        match get_localhost(vec![format!("127.0.0.1:{port}").parse().unwrap()]) {
            Err(NodesError::HttpError(message)) => {
                assert!(
                    message.contains(BLOCKED_HTTP_ADDRESS_ERROR),
                    "expected blocked-address error, got: {message}"
                );
            }
            Ok((resp, _)) => panic!(
                "expected localhost with endpoint-only allow-list to fail, got HTTP {}",
                resp.code
            ),
            Err(other) => panic!("expected localhost with endpoint-only allow-list to fail, got: {other:?}"),
        }

        // A /32 network entry authorizes the resolved 127.0.0.1 address (and filters out ::1).
        let (response, body) = get_localhost(vec!["127.0.0.1/32".parse().unwrap()])?;
        assert_eq!(response.code, 200);
        assert_eq!(&body[..], b"dns-ok");

        let _ = server.join();
        Ok(())
    }

    /// An in-memory `RelationalDB` for testing.
    /// It does not persist data to disk.
    fn relational_db() -> Result<Arc<RelationalDB>> {
        let TestDB { db, .. } = TestDB::in_memory()?;
        Ok(db)
    }

    fn bind_test_environment(env: &mut InstanceEnv) -> Result<spacetimedb_datastore::traits::Program> {
        use spacetimedb_lib::db::raw_def::v10::{
            RawEnvVarTypeV10, RawEnvironmentDeclarationV10, RawModuleDefV10Builder,
        };
        let mut builder = RawModuleDefV10Builder::new();
        builder.add_environment(
            [("A", false), ("MISSING", true)]
                .into_iter()
                .map(|(name, optional)| RawEnvironmentDeclarationV10 {
                    name: name.into(),
                    ty: RawEnvVarTypeV10::String,
                    optional,
                })
                .collect(),
        );
        let module: spacetimedb_schema::def::ModuleDef = builder.finish().try_into()?;
        let program = spacetimedb_datastore::traits::Program::from_bytes(
            spacetimedb_datastore::system_tables::ModuleKind::WASM,
            b"environment-unit-test".as_slice(),
        );
        env.bind_environment_module(program.hash, Arc::new(module));
        Ok(program)
    }

    #[test]
    fn environment_reads_use_active_transaction_and_track_missing_view_dependency() -> Result<()> {
        use crate::db::environment;
        use spacetimedb_datastore::locking_tx_datastore::ViewCallInfo;
        use spacetimedb_primitives::ViewId;
        use std::collections::BTreeMap;
        let db = relational_db()?;
        let (mut env, _runtime) = instance_env(db.clone())?;
        let program = bind_test_environment(&mut env)?;
        let schema = env.environment_module.as_ref().unwrap().1.environment().clone();
        env.start_funcall(
            NamespacedIdentifier::from(spacetimedb_schema::identifier::Identifier::new("root".into())?),
            Timestamp::now(),
            FuncCallType::Reducer,
        );
        assert!(matches!(env.env_get("A"), Err(NodesError::NotInTransaction)));
        let mut tx = begin_mut_tx(&db);
        db.update_program(&mut tx, program)?;
        environment::replace(
            &db,
            &mut tx,
            &schema,
            &BTreeMap::from([("A".into(), "uncommitted".into())]),
        )?;
        env.tx.set_raw(tx);
        assert_eq!(env.env_get("A")?.as_deref(), Some("uncommitted"));
        assert!(env.env_get("UNDECLARED").is_err());
        let view = ViewCallInfo::anonymous(ViewId(88));
        env.start_funcall(
            NamespacedIdentifier::from(spacetimedb_schema::identifier::Identifier::new("view".into())?),
            Timestamp::now(),
            FuncCallType::View(view.clone()),
        );
        assert_eq!(env.env_get("MISSING")?, None);
        let tx = env.tx.take()?;
        db.commit_tx(tx)?;
        let mut tx = begin_mut_tx(&db);
        environment::replace(
            &db,
            &mut tx,
            &schema,
            &BTreeMap::from([("A".into(), "uncommitted".into()), ("MISSING".into(), "".into())]),
        )?;
        assert!(tx.views_for_refresh()?.any(|dependency| dependency == &view));
        let (_, metrics, reducer) = db.rollback_mut_tx(tx);
        db.report_mut_tx_metrics(reducer, metrics, None);
        env.start_funcall(
            NamespacedIdentifier::from(spacetimedb_schema::identifier::Identifier::new("procedure".into())?),
            Timestamp::now(),
            FuncCallType::Procedure,
        );
        assert_eq!(env.env_get("MISSING")?, None);
        assert!(matches!(env.env_get("A=B"), Err(NodesError::InvalidEnvironmentKey)));
        Ok(())
    }

    #[test]
    fn environment_rejects_submodules_finished_calls_and_replaced_programs() -> Result<()> {
        use crate::db::environment;
        use spacetimedb_datastore::traits::Program;
        use std::collections::BTreeMap;
        let db = relational_db()?;
        let (mut env, _runtime) = instance_env(db.clone())?;
        let program = bind_test_environment(&mut env)?;
        let schema = env.environment_module.as_ref().unwrap().1.environment().clone();
        let mut tx = begin_mut_tx(&db);
        db.update_program(&mut tx, program)?;
        environment::replace(
            &db,
            &mut tx,
            &schema,
            &BTreeMap::from([("A".into(), "old-value".into())]),
        )?;
        db.commit_tx(tx)?;
        assert!(env.env_get("A").is_err());
        env.start_funcall(
            NamespacedIdentifier::from(spacetimedb_schema::identifier::Identifier::new("procedure".into())?),
            Timestamp::now(),
            FuncCallType::Procedure,
        );
        assert_eq!(env.env_get("A")?.as_deref(), Some("old-value"));
        let previous = env.swap_func_context(
            Some(NamespacedIdentifier::from_segments(vec![
                spacetimedb_schema::identifier::Identifier::new("child".into())?,
                spacetimedb_schema::identifier::Identifier::new("view".into())?,
            ])),
            FuncCallType::Procedure,
        );
        assert!(env.env_get("A").is_err());
        env.swap_func_context(previous.0, previous.1);
        assert_eq!(env.env_get("A")?.as_deref(), Some("old-value"));
        env.finish_funcall();
        assert!(env.env_get("A").is_err());
        env.start_funcall(
            NamespacedIdentifier::from(spacetimedb_schema::identifier::Identifier::new("procedure".into())?),
            Timestamp::now(),
            FuncCallType::Procedure,
        );
        let mut tx = begin_mut_tx(&db);
        let newer = Program::from_bytes(
            spacetimedb_datastore::system_tables::ModuleKind::WASM,
            b"new-code".as_slice(),
        );
        db.update_program(&mut tx, newer)?;
        environment::replace(
            &db,
            &mut tx,
            &schema,
            &BTreeMap::from([("A".into(), "new-secret".into())]),
        )?;
        db.commit_tx(tx)?;
        assert!(env.env_get("A").is_err());
        env.start_mutable_tx()?;
        assert!(env.env_get("A").is_err());
        let tx = env.take_mutable_tx_for_commit()?;
        env.rollback_procedure_tx(tx);
        Ok(())
    }

    #[test]
    fn module_cannot_access_environment_by_guessed_table_and_index_ids() -> Result<()> {
        use spacetimedb_datastore::system_tables::ST_ENV_ID;
        let db = relational_db()?;
        let (env, _runtime) = instance_env(db.clone())?;
        let mut slot = env.tx.clone();
        let protected = [(ST_ENV_ID, "st_env", to_vec("TOKEN")?)];
        let tx = begin_mut_tx(&db);
        let (tx, result) = slot.set(tx, || -> Result<()> {
            for (table, name, point) in &protected {
                // Host lookup remains available, independently of module lookup.
                let (index, index_name) = {
                    let tx = env.get_tx()?;
                    let schema = db.schema_for_table_mut(&tx, *table)?;
                    let index = &schema.indexes[0];
                    (index.index_id, index.index_name.to_string())
                };
                assert!(matches!(env.table_id_from_name(name), Err(NodesError::TableNotFound)));
                assert!(matches!(
                    env.index_id_from_name(&index_name),
                    Err(NodesError::IndexNotFound)
                ));
                assert!(matches!(env.insert(*table, &mut []), Err(NodesError::TableNotFound)));
                assert!(matches!(
                    env.update(*table, index, &mut []),
                    Err(NodesError::TableNotFound)
                ));
                assert!(matches!(env.clear(*table), Err(NodesError::TableNotFound)));
                assert!(matches!(
                    env.datastore_table_row_count(*table),
                    Err(NodesError::TableNotFound)
                ));
                assert!(matches!(
                    env.datastore_table_scan_bsatn_chunks(&mut ChunkPool::default(), *table),
                    Err(NodesError::TableNotFound)
                ));
                assert!(matches!(
                    env.datastore_delete_all_by_eq_bsatn(*table, &[]),
                    Err(NodesError::TableNotFound)
                ));
                assert!(matches!(
                    env.datastore_index_scan_point_bsatn_chunks(&mut ChunkPool::default(), index, point),
                    Err(NodesError::TableNotFound)
                ));
                assert!(matches!(
                    env.datastore_delete_by_index_scan_point_bsatn(index, point),
                    Err(NodesError::TableNotFound)
                ));
                let bound = to_vec(&Bound::<AlgebraicValue>::Unbounded)?;
                assert!(matches!(
                    env.datastore_index_scan_range_bsatn_chunks(
                        &mut ChunkPool::default(),
                        index,
                        &[],
                        0.into(),
                        &bound,
                        &bound
                    ),
                    Err(NodesError::TableNotFound)
                ));
                assert!(matches!(
                    env.datastore_delete_by_index_scan_range_bsatn(index, &[], 0.into(), &bound, &bound),
                    Err(NodesError::TableNotFound)
                ));
            }
            Ok(())
        });
        let _ = db.rollback_mut_tx(tx);
        result
    }

    /// Generate a `ProductValue` for use in [create_table_with_index]
    fn product_row(i: usize) -> ProductValue {
        let str = i.to_string();
        let str = str.repeat(i);
        let id = i as u64;
        product!(id, str)
    }

    /// Generate a BSATN encoded row for use in [create_table_with_index]
    fn bsatn_row(i: usize) -> Result<Vec<u8>> {
        Ok(to_vec(&product_row(i))?)
    }

    /// Instantiate the following table:
    ///
    /// ```text
    /// id | str
    /// -- | ---
    /// 1  | "1"
    /// 2  | "22"
    /// 3  | "333"
    /// 4  | "4444"
    /// 5  | "55555"
    /// ```
    ///
    /// with an index on `id`.
    fn create_table_with_index(db: &RelationalDB) -> Result<(TableId, IndexId)> {
        let table_id = db.create_table_for_test(
            "t",
            &[("id", AlgebraicType::U64), ("str", AlgebraicType::String)],
            &[0.into()],
        )?;
        let index_id = with_read_only(db, |tx| {
            db.schema_for_table(tx, table_id)?
                .indexes
                .iter()
                .find(|schema| {
                    schema
                        .index_algorithm
                        .columns()
                        .as_singleton()
                        .is_some_and(|col_id| col_id.idx() == 0)
                })
                .map(|schema| schema.index_id)
                .ok_or_else(|| anyhow!("Index not found for ColId `{}`", 0))
        })?;
        with_auto_commit(db, |tx| -> Result<_> {
            for i in 1..=5 {
                db.insert(tx, table_id, &bsatn_row(i)?)?;
            }
            Ok(())
        })?;
        Ok((table_id, index_id))
    }

    fn create_table_with_unique_index(db: &RelationalDB) -> Result<(TableId, IndexId)> {
        let table_id = db.create_table_for_test_with_the_works(
            "t",
            &[("id", AlgebraicType::U64), ("str", AlgebraicType::String)],
            &[0.into()],
            &[0.into()],
            StAccess::Public,
        )?;
        let index_id = with_read_only(db, |tx| {
            db.schema_for_table(tx, table_id)?
                .indexes
                .iter()
                .find(|schema| {
                    schema
                        .index_algorithm
                        .columns()
                        .as_singleton()
                        .is_some_and(|col_id| col_id.idx() == 0)
                })
                .map(|schema| schema.index_id)
                .ok_or_else(|| anyhow!("Index not found for ColId `{}`", 0))
        })?;
        with_auto_commit(db, |tx| -> Result<_> {
            for i in 1..=5 {
                db.insert(tx, table_id, &bsatn_row(i)?)?;
            }
            Ok(())
        })?;
        Ok((table_id, index_id))
    }

    #[test]
    fn blocks_each_rfc6890_ipv4_range() {
        // RFC 6890 §2.2.2 tables 1-18.
        let block_loopback = !cfg!(feature = "allow_loopback_http_for_tests");
        let cases = [
            // Table 1: This host on this network (0.0.0.0/8).
            (Ipv4Addr::new(0, 0, 0, 1), true),
            // Table 2: Private-Use (10.0.0.0/8).
            (Ipv4Addr::new(10, 255, 255, 255), true),
            // Table 3: Shared Address Space (100.64.0.0/10).
            (Ipv4Addr::new(100, 127, 255, 255), true),
            // Table 4: Loopback (127.0.0.0/8).
            (Ipv4Addr::new(127, 0, 0, 1), block_loopback),
            // Table 5: Link Local (169.254.0.0/16).
            (Ipv4Addr::new(169, 254, 255, 255), true),
            // Table 6: Private-Use (172.16.0.0/12).
            (Ipv4Addr::new(172, 31, 255, 255), true),
            // Table 7: IETF Protocol Assignments (192.0.0.0/24).
            (Ipv4Addr::new(192, 0, 0, 255), true),
            // Table 8: Documentation (TEST-NET-1) (192.0.2.0/24).
            (Ipv4Addr::new(192, 0, 2, 1), true),
            // Table 9: AS112-v4 (192.31.196.0/24).
            (Ipv4Addr::new(192, 31, 196, 1), true),
            // Table 10: AMT (192.52.193.0/24).
            (Ipv4Addr::new(192, 52, 193, 1), true),
            // Table 11: 6to4 Relay Anycast (192.88.99.0/24).
            (Ipv4Addr::new(192, 88, 99, 1), true),
            // Table 12: Private-Use (192.168.0.0/16).
            (Ipv4Addr::new(192, 168, 255, 255), true),
            // Table 13: Direct Delegation AS112 Service (192.175.48.0/24).
            (Ipv4Addr::new(192, 175, 48, 1), true),
            // Table 14: Benchmarking (198.18.0.0/15).
            (Ipv4Addr::new(198, 19, 255, 255), true),
            // Table 15: Documentation (TEST-NET-2) (198.51.100.0/24).
            (Ipv4Addr::new(198, 51, 100, 1), true),
            // Table 16: Documentation (TEST-NET-3) (203.0.113.0/24).
            (Ipv4Addr::new(203, 0, 113, 1), true),
            // Table 17: Reserved (240.0.0.0/4).
            (Ipv4Addr::new(240, 0, 0, 1), true),
            // Table 18: Limited Broadcast (255.255.255.255/32).
            (Ipv4Addr::new(255, 255, 255, 255), true),
        ];

        for (addr, expected_blocked) in cases {
            assert_eq!(
                is_blocked_ip(IpAddr::V4(addr)),
                expected_blocked,
                "unexpected block decision for {addr}"
            );
        }
    }

    #[test]
    fn blocks_ip_literal_hosts_in_urls() {
        let block_loopback = !cfg!(feature = "allow_loopback_http_for_tests");
        assert_eq!(
            is_blocked_ip_literal(&reqwest::Url::parse("http://127.0.0.1:80/").unwrap()),
            block_loopback
        );
        assert_eq!(
            is_blocked_ip_literal(&reqwest::Url::parse("http://[::1]:80/").unwrap()),
            block_loopback
        );
        assert!(is_blocked_ip_literal(
            &reqwest::Url::parse("http://10.0.0.1:80/").unwrap()
        ));
        assert!(is_blocked_ip_literal(
            &reqwest::Url::parse("http://[fc00::1]:80/").unwrap()
        ));
        assert!(!is_blocked_ip_literal(
            &reqwest::Url::parse("http://8.8.8.8:80/").unwrap()
        ));
        assert!(!is_blocked_ip_literal(
            &reqwest::Url::parse("http://example.com:80/").unwrap()
        ));
    }

    #[test]
    fn blocks_rfc6890_ipv4_range_endpoints() {
        // RFC 6890 §2.2.2 tables 1-18, checked at each range's low/high endpoints.
        let block_loopback = !cfg!(feature = "allow_loopback_http_for_tests");
        let ranges = [
            // Table 1: This host on this network (0.0.0.0/8).
            (
                "this-host-on-this-network",
                Ipv4Addr::new(0, 0, 0, 0),
                Ipv4Addr::new(0, 255, 255, 255),
                true,
            ),
            // Table 2: Private-Use (10.0.0.0/8).
            (
                "private-use-10",
                Ipv4Addr::new(10, 0, 0, 0),
                Ipv4Addr::new(10, 255, 255, 255),
                true,
            ),
            // Table 3: Shared Address Space (100.64.0.0/10).
            (
                "shared-address-space",
                Ipv4Addr::new(100, 64, 0, 0),
                Ipv4Addr::new(100, 127, 255, 255),
                true,
            ),
            // Table 4: Loopback (127.0.0.0/8).
            (
                "loopback",
                Ipv4Addr::new(127, 0, 0, 0),
                Ipv4Addr::new(127, 255, 255, 255),
                block_loopback,
            ),
            // Table 5: Link Local (169.254.0.0/16).
            (
                "link-local",
                Ipv4Addr::new(169, 254, 0, 0),
                Ipv4Addr::new(169, 254, 255, 255),
                true,
            ),
            // Table 6: Private-Use (172.16.0.0/12).
            (
                "private-use-172",
                Ipv4Addr::new(172, 16, 0, 0),
                Ipv4Addr::new(172, 31, 255, 255),
                true,
            ),
            // Table 7: IETF Protocol Assignments (192.0.0.0/24).
            (
                "ietf-protocol-assignments",
                Ipv4Addr::new(192, 0, 0, 0),
                Ipv4Addr::new(192, 0, 0, 255),
                true,
            ),
            // Table 8: Documentation (TEST-NET-1) (192.0.2.0/24).
            (
                "test-net-1",
                Ipv4Addr::new(192, 0, 2, 0),
                Ipv4Addr::new(192, 0, 2, 255),
                true,
            ),
            // Table 9: AS112-v4 (192.31.196.0/24).
            (
                "as112-v4",
                Ipv4Addr::new(192, 31, 196, 0),
                Ipv4Addr::new(192, 31, 196, 255),
                true,
            ),
            // Table 10: AMT (192.52.193.0/24).
            (
                "amt",
                Ipv4Addr::new(192, 52, 193, 0),
                Ipv4Addr::new(192, 52, 193, 255),
                true,
            ),
            // Table 11: 6to4 Relay Anycast (192.88.99.0/24).
            (
                "6to4-relay-anycast",
                Ipv4Addr::new(192, 88, 99, 0),
                Ipv4Addr::new(192, 88, 99, 255),
                true,
            ),
            // Table 12: Private-Use (192.168.0.0/16).
            (
                "private-use-192",
                Ipv4Addr::new(192, 168, 0, 0),
                Ipv4Addr::new(192, 168, 255, 255),
                true,
            ),
            // Table 13: Direct Delegation AS112 Service (192.175.48.0/24).
            (
                "direct-delegation-as112-service",
                Ipv4Addr::new(192, 175, 48, 0),
                Ipv4Addr::new(192, 175, 48, 255),
                true,
            ),
            // Table 14: Benchmarking (198.18.0.0/15).
            (
                "benchmarking",
                Ipv4Addr::new(198, 18, 0, 0),
                Ipv4Addr::new(198, 19, 255, 255),
                true,
            ),
            // Table 15: Documentation (TEST-NET-2) (198.51.100.0/24).
            (
                "test-net-2",
                Ipv4Addr::new(198, 51, 100, 0),
                Ipv4Addr::new(198, 51, 100, 255),
                true,
            ),
            // Table 16: Documentation (TEST-NET-3) (203.0.113.0/24).
            (
                "test-net-3",
                Ipv4Addr::new(203, 0, 113, 0),
                Ipv4Addr::new(203, 0, 113, 255),
                true,
            ),
            // Table 17: Reserved (240.0.0.0/4).
            (
                "reserved",
                Ipv4Addr::new(240, 0, 0, 0),
                Ipv4Addr::new(255, 255, 255, 255),
                true,
            ),
            // Table 18: Limited Broadcast (255.255.255.255/32).
            (
                "limited-broadcast",
                Ipv4Addr::new(255, 255, 255, 255),
                Ipv4Addr::new(255, 255, 255, 255),
                true,
            ),
        ];

        for (name, low, high, expected_blocked) in ranges {
            assert_eq!(
                is_blocked_ip(IpAddr::V4(low)),
                expected_blocked,
                "{name}: unexpected decision for low endpoint {low}"
            );
            assert_eq!(
                is_blocked_ip(IpAddr::V4(high)),
                expected_blocked,
                "{name}: unexpected decision for high endpoint {high}"
            );
        }
    }

    #[test]
    fn blocks_each_rfc6890_ipv6_range() {
        // RFC 6890 §2.2.3 tables 17-29.
        let block_loopback = !cfg!(feature = "allow_loopback_http_for_tests");
        let cases = [
            // Table 17: Loopback Address (::1/128).
            (Ipv6Addr::LOCALHOST, block_loopback),
            // Table 18: Unspecified Address (::/128).
            (Ipv6Addr::UNSPECIFIED, true),
            // Table 19: IPv4-IPv6 Translat. (64:ff9b::/96).
            (Ipv6Addr::new(0x0064, 0xff9b, 0, 0, 0, 0, 0xc000, 0x0201), true),
            // Table 20: IPv4-mapped Address (::ffff:0:0/96).
            (Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, 0x0808, 0x0808), true),
            // Table 21: Discard-Only Address Block (100::/64).
            (Ipv6Addr::new(0x0100, 0, 0, 0, 0, 0, 0, 1), true),
            // Table 22: IETF Protocol Assignments (2001::/23).
            (Ipv6Addr::new(0x2001, 0x0001, 0, 0, 0, 0, 0, 1), true),
            // Table 23: TEREDO (2001::/32).
            (Ipv6Addr::new(0x2001, 0x0000, 0, 0, 0, 0, 0, 1), true),
            // Table 24: Benchmarking (2001:2::/48).
            (Ipv6Addr::new(0x2001, 0x0002, 0x0000, 0, 0, 0, 0, 1), true),
            // Table 25: Documentation (2001:db8::/32).
            (Ipv6Addr::new(0x2001, 0x0db8, 0, 0, 0, 0, 0, 1), true),
            // Table 26: ORCHID (2001:10::/28).
            (Ipv6Addr::new(0x2001, 0x0010, 0, 0, 0, 0, 0, 1), true),
            // Table 27: 6to4 (2002::/16).
            (Ipv6Addr::new(0x2002, 0, 0, 0, 0, 0, 0, 1), true),
            // Table 28: Unique-Local (fc00::/7).
            (Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 1), true),
            // Table 29: Linked-Scoped Unicast (fe80::/10).
            (Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1), true),
        ];

        for (addr, expected_blocked) in cases {
            assert_eq!(
                is_blocked_ip(IpAddr::V6(addr)),
                expected_blocked,
                "unexpected block decision for {addr}"
            );
        }
        // A normal global IPv6 address should remain allowed.
        assert!(!is_blocked_ip(IpAddr::V6(Ipv6Addr::new(
            0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111
        ))));
    }

    #[test]
    fn blocks_rfc6890_ipv6_range_endpoints() {
        // RFC 6890 §2.2.3 tables 17-29, checked at each range's low/high endpoints.
        let block_loopback = !cfg!(feature = "allow_loopback_http_for_tests");
        let ranges = [
            // Table 17: Loopback Address (::1/128).
            (
                "loopback-address",
                Ipv6Addr::LOCALHOST,
                Ipv6Addr::LOCALHOST,
                block_loopback,
            ),
            // Table 18: Unspecified Address (::/128).
            (
                "unspecified-address",
                Ipv6Addr::UNSPECIFIED,
                Ipv6Addr::UNSPECIFIED,
                true,
            ),
            // Table 19: IPv4-IPv6 Translat. (64:ff9b::/96).
            (
                "ipv4-ipv6-translation",
                Ipv6Addr::new(0x0064, 0xff9b, 0, 0, 0, 0, 0, 0),
                Ipv6Addr::new(0x0064, 0xff9b, 0, 0, 0, 0, 0xffff, 0xffff),
                true,
            ),
            // Table 20: IPv4-mapped Address (::ffff:0:0/96).
            (
                "ipv4-mapped-address",
                Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, 0, 0),
                Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, 0xffff, 0xffff),
                true,
            ),
            // Table 21: Discard-Only Address Block (100::/64).
            (
                "discard-only-address-block",
                Ipv6Addr::new(0x0100, 0, 0, 0, 0, 0, 0, 0),
                Ipv6Addr::new(0x0100, 0, 0, 0, 0xffff, 0xffff, 0xffff, 0xffff),
                true,
            ),
            // Table 22: IETF Protocol Assignments (2001::/23).
            (
                "ietf-protocol-assignments",
                Ipv6Addr::new(0x2001, 0x0000, 0, 0, 0, 0, 0, 0),
                Ipv6Addr::new(0x2001, 0x01ff, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff),
                true,
            ),
            // Table 23: TEREDO (2001::/32).
            (
                "teredo",
                Ipv6Addr::new(0x2001, 0x0000, 0, 0, 0, 0, 0, 0),
                Ipv6Addr::new(0x2001, 0x0000, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff),
                true,
            ),
            // Table 24: Benchmarking (2001:2::/48).
            (
                "benchmarking",
                Ipv6Addr::new(0x2001, 0x0002, 0x0000, 0, 0, 0, 0, 0),
                Ipv6Addr::new(0x2001, 0x0002, 0x0000, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff),
                true,
            ),
            // Table 25: Documentation (2001:db8::/32).
            (
                "documentation",
                Ipv6Addr::new(0x2001, 0x0db8, 0, 0, 0, 0, 0, 0),
                Ipv6Addr::new(0x2001, 0x0db8, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff),
                true,
            ),
            // Table 26: ORCHID (2001:10::/28).
            (
                "orchid",
                Ipv6Addr::new(0x2001, 0x0010, 0, 0, 0, 0, 0, 0),
                Ipv6Addr::new(0x2001, 0x001f, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff),
                true,
            ),
            // Table 27: 6to4 (2002::/16).
            (
                "6to4",
                Ipv6Addr::new(0x2002, 0, 0, 0, 0, 0, 0, 0),
                Ipv6Addr::new(0x2002, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff),
                true,
            ),
            // Table 28: Unique-Local (fc00::/7).
            (
                "unique-local",
                Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 0),
                Ipv6Addr::new(0xfdff, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff),
                true,
            ),
            // Table 29: Linked-Scoped Unicast (fe80::/10).
            (
                "linked-scoped-unicast",
                Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 0),
                Ipv6Addr::new(0xfebf, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff),
                true,
            ),
        ];

        for (name, low, high, expected_blocked) in ranges {
            assert_eq!(
                is_blocked_ip(IpAddr::V6(low)),
                expected_blocked,
                "{name}: unexpected decision for low endpoint {low}"
            );
            assert_eq!(
                is_blocked_ip(IpAddr::V6(high)),
                expected_blocked,
                "{name}: unexpected decision for high endpoint {high}"
            );
        }
    }

    #[test]
    fn blocks_additional_iana_ipv6_range() {
        // Additional ranges listed in the IANA IPv6 Special-Purpose Address Space registry.
        // Some are transitively covered by the broader `2001::/23` block, and are kept
        // here intentionally as explicit regression checks.
        let cases = [
            // IPv4-IPv6 Translat. local-use prefix (`64:ff9b:1::/48`).
            Ipv6Addr::new(0x0064, 0xff9b, 0x0001, 0, 0, 0, 0, 1),
            // Dummy IPv6 Prefix (`100:0:0:1::/64`).
            Ipv6Addr::new(0x0100, 0, 0, 1, 0, 0, 0, 1),
            // Port Control Protocol Anycast (`2001:1::1/128`).
            Ipv6Addr::new(0x2001, 0x0001, 0, 0, 0, 0, 0, 1),
            // Traversal Using Relays around NAT Anycast (`2001:1::2/128`).
            Ipv6Addr::new(0x2001, 0x0001, 0, 0, 0, 0, 0, 2),
            // DNS-SD Service Registration Protocol Anycast (`2001:1::3/128`).
            Ipv6Addr::new(0x2001, 0x0001, 0, 0, 0, 0, 0, 3),
            // AMT (`2001:3::/32`).
            Ipv6Addr::new(0x2001, 0x0003, 0, 0, 0, 0, 0, 1),
            // AS112-v6 (`2001:4:112::/48`).
            Ipv6Addr::new(0x2001, 0x0004, 0x0112, 0, 0, 0, 0, 1),
            // ORCHIDv2 (`2001:20::/28`).
            Ipv6Addr::new(0x2001, 0x0020, 0, 0, 0, 0, 0, 1),
            // Drone Remote ID Protocol Entity Tags (DETs) Prefix (`2001:30::/28`).
            Ipv6Addr::new(0x2001, 0x0030, 0, 0, 0, 0, 0, 1),
            // Direct Delegation AS112 Service (`2620:4f:8000::/48`).
            Ipv6Addr::new(0x2620, 0x004f, 0x8000, 0, 0, 0, 0, 1),
            // Documentation (`3fff::/20`).
            Ipv6Addr::new(0x3fff, 0x0001, 0, 0, 0, 0, 0, 1),
            // Segment Routing (SRv6) SIDs (`5f00::/16`).
            Ipv6Addr::new(0x5f00, 0, 0, 0, 0, 0, 0, 1),
        ];

        for addr in cases {
            assert!(
                is_blocked_ip(IpAddr::V6(addr)),
                "expected additional IANA IPv6 range to be blocked: {addr}"
            );
        }
    }

    #[test]
    fn blocks_additional_iana_ipv6_range_endpoints() {
        // Additional ranges listed in the IANA IPv6 Special-Purpose Address Space registry.
        // Some are transitively covered by the broader `2001::/23` block, and are kept
        // here intentionally as explicit regression checks.
        let ranges = [
            (
                "ipv4-ipv6-translation-local-use",
                Ipv6Addr::new(0x0064, 0xff9b, 0x0001, 0, 0, 0, 0, 0),
                Ipv6Addr::new(0x0064, 0xff9b, 0x0001, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff),
            ),
            (
                "dummy-ipv6-prefix",
                Ipv6Addr::new(0x0100, 0, 0, 1, 0, 0, 0, 0),
                Ipv6Addr::new(0x0100, 0, 0, 1, 0xffff, 0xffff, 0xffff, 0xffff),
            ),
            (
                "pcp-anycast",
                Ipv6Addr::new(0x2001, 0x0001, 0, 0, 0, 0, 0, 1),
                Ipv6Addr::new(0x2001, 0x0001, 0, 0, 0, 0, 0, 1),
            ),
            (
                "turn-anycast",
                Ipv6Addr::new(0x2001, 0x0001, 0, 0, 0, 0, 0, 2),
                Ipv6Addr::new(0x2001, 0x0001, 0, 0, 0, 0, 0, 2),
            ),
            (
                "dns-sd-srp-anycast",
                Ipv6Addr::new(0x2001, 0x0001, 0, 0, 0, 0, 0, 3),
                Ipv6Addr::new(0x2001, 0x0001, 0, 0, 0, 0, 0, 3),
            ),
            (
                "amt",
                Ipv6Addr::new(0x2001, 0x0003, 0, 0, 0, 0, 0, 0),
                Ipv6Addr::new(0x2001, 0x0003, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff),
            ),
            (
                "as112-v6",
                Ipv6Addr::new(0x2001, 0x0004, 0x0112, 0, 0, 0, 0, 0),
                Ipv6Addr::new(0x2001, 0x0004, 0x0112, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff),
            ),
            (
                "orchidv2",
                Ipv6Addr::new(0x2001, 0x0020, 0, 0, 0, 0, 0, 0),
                Ipv6Addr::new(0x2001, 0x002f, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff),
            ),
            (
                "drone-remote-id-dets-prefix",
                Ipv6Addr::new(0x2001, 0x0030, 0, 0, 0, 0, 0, 0),
                Ipv6Addr::new(0x2001, 0x003f, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff),
            ),
            (
                "direct-delegation-as112-service",
                Ipv6Addr::new(0x2620, 0x004f, 0x8000, 0, 0, 0, 0, 0),
                Ipv6Addr::new(0x2620, 0x004f, 0x8000, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff),
            ),
            (
                "documentation-3fff",
                Ipv6Addr::new(0x3fff, 0x0000, 0, 0, 0, 0, 0, 0),
                Ipv6Addr::new(0x3fff, 0x0fff, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff),
            ),
            (
                "segment-routing-srv6-sids",
                Ipv6Addr::new(0x5f00, 0x0000, 0, 0, 0, 0, 0, 0),
                Ipv6Addr::new(0x5f00, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff),
            ),
        ];

        for (name, low, high) in ranges {
            assert!(
                is_blocked_ip(IpAddr::V6(low)),
                "{name}: unexpected decision for low endpoint {low}"
            );
            assert!(
                is_blocked_ip(IpAddr::V6(high)),
                "{name}: unexpected decision for high endpoint {high}"
            );
        }
    }

    #[test]
    fn blocks_ipv6_encodings_of_private_ipv4() {
        // IPv4-mapped form of `10.0.0.1`: `::ffff:10.0.0.1`.
        assert!(is_blocked_ip(IpAddr::V6(Ipv6Addr::new(
            0, 0, 0, 0, 0, 0xffff, 0x0a00, 0x0001
        ))));
        // 6to4 form carrying `10.0.0.1`: `2002:0a00:0001::1`.
        assert!(is_blocked_ip(IpAddr::V6(Ipv6Addr::new(
            0x2002, 0x0a00, 0x0001, 0, 0, 0, 0, 1
        ))));
        // IPv4/IPv6 translation prefix carrying `10.0.0.1`: `64:ff9b::a00:1`.
        assert!(is_blocked_ip(IpAddr::V6(Ipv6Addr::new(
            0x0064, 0xff9b, 0, 0, 0, 0, 0x0a00, 0x0001
        ))));
    }

    #[test]
    fn table_scan_metrics() -> Result<()> {
        let db = relational_db()?;
        let (env, _runtime) = instance_env(db.clone())?;

        let (table_id, _) = create_table_with_index(&db)?;

        let mut tx_slot = env.tx.clone();

        let f = || env.datastore_table_scan_bsatn_chunks(&mut ChunkPool::default(), table_id);
        let tx = begin_mut_tx(&db);
        let (tx, scan_result) = tx_slot.set(tx, f);

        scan_result?;

        let bytes_scanned = (1..=5)
            .map(bsatn_row)
            .filter_map(|bsatn_result| bsatn_result.ok())
            .map(|bsatn| bsatn.len())
            .sum::<usize>();

        // The only non-zero metrics should be rows and bytes scanned.
        // The table has 5 rows, so we should have 5 rows scanned.
        // We should also have scanned the same number of bytes that we inserted.
        assert_eq!(0, tx.metrics.index_seeks);
        assert_eq!(5, tx.metrics.rows_scanned);
        assert_eq!(bytes_scanned, tx.metrics.bytes_scanned);
        assert_eq!(0, tx.metrics.bytes_written);
        assert_eq!(0, tx.metrics.bytes_sent_to_clients);
        Ok(())
    }

    #[test]
    fn index_scan_metrics() -> Result<()> {
        let db = relational_db()?;
        let (env, _runtime) = instance_env(db.clone())?;

        let (_, index_id) = create_table_with_index(&db)?;

        let mut tx_slot = env.tx.clone();

        // Perform two index scans
        let f = || -> Result<_> {
            let index_key_3 = to_vec(&Bound::Included(AlgebraicValue::U64(3)))?;
            let index_key_5 = to_vec(&Bound::Included(AlgebraicValue::U64(5)))?;
            env.datastore_index_scan_range_bsatn_chunks(
                &mut ChunkPool::default(),
                index_id,
                &[],
                0.into(),
                &index_key_3,
                &index_key_3,
            )?;
            env.datastore_index_scan_range_bsatn_chunks(
                &mut ChunkPool::default(),
                index_id,
                &[],
                0.into(),
                &index_key_5,
                &index_key_5,
            )?;
            Ok(())
        };
        let tx = begin_mut_tx(&db);
        let (tx, scan_result) = tx_slot.set(tx, f);

        scan_result?;

        let bytes_scanned = [3, 5]
            .into_iter()
            .map(bsatn_row)
            .filter_map(|bsatn_result| bsatn_result.ok())
            .map(|bsatn| bsatn.len())
            .sum::<usize>();

        // We performed two index scans to fetch rows 3 and 5
        assert_eq!(2, tx.metrics.index_seeks);
        assert_eq!(2, tx.metrics.rows_scanned);
        assert_eq!(bytes_scanned, tx.metrics.bytes_scanned);
        assert_eq!(0, tx.metrics.bytes_written);
        assert_eq!(0, tx.metrics.bytes_sent_to_clients);
        Ok(())
    }

    #[test]
    fn insert_metrics() -> Result<()> {
        let db = relational_db()?;
        let (env, _runtime) = instance_env(db.clone())?;

        let (table_id, _) = create_table_with_index(&db)?;

        let mut tx_slot = env.tx.clone();

        // Insert 4 new rows into `t`
        let f = || -> Result<_> {
            for i in 6..=9 {
                let mut buffer = bsatn_row(i)?;
                env.insert(table_id, &mut buffer)?;
            }
            Ok(())
        };
        let tx = begin_mut_tx(&db);
        let (tx, insert_result) = tx_slot.set(tx, f);

        insert_result?;

        let bytes_written = (6..=9)
            .map(bsatn_row)
            .filter_map(|bsatn_result| bsatn_result.ok())
            .map(|bsatn| bsatn.len())
            .sum::<usize>();

        // The only metric affected by inserts is bytes written
        assert_eq!(0, tx.metrics.index_seeks);
        assert_eq!(0, tx.metrics.rows_scanned);
        assert_eq!(0, tx.metrics.bytes_scanned);
        assert_eq!(bytes_written, tx.metrics.bytes_written);
        assert_eq!(0, tx.metrics.bytes_sent_to_clients);
        Ok(())
    }

    #[test]
    fn update_metrics() -> Result<()> {
        let db = relational_db()?;
        let (env, _runtime) = instance_env(db.clone())?;

        let (table_id, index_id) = create_table_with_unique_index(&db)?;

        let mut tx_slot = env.tx.clone();

        let row_id: u64 = 1;
        let row_val: String = "string".to_string();
        let mut new_row_bytes = to_vec(&product!(row_id, row_val))?;
        let new_row_len = new_row_bytes.len();
        // Delete a single row via the index
        let f = || -> Result<_> {
            env.update(table_id, index_id, new_row_bytes.as_mut_slice())?;
            Ok(())
        };
        let tx = begin_mut_tx(&db);
        let (tx, res) = tx_slot.set(tx, f);

        res?;

        assert_eq!(new_row_len, tx.metrics.bytes_written);
        Ok(())
    }

    #[test]
    fn delete_by_index_metrics() -> Result<()> {
        let db = relational_db()?;
        let (env, _runtime) = instance_env(db.clone())?;

        let (_, index_id) = create_table_with_index(&db)?;

        let mut tx_slot = env.tx.clone();

        // Delete a single row via the index
        let f = || -> Result<_> {
            let index_key = to_vec(&Bound::Included(AlgebraicValue::U64(3)))?;
            env.datastore_delete_by_index_scan_range_bsatn(index_id, &[], 0.into(), &index_key, &index_key)?;
            Ok(())
        };
        let tx = begin_mut_tx(&db);
        let (tx, delete_result) = tx_slot.set(tx, f);

        delete_result?;

        assert_eq!(1, tx.metrics.index_seeks);
        assert_eq!(1, tx.metrics.rows_scanned);
        assert_eq!(0, tx.metrics.bytes_scanned);
        assert_eq!(0, tx.metrics.bytes_written);
        assert_eq!(0, tx.metrics.bytes_sent_to_clients);
        Ok(())
    }

    #[test]
    fn delete_by_value_metrics() -> Result<()> {
        let db = relational_db()?;
        let (env, _runtime) = instance_env(db.clone())?;

        let (table_id, _) = create_table_with_index(&db)?;

        let mut tx_slot = env.tx.clone();

        let bsatn_rows = to_vec(&(3..=5).map(product_row).collect::<Vec<_>>())?;

        // Delete 3 rows by value
        let f = || -> Result<_> {
            env.datastore_delete_all_by_eq_bsatn(table_id, &bsatn_rows)?;
            Ok(())
        };
        let tx = begin_mut_tx(&db);
        let (tx, delete_result) = tx_slot.set(tx, f);

        delete_result?;

        let bytes_scanned = bsatn_rows.len();

        assert_eq!(0, tx.metrics.index_seeks);
        assert_eq!(3, tx.metrics.rows_scanned);
        assert_eq!(bytes_scanned, tx.metrics.bytes_scanned);
        assert_eq!(0, tx.metrics.bytes_written);
        assert_eq!(0, tx.metrics.bytes_sent_to_clients);
        Ok(())
    }

    /// Spin up a one-shot HTTP/1.1 server on loopback which serves `body`
    /// tagged with `Content-Encoding: {encoding}`.
    ///
    /// Returns the bound port, and a handle yielding the request head the client sent
    /// so that tests can inspect the `Accept-Encoding` reqwest generated.
    ///
    /// Requires the `allow_loopback_http_for_tests` feature, as loopback egress is
    /// otherwise blocked by [`is_blocked_ip`].
    #[cfg(feature = "allow_loopback_http_for_tests")]
    fn spawn_encoded_body_server(encoding: &str, body: Vec<u8>) -> (u16, std::thread::JoinHandle<String>) {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("failed to bind test server");
        let port = listener
            .local_addr()
            .expect("failed to read test server address")
            .port();
        let head = format!(
            "HTTP/1.1 200 OK\r\n\
             Content-Type: text/plain\r\n\
             Content-Encoding: {encoding}\r\n\
             Content-Length: {}\r\n\
             Connection: close\r\n\r\n",
            body.len(),
        );
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("test server failed to accept");

            // Read the request head. We never send a request body, so `\r\n\r\n` terminates it.
            let mut request = Vec::new();
            let mut byte = [0u8; 1];
            while !request.ends_with(b"\r\n\r\n") {
                match stream.read(&mut byte).expect("test server failed to read request") {
                    0 => break,
                    _ => request.push(byte[0]),
                }
            }

            stream
                .write_all(head.as_bytes())
                .expect("test server failed to write response head");
            stream
                .write_all(&body)
                .expect("test server failed to write response body");
            stream.flush().expect("test server failed to flush response");

            String::from_utf8_lossy(&request).into_owned()
        });
        (port, handle)
    }

    /// `GET http://127.0.0.1:{port}/` through [`InstanceEnv::http_request`],
    /// i.e. the same path a procedure's `ctx.http` call takes.
    #[cfg(feature = "allow_loopback_http_for_tests")]
    fn get_via_http_request(
        env: &mut InstanceEnv,
        runtime: &tokio::runtime::Runtime,
        port: u16,
    ) -> (st_http::Response, bytes::Bytes) {
        let request = st_http::Request {
            method: st_http::Method::Get,
            headers: Vec::<(Option<Box<str>>, Box<[u8]>)>::new().into_iter().collect(),
            timeout: None,
            uri: format!("http://127.0.0.1:{port}/"),
            version: st_http::Version::Http11,
        };
        // `http_request` calls `tokio::spawn` before returning its future,
        // so the call itself must happen inside the runtime context.
        runtime.block_on(async {
            env.http_request(request, bytes::Bytes::new())
                .expect("failed to start HTTP request")
                .await
                .expect("HTTP request failed")
        })
    }

    /// Assert that a response body encoded with `encoding` arrives at the module decompressed.
    #[cfg(feature = "allow_loopback_http_for_tests")]
    fn assert_decompresses(encoding: &str, compress: fn(&[u8], &mut Vec<u8>)) -> Result<()> {
        let db = relational_db()?;
        let (mut env, runtime) = instance_env(db)?;

        let plaintext = "hello from a compressed response. ".repeat(64);
        let mut compressed = Vec::new();
        compress(plaintext.as_bytes(), &mut compressed);
        assert!(
            compressed.len() < plaintext.len(),
            "test payload should actually compress"
        );

        let (port, server) = spawn_encoded_body_server(encoding, compressed);
        let (response, body) = get_via_http_request(&mut env, &runtime, port);
        let request_head = server.join().expect("test server thread panicked");

        assert!(
            request_head.to_lowercase().contains("accept-encoding:"),
            "reqwest should advertise the encodings it supports; request head was:\n{request_head}"
        );
        assert!(
            request_head.to_lowercase().contains(encoding),
            "reqwest should advertise `{encoding}` support; request head was:\n{request_head}"
        );

        assert_eq!(response.code, 200);
        assert_eq!(
            String::from_utf8_lossy(&body),
            plaintext,
            "`{encoding}` response body should reach the module decompressed"
        );

        // Once reqwest has decompressed the body, it strips the now-inaccurate
        // `Content-Encoding` and `Content-Length` headers.
        let header_names = response
            .headers
            .into_iter()
            .map(|(name, _)| name.to_lowercase())
            .collect::<Vec<_>>();
        assert!(
            !header_names.iter().any(|name| name == "content-encoding"),
            "`Content-Encoding` should be stripped after decompression; got headers {header_names:?}"
        );

        Ok(())
    }

    #[test]
    #[cfg(feature = "allow_loopback_http_for_tests")]
    fn http_request_decompresses_gzip_response() -> Result<()> {
        assert_decompresses("gzip", |bytes, out| {
            crate::subscription::websocket_building::gzip_compress(bytes, out)
        })
    }

    #[test]
    #[cfg(feature = "allow_loopback_http_for_tests")]
    fn http_request_decompresses_brotli_response() -> Result<()> {
        assert_decompresses("br", |bytes, out| {
            crate::subscription::websocket_building::brotli_compress(bytes, out)
        })
    }
    /// A module which sets `Accept-Encoding` itself still gets a decompressed body.
    ///
    /// reqwest leaves a caller-supplied `Accept-Encoding` header alone rather than
    /// replacing it with its own, but still decodes the response body. This matters
    /// for modules written before automatic decompression existed, which set the
    /// header manually and inflated the body themselves — they now receive plaintext.
    #[test]
    #[cfg(feature = "allow_loopback_http_for_tests")]
    fn http_request_decompresses_despite_caller_supplied_accept_encoding() -> Result<()> {
        let db = relational_db()?;
        let (mut env, runtime) = instance_env(db)?;

        let plaintext = "hello from a compressed response. ".repeat(64);
        let mut compressed = Vec::new();
        crate::subscription::websocket_building::gzip_compress(plaintext.as_bytes(), &mut compressed);
        let compressed_len = compressed.len();

        let (port, server) = spawn_encoded_body_server("gzip", compressed);

        let request = st_http::Request {
            method: st_http::Method::Get,
            headers: vec![(Some("accept-encoding".into()), b"gzip".as_slice().into())]
                .into_iter()
                .collect(),
            timeout: None,
            uri: format!("http://127.0.0.1:{port}/"),
            version: st_http::Version::Http11,
        };
        let (_response, body) = runtime.block_on(async {
            env.http_request(request, bytes::Bytes::new())
                .expect("failed to start HTTP request")
                .await
                .expect("HTTP request failed")
        });
        let request_head = server.join().expect("test server thread panicked");

        // reqwest does not append its own `gzip, br` when the caller already set the header.
        let accept_encodings = request_head
            .to_lowercase()
            .lines()
            .filter(|line| line.starts_with("accept-encoding:"))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        assert_eq!(
            accept_encodings,
            ["accept-encoding: gzip"],
            "caller's `Accept-Encoding` should be sent as-is; request head was:\n{request_head}"
        );

        // ...but the body is decoded anyway, rather than handed over still compressed.
        assert_ne!(body.len(), compressed_len, "body should not arrive still gzipped");
        assert_eq!(
            String::from_utf8_lossy(&body),
            plaintext,
            "body should be decompressed even though the caller set `Accept-Encoding`"
        );

        Ok(())
    }

    /// Accept one TLS connection on loopback, read the client's ClientHello,
    /// and return the protocols it offers via ALPN (empty if it offers none).
    ///
    /// The server never answers, so the client's handshake fails. That is enough:
    /// an HTTP/2-only server such as APNs can only select `h2` if the client offers it.
    #[cfg(feature = "allow_loopback_http_for_tests")]
    fn spawn_client_hello_server() -> (u16, std::thread::JoinHandle<Vec<String>>) {
        use std::io::Read;
        use std::net::TcpListener;

        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("failed to bind test server");
        let port = listener
            .local_addr()
            .expect("failed to read test server address")
            .port();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("test server failed to accept");

            // TLS record header: content type, legacy version, length (RFC 8446 §5.1).
            let mut header = [0u8; 5];
            stream
                .read_exact(&mut header)
                .expect("test server failed to read record");
            assert_eq!(header[0], 22, "client should open with a handshake record");
            let mut record = vec![0u8; u16::from_be_bytes([header[3], header[4]]) as usize];
            stream
                .read_exact(&mut record)
                .expect("test server failed to read record");
            assert_eq!(record[0], 1, "first handshake message should be a ClientHello");

            // ClientHello (RFC 8446 §4.1.2), after the 4-byte handshake header:
            // legacy_version(2), random(32), then variable-length fields.
            let u16_at = |i: usize| u16::from_be_bytes([record[i], record[i + 1]]) as usize;
            let mut i = 4 + 2 + 32;
            i += 1 + record[i] as usize; // legacy_session_id
            i += 2 + u16_at(i); // cipher_suites
            i += 1 + record[i] as usize; // legacy_compression_methods
            let extensions_end = i + 2 + u16_at(i);
            i += 2;
            while i < extensions_end {
                let (ty, len) = (u16_at(i), u16_at(i + 2));
                i += 4;
                // application_layer_protocol_negotiation (RFC 7301 §3.1).
                if ty == 16 {
                    let (mut j, end) = (i + 2, i + 2 + u16_at(i));
                    let mut protocols = Vec::new();
                    while j < end {
                        let len = record[j] as usize;
                        protocols.push(String::from_utf8_lossy(&record[j + 1..j + 1 + len]).into_owned());
                        j += 1 + len;
                    }
                    return protocols;
                }
                i += len;
            }
            Vec::new()
        });
        (port, handle)
    }

    /// A procedure's HTTPS request offers HTTP/2, so HTTP/2-only APIs such as APNs are reachable.
    ///
    /// Only the ClientHello is checked, because the client trusts the OS root store
    /// and a loopback server cannot present a certificate it accepts.
    #[test]
    #[cfg(feature = "allow_loopback_http_for_tests")]
    fn http_request_offers_h2_over_tls() -> Result<()> {
        let db = relational_db()?;
        let (mut env, runtime) = instance_env(db)?;

        let (port, server) = spawn_client_hello_server();
        let request = st_http::Request {
            method: st_http::Method::Get,
            headers: Vec::<(Option<Box<str>>, Box<[u8]>)>::new().into_iter().collect(),
            timeout: None,
            uri: format!("https://127.0.0.1:{port}/"),
            version: st_http::Version::Http11,
        };
        let result = runtime.block_on(async {
            env.http_request(request, bytes::Bytes::new())
                .expect("failed to start HTTP request")
                .await
        });
        assert!(result.is_err(), "the test server never completes the handshake");
        let offered = server.join().expect("test server thread panicked");

        assert!(
            offered.iter().any(|protocol| protocol == "h2"),
            "procedure HTTPS requests should offer `h2` via ALPN; offered {offered:?}"
        );

        Ok(())
    }
}
