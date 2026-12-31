use super::{
    committed_state::CommittedState, mut_tx::MutTxId, state_view::StateView, time::Instant, tx::TxId, tx_state::TxState,
};
#[cfg(feature = "metrics")]
use crate::db_metrics::DB_METRICS;
use crate::execution_context::{Workload, WorkloadType};
#[cfg(feature = "durability")]
use crate::locking_tx_datastore::replay::{ErrorBehavior, Replay};
#[cfg(feature = "durability")]
use crate::system_tables::system_table_schema;
use crate::traits::TxOffset;
use crate::{
    error::{DatastoreError, TableError},
    locking_tx_datastore::{
        state_view::{IterByColEqMutTx, IterByColRangeMutTx, IterMutTx, TableScanIter},
        IterByColEqTx, IterByColRangeTx,
    },
    traits::{InsertFlags, UpdateFlags},
};
use crate::{
    execution_context::ExecutionContext,
    system_tables::{
        read_hash_from_col, read_identity_from_col, StClientRow, StModuleFields, StModuleRow, StTableFields,
        ST_CLIENT_ID, ST_COLUMN_ID, ST_CONSTRAINT_ID, ST_INDEX_ID, ST_MODULE_ID, ST_SEQUENCE_ID, ST_TABLE_ID,
    },
    traits::{
        DataRow, IsolationLevel, Metadata, MutTx, MutTxDatastore, Program, RowTypeForTable, Tx, TxData, TxDatastore,
    },
};
use anyhow::anyhow;
use core::ops::RangeBounds;
use parking_lot::RwLock;
use spacetimedb_data_structures::map::{HashCollectionExt, HashMap};
use spacetimedb_lib::{db::auth::StAccess, metrics::ExecutionMetrics};
use spacetimedb_lib::{ConnectionId, Identity};
use spacetimedb_primitives::{ColId, ColList, ConstraintId, IndexId, SequenceId, TableId, ViewId};
use spacetimedb_sats::memory_usage::MemoryUsage;
use spacetimedb_sats::{AlgebraicValue, ProductValue};
use spacetimedb_schema::identifier::NamespacePath;
use spacetimedb_schema::table_name::TableName;
use spacetimedb_schema::{
    reducer_name::ReducerName,
    schema::{
        ColumnSchema, ConstraintSchema, IndexSchema, OutboxSchema, SequenceSchema, TableCachePolicy, TableSchema,
    },
};
#[cfg(feature = "durability")]
use spacetimedb_snapshot::{BoxedPendingSnapshot, DynSnapshotRepo, ReconstructedSnapshot};
use spacetimedb_table::tiered::{TieredDatabaseStorage, TieredStorageConfig};
use spacetimedb_table::{indexes::RowPointer, table::RowRef};
use std::borrow::Cow;
use std::sync::Arc;
use std::time::Duration;

pub type Result<T> = std::result::Result<T, DatastoreError>;

/// Struct contains various database states, each protected by
/// their own lock. To avoid deadlocks, it is crucial to acquire these locks
/// in a consistent order throughout the application.
///
/// Lock Acquisition Order:
/// 1. `memory`
/// 2. `committed_state`
///
/// All locking mechanisms are encapsulated within the struct through local methods.
#[derive(Clone)]
pub struct Locking {
    /// The state of the database up to the point of the last committed transaction.
    // TODO(cloutiertyler): This was made `pub` for the datastore split. This should be
    // made private again.
    pub committed_state: Arc<RwLock<CommittedState>>,
    /// The identity of this database.
    pub(crate) database_identity: Identity,
}

impl MemoryUsage for Locking {
    fn heap_usage(&self) -> usize {
        let Self {
            committed_state,
            database_identity,
        } = self;
        std::mem::size_of_val(&**committed_state) + committed_state.read().heap_usage() + database_identity.heap_usage()
    }
}

impl Locking {
    /// Ignore the resident memory limit while reconstructing committed data.
    ///
    /// The caller must keep exclusive access while the synchronous operation
    /// runs, then trim storage before serving new transactions.
    pub fn with_resident_hard_limit_suspended<R>(&self, operation: impl FnOnce() -> R) -> R {
        // Release the state lock before recovery acquires it for writing.
        let storage = self.committed_state.read().storage.clone();
        storage.with_resident_hard_limit_suspended(operation)
    }

    /// Trim the resident and local caches to their low watermarks, as far as possible.
    /// Required-in-memory data may keep usage above the limit without an error.
    #[cfg(feature = "durability")]
    pub fn trim(&self) -> Result<()> {
        Ok(self.committed_state.read().trim()?)
    }

    #[cfg(feature = "metrics")]
    pub fn update_data_size_metrics(&self) {
        let state = self.committed_state.read();
        state.report_data_size(self.database_identity);
        crate::db_metrics::page_cache::report(&state.storage);
    }

    pub fn new(database_identity: Identity, storage: TieredDatabaseStorage) -> Self {
        Self {
            committed_state: Arc::new(RwLock::new(CommittedState::new(storage))),
            database_identity,
        }
    }

    /// Copy the committed state into isolated, in-memory storage for native tests.
    ///
    /// Returns an error if a mutable transaction is in progress.
    #[cfg(any(test, feature = "test"))]
    pub fn fork_for_test(&self) -> Result<Self> {
        // A test may call this from inside its own transaction.
        let state = self
            .committed_state
            .try_read()
            .ok_or_else(|| anyhow!("cannot fork a test datastore with an open mutable transaction"))?;
        let storage = TieredDatabaseStorage::empty(TieredStorageConfig::new_for_test());
        Ok(Self {
            committed_state: Arc::new(RwLock::new(state.fork_for_test(storage)?)),
            database_identity: self.database_identity,
        })
    }

    /// IMPORTANT! This the most delicate function in the entire codebase.
    /// DO NOT CHANGE UNLESS YOU KNOW WHAT YOU'RE DOING!!!
    pub fn bootstrap(database_identity: Identity, storage_config: TieredStorageConfig) -> Result<Self> {
        log::trace!("DATABASE: BOOTSTRAPPING SYSTEM TABLES...");

        // NOTE! The bootstrapping process does not take plan in a transaction.
        // This is intentional.
        let datastore = Self::new(database_identity, TieredDatabaseStorage::empty(storage_config));
        let mut commit_state = datastore.committed_state.write_arc();
        // TODO(cloutiertyler): One thing to consider in the future is, should
        // we persist the bootstrap transaction in the message log? My intuition
        // is no, because then if we change the schema of the system tables we
        // would need to migrate that data, whereas since the tables are defined
        // in the code we don't have that issue. We may have other issues though
        // for code that relies on the old schema...

        // Create the system tables and insert information about themselves into
        commit_state.bootstrap_system_tables(database_identity)?;

        // We don't want to build indexes here; we'll build those later,
        // in `rebuild_state_after_replay`.
        // We actively do not want indexes to exist during replay,
        // as they break replaying TX 0.

        log::trace!("DATABASE:BOOTSTRAPPING SYSTEM TABLES DONE");
        Ok(datastore)
    }

    /// Obtain a [`spacetimedb_commitlog::Decoder`] suitable for replaying a
    /// [`spacetimedb_durability::History`] onto the currently committed state.
    ///
    /// The provided closure will be called for each transaction found in the
    /// history, the parameter is the transaction's offset. The closure is called
    /// _before_ the transaction is applied to the database state.
    #[cfg(feature = "durability")]
    pub fn replay<F: FnMut(u64)>(&self, progress: F, error_behavior: ErrorBehavior) -> Replay<'_, F> {
        let committed_state = self.committed_state.write();
        Replay::new(self.database_identity, committed_state, progress, error_behavior)
    }

    /// Reserve the first transaction offset for the durable system-schema
    /// bootstrap record.
    ///
    /// The bootstrap record describes rows already installed by
    /// [`Self::bootstrap`], so this only advances the offset counter. Returns
    /// `None` if any transaction has already consumed an offset.
    pub fn reserve_system_schema_bootstrap_tx_offset(&self) -> Option<TxOffset> {
        let mut committed_state = self.committed_state.write();
        if committed_state.next_tx_offset == 0 {
            committed_state.next_tx_offset = 1;
            Some(0)
        } else {
            None
        }
    }

    /// Read the committed rows which describe built-in system table schemas.
    ///
    /// These are the rows installed directly by [`Self::bootstrap`] before any
    /// transaction exists. Durable databases write these rows into the commit
    /// log at offset 0 so replay from the beginning can reconstruct system
    /// tables added after the replaying binary was built.
    pub fn committed_system_table_schema_rows(&self) -> Result<Vec<(TableId, ProductValue)>> {
        let committed_state = self.committed_state.read();
        let mut rows = Vec::new();

        for table_id in [ST_TABLE_ID, ST_COLUMN_ID, ST_CONSTRAINT_ID, ST_INDEX_ID, ST_SEQUENCE_ID] {
            for row in committed_state.iter(table_id)? {
                rows.push((table_id, row?.to_product_value()));
            }
        }

        Ok(rows)
    }

    /// Construct a new [`Locking`] datastore containing the state stored in `snapshot`.
    ///
    /// - Construct all the tables referenced by `snapshot`, computing their schemas
    ///   either from known system table schemas or from `st_table` and friends.
    /// - Populate those tables with all rows in `snapshot`.
    /// - Construct a [`spacetimedb_table::tiered::BlobSet`] containing all the large blobs referenced by `snapshot`,
    ///   with reference counts specified in `snapshot`.
    /// - Notably, **do not** construct indexes or sequences.
    ///   This should be done by [`Self::rebuild_state_after_replay`],
    ///   after replaying the suffix of the commitlog.
    #[cfg(feature = "durability")]
    pub fn restore_from_snapshot(snapshot: ReconstructedSnapshot, config: TieredStorageConfig) -> Result<Self> {
        // Full database recovery defers eviction until replay, rebuilding, and
        // system-table migration have all completed. Preserve immediate trimming
        // for direct snapshot API callers.
        let trim_after_restore = !config.resident_budget.is_hard_limit_suspended();
        let ReconstructedSnapshot {
            database_identity,
            tx_offset,
            blob_store,
            tables,
            ..
        } = snapshot;

        let datastore = Self::new(
            database_identity,
            TieredDatabaseStorage::from_snapshot(config, blob_store),
        );
        let mut committed_state = datastore.committed_state.write_arc();

        // Note that `tables` is a `BTreeMap`, and so iterates in increasing order.
        // This means that we will instantiate and populate the system tables before any user tables.
        for (table_id, pages) in tables {
            let schema = match system_table_schema(table_id) {
                Some(schema) => Arc::new(schema),
                // In this case, `schema_for_table` will never see a cached schema,
                // as the committed state is newly constructed and we have not accessed this schema yet.
                // As such, this call will compute and save the schema from `st_table` and friends.
                None => committed_state.schema_for_table(table_id)?,
            };
            let (table, blob_store) = committed_state.get_table_and_blob_store_or_create(table_id, &schema);
            unsafe {
                // Safety:
                // - The snapshot is uncorrupted because reconstructing it verified its hashes.
                // - The schema in `table` is either derived from the st_table and st_column,
                //   which were restored from the snapshot,
                //   or it is a known schema for a system table.
                // - We trust that the snapshot was consistent when created,
                //   so the layout used in the `pages` must be consistent with the schema.
                table.set_pages(pages, blob_store)?;
            }

            // Set the `rdb_num_table_rows` metric for the table.
            // NOTE: the `rdb_num_table_rows` metric is used by the query optimizer,
            // and therefore has performance implications and must not be disabled.
            DB_METRICS
                .rdb_num_table_rows
                .with_label_values(&database_identity, &table_id.0, &schema.table_name)
                .set(table.row_count as i64);

            // Also set the `rdb_table_size` metric for the table.
            let table_size = table.bytes_occupied_overestimate();
            DB_METRICS
                .rdb_table_size
                .with_label_values(&database_identity, &table_id.into(), &schema.table_name)
                .set(table_size as i64);
        }
        committed_state.rebuild_datastore_page_bytes();

        // Double check that our in-memory system table ids match the on-disk schemas.
        // committed_state.assert_system_table_schemas_match()?;

        // The next TX offset after restoring from a snapshot is one greater than the snapshotted offset.
        committed_state.next_tx_offset = tx_offset + 1;

        if trim_after_restore {
            committed_state.trim()?;
        }

        Ok(datastore)
    }

    /// Take a snapshot of this [`Locking`] datastore's [`CommittedState`]
    /// and store it in `repo`.
    ///
    /// On success, returns:
    ///
    /// - `None` if the committed state is empty
    ///   (i.e. no transactions have been committed yet)
    ///   and therefore no snapshot was created
    ///
    /// - or `Some` transaction offset for the newly created snapshot
    ///
    /// Returns an error if [`DynSnapshotRepo::create_snapshot`] returns an
    /// error.
    #[cfg(feature = "durability")]
    pub fn take_snapshot(&self, repo: &DynSnapshotRepo) -> Result<Option<TxOffset>> {
        Self::take_snapshot_internal(&self.committed_state, repo)?
            .map(|(_offset, snap)| snap.sync_all().map_err(Into::into))
            .transpose()
    }

    pub fn assert_system_tables_match(&self) -> Result<()> {
        let committed_state = self.committed_state.read_arc();
        committed_state.assert_system_table_schemas_match()
    }

    /// Returns committed datastore table page bytes.
    ///
    /// This reads the cached committed-state aggregate.
    pub fn datastore_page_bytes(&self) -> u64 {
        self.committed_state.read().datastore_page_bytes()
    }

    /// Returns committed datastore bytes.
    ///
    /// Currently just page and blobstore bytes.
    pub fn datastore_memory_bytes(&self) -> u64 {
        self.committed_state.read().datastore_memory_bytes()
    }

    #[cfg(feature = "durability")]
    pub fn take_snapshot_internal(
        committed_state: &RwLock<CommittedState>,
        repo: &DynSnapshotRepo,
    ) -> Result<Option<(TxOffset, BoxedPendingSnapshot)>> {
        let mut committed_state = committed_state.write();
        let Some(tx_offset) = committed_state.next_tx_offset.checked_sub(1) else {
            return Ok(None);
        };

        log::info!(
            "Capturing snapshot of database {:?} at TX offset {}",
            repo.database_identity(),
            tx_offset,
        );

        let (mut tables, blob_store) = committed_state.persistent_tables_and_blob_store();
        let unflushed_snapshot = repo.create_snapshot(&mut tables, blob_store.scan(), tx_offset)?;

        Ok(Some((tx_offset, unflushed_snapshot)))
    }

    /// Returns a list over all the currently connected clients,
    /// reading from the `st_clients` system table.
    pub fn connected_clients<'a>(
        &'a self,
        tx: &'a TxId,
    ) -> Result<impl Iterator<Item = Result<(Identity, ConnectionId)>> + 'a> {
        let iter = self.iter_tx(tx, ST_CLIENT_ID)?.map(|row_ref| {
            let row = StClientRow::try_from(row_ref?)?;
            Ok((row.identity.0, row.connection_id.0))
        });

        Ok(iter)
    }

    pub fn alter_table_access_mut_tx(&self, tx: &mut MutTxId, name: &str, access: StAccess) -> Result<()> {
        let table_id = self
            .table_id_from_name_mut_tx(tx, name)?
            .ok_or_else(|| TableError::NotFound(name.into()))?;

        tx.alter_table_access(table_id, access)
    }

    pub fn alter_table_cache_policy_mut_tx(
        &self,
        tx: &mut MutTxId,
        table_id: TableId,
        policy: TableCachePolicy,
    ) -> Result<()> {
        tx.alter_table_cache_policy(table_id, policy)
    }

    pub fn alter_table_primary_key_mut_tx(
        &self,
        tx: &mut MutTxId,
        name: &str,
        primary_key: Option<ColId>,
    ) -> Result<()> {
        let table_id = self
            .table_id_from_name_mut_tx(tx, name)?
            .ok_or_else(|| TableError::NotFound(name.into()))?;

        tx.alter_table_primary_key(table_id, primary_key)
    }

    pub fn alter_index_source_name_mut_tx(
        &self,
        tx: &mut MutTxId,
        index_id: IndexId,
        source_name: spacetimedb_sats::raw_identifier::RawNamespacedIdentifier,
    ) -> Result<()> {
        tx.alter_index_source_name(index_id, source_name)
    }

    pub fn alter_table_accessor_name_mut_tx(
        &self,
        tx: &mut MutTxId,
        table_id: TableId,
        new_alias: spacetimedb_schema::identifier::NamespacedIdentifier,
    ) -> Result<()> {
        tx.alter_table_accessor_name(table_id, new_alias)
    }

    pub fn alter_column_accessor_name_mut_tx(
        &self,
        tx: &mut MutTxId,
        table_id: TableId,
        col_id: ColId,
        new_alias: spacetimedb_schema::identifier::Identifier,
    ) -> Result<()> {
        tx.alter_column_accessor_name(table_id, col_id, new_alias)
    }

    pub fn alter_table_row_type_mut_tx(
        &self,
        tx: &mut MutTxId,
        table_id: TableId,
        column_schemas: Vec<ColumnSchema>,
    ) -> Result<()> {
        tx.alter_table_row_type(table_id, column_schemas)
    }

    pub fn alter_table_outbox_mut_tx(
        &self,
        tx: &mut MutTxId,
        table_id: TableId,
        outbox: Option<OutboxSchema>,
    ) -> Result<()> {
        tx.alter_table_outbox(table_id, outbox)
    }

    pub fn alter_event_table_row_type_mut_tx(
        &self,
        tx: &mut MutTxId,
        table_id: TableId,
        column_schemas: Vec<ColumnSchema>,
    ) -> Result<()> {
        tx.alter_event_table_row_type(table_id, column_schemas)
    }

    pub fn add_columns_to_table_mut_tx(
        &self,
        tx: &mut MutTxId,
        table_id: TableId,
        column_schemas: Vec<ColumnSchema>,
        defaults: Vec<AlgebraicValue>,
    ) -> Result<TableId> {
        tx.add_columns_to_table(table_id, column_schemas, defaults)
    }

    pub fn copy_sequence_allocations_mut_tx(
        &self,
        tx: &mut MutTxId,
        from_table: TableId,
        to_table: TableId,
    ) -> Result<()> {
        tx.copy_sequence_allocations(from_table, to_table)
    }

    pub fn move_table_aside_mut_tx(&self, tx: &mut MutTxId, table_id: TableId, prefix: &NamespacePath) -> Result<()> {
        tx.move_table_aside(table_id, prefix)
    }
}

impl DataRow for Locking {
    type RowId = RowPointer;
    type RowRef<'a> = RowRef<'a>;

    fn read_table_id(&self, row_ref: Self::RowRef<'_>) -> Result<TableId> {
        Ok(row_ref.read_col(StTableFields::TableId)?)
    }
}

impl Tx for Locking {
    type Tx = TxId;

    /// Begins a read-only transaction under the given `workload`.
    ///
    /// While this transaction is pending,
    /// other read-only transactions may be started,
    /// but new mutable transactions will block until there are no read-only transactions left.
    ///
    /// Blocks if a mutable transaction is pending.
    fn begin_tx(&self, workload: Workload) -> Self::Tx {
        let metrics = ExecutionMetrics::default();
        let ctx = ExecutionContext::with_workload(self.database_identity, workload);

        let timer = Instant::now();
        let committed_state_shared_lock = self.committed_state.read_arc();
        let lock_wait_time = timer.elapsed();

        Self::Tx {
            committed_state_shared_lock,
            lock_wait_time,
            timer,
            ctx,
            metrics,
        }
    }

    /// Release this read-only transaction,
    /// allowing new mutable transactions to start if this was the last read-only transaction.
    ///
    /// Returns:
    /// - [`TxOffset`], the smallest transaction offset visible to this transaction.
    /// - [`TxMetrics`], various measurements of the work performed by this transaction.
    /// - `ReducerName`, the name of the reducer which ran within this transaction.
    fn release_tx(&self, tx: Self::Tx) -> (TxOffset, TxMetrics, Option<ReducerName>) {
        tx.release()
    }
}

impl TxDatastore for Locking {
    type IterTx<'a>
        = TableScanIter<'a>
    where
        Self: 'a;
    type IterByColRangeTx<'a, R: RangeBounds<AlgebraicValue>>
        = IterByColRangeTx<'a, R>
    where
        Self: 'a;
    type IterByColEqTx<'a, 'r>
        = IterByColEqTx<'a, 'r>
    where
        Self: 'a;

    fn iter_tx<'a>(&'a self, tx: &'a Self::Tx, table_id: TableId) -> Result<Self::IterTx<'a>> {
        tx.iter(table_id)
    }

    fn iter_by_col_range_tx<'a, R: RangeBounds<AlgebraicValue>>(
        &'a self,
        tx: &'a Self::Tx,
        table_id: TableId,
        cols: impl Into<ColList>,
        range: R,
    ) -> Result<Self::IterByColRangeTx<'a, R>> {
        tx.iter_by_col_range(table_id, cols.into(), range)
    }

    fn iter_by_col_eq_tx<'a, 'r>(
        &'a self,
        tx: &'a Self::Tx,
        table_id: TableId,
        cols: impl Into<ColList>,
        value: &'r AlgebraicValue,
    ) -> Result<Self::IterByColEqTx<'a, 'r>> {
        tx.iter_by_col_eq(table_id, cols, value)
    }

    fn table_id_exists_tx(&self, tx: &Self::Tx, table_id: &TableId) -> bool {
        tx.table_name(*table_id).is_some()
    }

    fn table_id_from_name_tx(&self, tx: &Self::Tx, table_name: &str) -> Result<Option<TableId>> {
        tx.table_id_from_name_or_alias(table_name)
    }

    fn table_name_from_id_tx<'a>(&'a self, tx: &'a Self::Tx, table_id: TableId) -> Result<Option<Cow<'a, str>>> {
        Ok(tx.table_name(table_id).map(Cow::Borrowed))
    }

    fn schema_for_table_tx(&self, tx: &Self::Tx, table_id: TableId) -> Result<Arc<TableSchema>> {
        tx.schema_for_table(table_id)
    }

    fn get_all_tables_tx(&self, tx: &Self::Tx) -> Result<Vec<Arc<TableSchema>>> {
        self.iter_tx(tx, ST_TABLE_ID)?
            .map(|row_ref| {
                let row_ref = row_ref?;
                let table_id = row_ref.read_col(StTableFields::TableId)?;
                self.schema_for_table_tx(tx, table_id)
            })
            .collect()
    }

    fn metadata(&self, tx: &Self::Tx) -> Result<Option<Metadata>> {
        self.iter_tx(tx, ST_MODULE_ID)?
            .next()
            .transpose()?
            .map(metadata_from_row)
            .transpose()
    }

    fn program(&self, tx: &Self::Tx) -> Result<Option<Program>> {
        self.iter_tx(tx, ST_MODULE_ID)?
            .next()
            .transpose()?
            .map(|row_ref| {
                let StModuleRow {
                    program_kind,
                    program_hash,
                    program_bytes,
                    ..
                } = row_ref.try_into()?;
                Ok(Program {
                    hash: program_hash,
                    bytes: program_bytes,
                    kind: program_kind,
                })
            })
            .transpose()
    }
}

impl MutTxDatastore for Locking {
    type IterMutTx<'a>
        = IterMutTx<'a>
    where
        Self: 'a;
    type IterByColRangeMutTx<'a, R: RangeBounds<AlgebraicValue>> = IterByColRangeMutTx<'a, R>;
    type IterByColEqMutTx<'a, 'r>
        = IterByColEqMutTx<'a, 'r>
    where
        Self: 'a;

    fn create_table_mut_tx(&self, tx: &mut Self::MutTx, schema: TableSchema) -> Result<TableId> {
        tx.create_table(schema)
    }

    /// This function is used to get the `ProductType` of the rows in a
    /// particular table.  This will be the `ProductType` as viewed through the
    /// lens of the current transaction. Because it is expensive to compute the
    /// `ProductType` in the context of the transaction, we cache the current
    /// `ProductType` as long as you have not made any changes to the schema of
    /// the table for in the current transaction.  If the cache is invalid, we
    /// fallback to computing the `ProductType` from the underlying datastore.
    ///
    /// NOTE: If you change the system tables directly rather than using the
    /// provided functions for altering tables, then the cache may incorrectly
    /// reflect the schema of the table.q
    ///
    /// This function is known to be called quite frequently.
    fn row_type_for_table_mut_tx<'tx>(&self, tx: &'tx Self::MutTx, table_id: TableId) -> Result<RowTypeForTable<'tx>> {
        tx.row_type_for_table(table_id)
    }

    /// IMPORTANT! This function is relatively expensive, and much more
    /// expensive than `row_type_for_table_mut_tx`.  Prefer
    /// `row_type_for_table_mut_tx` if you only need to access the `ProductType`
    /// of the table.
    fn schema_for_table_mut_tx(&self, tx: &Self::MutTx, table_id: TableId) -> Result<Arc<TableSchema>> {
        tx.schema_for_table(table_id)
    }

    /// This function is relatively expensive because it needs to be
    /// transactional, however we don't expect to be dropping tables very often.
    fn drop_table_mut_tx(&self, tx: &mut Self::MutTx, table_id: TableId) -> Result<()> {
        tx.drop_table(table_id)
    }

    fn rename_table_mut_tx(&self, tx: &mut Self::MutTx, table_id: TableId, new_name: TableName) -> Result<()> {
        tx.rename_table(table_id, new_name)
    }

    fn view_id_from_name_mut_tx(&self, tx: &Self::MutTx, view_name: &str) -> Result<Option<ViewId>> {
        tx.view_id_from_name(view_name)
    }

    fn table_id_from_name_mut_tx(&self, tx: &Self::MutTx, table_name: &str) -> Result<Option<TableId>> {
        tx.table_id_from_name_or_alias(table_name)
    }

    fn table_id_exists_mut_tx(&self, tx: &Self::MutTx, table_id: &TableId) -> bool {
        tx.table_name(*table_id).is_some()
    }

    fn table_name_from_id_mut_tx<'a>(&'a self, tx: &'a Self::MutTx, table_id: TableId) -> Result<Option<Cow<'a, str>>> {
        tx.table_name_from_id(table_id)
            .map(|opt| opt.map(|s| Cow::Owned(s.into())))
    }

    fn create_index_mut_tx(&self, tx: &mut Self::MutTx, index_schema: IndexSchema, is_unique: bool) -> Result<IndexId> {
        tx.create_index(index_schema, is_unique)
    }

    fn drop_index_mut_tx(&self, tx: &mut Self::MutTx, index_id: IndexId) -> Result<()> {
        tx.drop_index(index_id)
    }

    fn alter_index_source_name_mut_tx(
        &self,
        tx: &mut Self::MutTx,
        index_id: IndexId,
        source_name: spacetimedb_sats::raw_identifier::RawNamespacedIdentifier,
    ) -> Result<()> {
        tx.alter_index_source_name(index_id, source_name)
    }

    fn alter_table_accessor_name_mut_tx(
        &self,
        tx: &mut Self::MutTx,
        table_id: TableId,
        new_alias: spacetimedb_schema::identifier::NamespacedIdentifier,
    ) -> Result<()> {
        tx.alter_table_accessor_name(table_id, new_alias)
    }

    fn alter_column_accessor_name_mut_tx(
        &self,
        tx: &mut Self::MutTx,
        table_id: TableId,
        col_id: ColId,
        new_alias: spacetimedb_schema::identifier::Identifier,
    ) -> Result<()> {
        tx.alter_column_accessor_name(table_id, col_id, new_alias)
    }

    fn index_id_from_name_mut_tx(&self, tx: &Self::MutTx, index_name: &str) -> Result<Option<IndexId>> {
        tx.index_id_from_name_or_alias(index_name)
    }

    fn get_next_sequence_value_mut_tx(&self, tx: &mut Self::MutTx, seq_id: SequenceId) -> Result<i128> {
        tx.get_next_sequence_value(seq_id)
    }

    fn create_sequence_mut_tx(&self, tx: &mut Self::MutTx, sequence_schema: SequenceSchema) -> Result<SequenceId> {
        tx.create_sequence(sequence_schema)
    }

    fn drop_sequence_mut_tx(&self, tx: &mut Self::MutTx, seq_id: SequenceId) -> Result<()> {
        tx.drop_sequence(seq_id)
    }

    fn sequence_id_from_name_mut_tx(&self, tx: &Self::MutTx, sequence_name: &str) -> Result<Option<SequenceId>> {
        tx.sequence_id_from_name(sequence_name)
    }

    fn create_constraint_mut_tx(&self, tx: &mut Self::MutTx, constraint: ConstraintSchema) -> Result<ConstraintId> {
        tx.create_constraint(constraint)
    }

    fn drop_constraint_mut_tx(&self, tx: &mut Self::MutTx, constraint_id: ConstraintId) -> Result<()> {
        tx.drop_constraint(constraint_id)
    }

    fn constraint_id_from_name(&self, tx: &Self::MutTx, constraint_name: &str) -> Result<Option<ConstraintId>> {
        tx.constraint_id_from_name(constraint_name)
    }

    fn iter_mut_tx<'a>(&'a self, tx: &'a Self::MutTx, table_id: TableId) -> Result<Self::IterMutTx<'a>> {
        tx.iter(table_id)
    }

    fn iter_by_col_range_mut_tx<'a, R: RangeBounds<AlgebraicValue>>(
        &'a self,
        tx: &'a Self::MutTx,
        table_id: TableId,
        cols: impl Into<ColList>,
        range: R,
    ) -> Result<Self::IterByColRangeMutTx<'a, R>> {
        tx.iter_by_col_range(table_id, cols.into(), range)
    }

    fn iter_by_col_eq_mut_tx<'a, 'r>(
        &'a self,
        tx: &'a Self::MutTx,
        table_id: TableId,
        cols: impl Into<ColList>,
        value: &'r AlgebraicValue,
    ) -> Result<Self::IterByColEqMutTx<'a, 'r>> {
        tx.iter_by_col_eq(table_id, cols.into(), value)
    }

    fn get_mut_tx<'a>(
        &self,
        tx: &'a Self::MutTx,
        table_id: TableId,
        row_ptr: &'a Self::RowId,
    ) -> Result<Option<Self::RowRef<'a>>> {
        // TODO(perf, deep-integration): Rework this interface so that `row_ptr` can be trusted.
        tx.get(table_id, *row_ptr)
    }

    fn delete_mut_tx<'a>(
        &'a self,
        tx: &'a mut Self::MutTx,
        table_id: TableId,
        row_ptrs: impl IntoIterator<Item = Self::RowId>,
    ) -> u32 {
        let mut num_deleted = 0;
        for row_ptr in row_ptrs {
            match tx.delete(table_id, row_ptr) {
                Err(e) => log::error!("delete_mut_tx: {e:?}"),
                Ok(b) => num_deleted += b as u32,
            }
        }
        num_deleted
    }

    fn delete_by_rel_mut_tx(
        &self,
        tx: &mut Self::MutTx,
        table_id: TableId,
        relation: impl IntoIterator<Item = ProductValue>,
    ) -> u32 {
        let mut num_deleted = 0;
        for row in relation {
            match tx.delete_by_row_value(table_id, &row) {
                Err(e) => log::error!("delete_by_rel_mut_tx: {e:?}"),
                Ok(b) => num_deleted += b as u32,
            }
        }
        num_deleted
    }

    fn insert_mut_tx<'a>(
        &'a self,
        tx: &'a mut Self::MutTx,
        table_id: TableId,
        row: &[u8],
    ) -> Result<(ColList, RowRef<'a>, InsertFlags)> {
        let (gens, row_ref, insert_flags) = tx.insert::<true>(table_id, row)?;
        Ok((gens, row_ref.collapse(), insert_flags))
    }

    fn update_mut_tx<'a>(
        &'a self,
        tx: &'a mut Self::MutTx,
        table_id: TableId,
        index_id: IndexId,
        row: &[u8],
    ) -> Result<(ColList, RowRef<'a>, UpdateFlags)> {
        let (gens, row_ref, update_flags) = tx.update(table_id, index_id, row)?;
        Ok((gens, row_ref.collapse(), update_flags))
    }

    fn metadata_mut_tx(&self, tx: &Self::MutTx) -> Result<Option<Metadata>> {
        tx.iter(ST_MODULE_ID)?
            .next()
            .transpose()?
            .map(metadata_from_row)
            .transpose()
    }

    fn update_program(&self, tx: &mut Self::MutTx, program: Program) -> Result<()> {
        let old = tx
            .iter(ST_MODULE_ID)?
            .next()
            .transpose()?
            .map(|row| {
                let ptr = row.pointer();
                let row = StModuleRow::try_from(row)?;
                Ok::<_, DatastoreError>((ptr, row))
            })
            .transpose()?;
        match old {
            Some((ptr, mut row)) => {
                row.program_kind = program.kind;
                row.program_hash = program.hash;
                row.program_bytes = program.bytes;

                tx.delete(ST_MODULE_ID, ptr)?;
                tx.insert_via_serialize_bsatn(ST_MODULE_ID, &row).map(drop)
            }

            None => Err(anyhow!(
                "database {} improperly initialized: no metadata",
                self.database_identity
            )
            .into()),
        }
    }
}

/// Various measurements, needed for metrics, of the work performed by a transaction.
#[must_use = "TxMetrics should be reported"]
#[cfg_attr(not(feature = "metrics"), allow(dead_code))]
pub struct TxMetrics {
    /// The transaction metrics for a particular table.
    /// The value `None` for a [`TableId`] means that it was deleted.
    table_stats: HashMap<TableId, Option<TableStats>>,
    workload: WorkloadType,
    database_identity: Identity,
    elapsed_time: Duration,
    lock_wait_time: Duration,
    committed: bool,
    exec_metrics: ExecutionMetrics,
}

#[cfg_attr(not(feature = "metrics"), allow(dead_code))]
struct TableStats {
    /// The number of rows in the table after this transaction.
    ///
    /// Derived from [`Table::row_count`](spacetimedb_table::table::Table::row_count).
    row_count: u64,
    /// The number of bytes occupied by the pages and the blob store after this transaction.
    ///
    /// Derived from [`Table::bytes_occupied_overestimate`](spacetimedb_table::table::Table::bytes_occupied_overestimate).
    bytes_occupied_overestimate: usize,
    /// The number of indices after this transaction.
    ///
    /// Derived from [`Table::num_indices`](spacetimedb_table::table::Table::num_indices).
    num_indices: usize,
}

pub trait MetricsRecorder {
    fn record(&self, metrics: &ExecutionMetrics);
}

impl TxMetrics {
    /// Compute transaction metrics that we can report once the tx lock is released.
    pub(super) fn new(
        ctx: &ExecutionContext,
        tx_timer: Instant,
        lock_wait_time: Duration,
        exec_metrics: ExecutionMetrics,
        committed: bool,
        tx_data: Option<&TxData>,
        committed_state: &CommittedState,
    ) -> TxMetrics {
        let workload = ctx.workload();
        let database_identity = ctx.database_identity();
        let elapsed_time = tx_timer.elapsed();

        // For each table, collect the extra stats, that we don't have in `tx_data`.
        let table_stats = tx_data
            .map(|tx_data| {
                let mut table_stats = HashMap::with_capacity(tx_data.num_tables_affected());
                for (table_id, _) in tx_data.table_ids_and_names() {
                    let stats = committed_state.get_table(table_id).map(|table| TableStats {
                        row_count: table.row_count,
                        bytes_occupied_overestimate: table.bytes_occupied_overestimate(),
                        num_indices: table.num_indices(),
                    });
                    table_stats.insert(table_id, stats);
                }
                table_stats
            })
            .unwrap_or_default();

        TxMetrics {
            table_stats,
            workload,
            database_identity,
            elapsed_time,
            lock_wait_time,
            exec_metrics,
            committed,
        }
    }

    /// Reports the metrics for `reducer` using `get_exec_counter` to retrieve the metrics counters.
    #[cfg(feature = "metrics")]
    pub fn report<'a, R: MetricsRecorder + 'a>(
        &self,
        tx_data: Option<&TxData>,
        reducer: Option<&ReducerName>,
        get_exec_counter: impl FnOnce(WorkloadType) -> &'a R,
    ) {
        let workload = &self.workload;
        let db = &self.database_identity;

        let cpu_time = self.elapsed_time - self.lock_wait_time;

        let elapsed_time = self.elapsed_time.as_secs_f64();
        let cpu_time = cpu_time.as_secs_f64();

        let reducer = reducer.map(|r| &**r).unwrap_or_default();

        // Increment tx counter
        DB_METRICS
            .rdb_num_txns
            .with_label_values(workload, db, reducer, &self.committed)
            .inc();
        // Record tx cpu time
        DB_METRICS
            .rdb_txn_cpu_time_sec
            .with_label_values(workload, db, reducer)
            .observe(cpu_time);
        // Record tx elapsed time
        DB_METRICS
            .rdb_txn_elapsed_time_sec
            .with_label_values(workload, db, reducer)
            .observe(elapsed_time);

        get_exec_counter(self.workload).record(&self.exec_metrics);

        if let Some(tx_data) = tx_data {
            for (table_id, table_entry) in tx_data.iter_table_entries() {
                let table_name = &table_entry.table_name;

                if let Some(stats) = self.table_stats.get(&table_id).unwrap() {
                    // Update table rows and table size gauges.
                    DB_METRICS
                        .rdb_num_table_rows
                        .with_label_values(db, &table_id.0, table_name)
                        .set(stats.row_count as i64);
                    DB_METRICS
                        .rdb_table_size
                        .with_label_values(db, &table_id.0, table_name)
                        .set(stats.bytes_occupied_overestimate as i64);

                    // Record inserts.
                    let num_inserts = table_entry.inserts.len() as u64;
                    let num_indices = stats.num_indices as u64;
                    // Increment rows inserted counter.
                    DB_METRICS
                        .rdb_num_rows_inserted
                        .with_label_values(workload, db, reducer, &table_id.0, table_name)
                        .inc_by(num_inserts);
                    // We don't have sparse indexes, so we can just multiply by the number of indexes.
                    if stats.num_indices > 0 {
                        // Increment index rows inserted counter
                        DB_METRICS
                            .rdb_num_index_entries_inserted
                            .with_label_values(workload, db, reducer, &table_id.0, table_name)
                            .inc_by(num_inserts * num_indices);
                    }

                    // Record deletes.
                    let num_deletes = table_entry.deletes.len() as u64;
                    let num_indices = stats.num_indices as u64;

                    // Increment rows deleted counter.
                    DB_METRICS
                        .rdb_num_rows_deleted
                        .with_label_values(workload, db, reducer, &table_id.0, table_name)
                        .inc_by(num_deletes);

                    // We don't have sparse indexes, so we can just multiply by the number of indexes.
                    if num_indices > 0 {
                        // Increment index rows deleted counter.
                        DB_METRICS
                            .rdb_num_index_entries_deleted
                            .with_label_values(workload, db, reducer, &table_id.0, table_name)
                            .inc_by(num_deletes * num_indices);
                    }
                } else {
                    // Table was dropped, remove the metrics.
                    let _ = DB_METRICS
                        .rdb_num_table_rows
                        .remove_label_values(db, &table_id.0, table_name);
                    let _ = DB_METRICS
                        .rdb_table_size
                        .remove_label_values(db, &table_id.0, table_name);
                    let _ = DB_METRICS.rdb_num_rows_inserted.remove_label_values(
                        workload,
                        db,
                        reducer,
                        &table_id.0,
                        table_name,
                    );
                    let _ = DB_METRICS.rdb_num_index_entries_inserted.remove_label_values(
                        workload,
                        db,
                        reducer,
                        &table_id.0,
                        table_name,
                    );
                    let _ = DB_METRICS.rdb_num_rows_deleted.remove_label_values(
                        workload,
                        db,
                        reducer,
                        &table_id.0,
                        table_name,
                    );
                    let _ = DB_METRICS.rdb_num_index_entries_deleted.remove_label_values(
                        workload,
                        db,
                        reducer,
                        &table_id.0,
                        table_name,
                    );
                }
            }
        }
    }
}

impl MutTx for Locking {
    type MutTx = MutTxId;

    /// Begins a mutable transaction under the given `isolation_level` and `workload`.
    ///
    /// While this transaction is pending,
    /// no other read-only  mutable transaction may happen or
    ///
    /// Blocks if a read-only or mutable transaction is pending.
    ///
    /// Note: We do not use the isolation level here because this implementation
    /// guarantees the highest isolation level, Serializable.
    fn begin_mut_tx(&self, _isolation_level: IsolationLevel, workload: Workload) -> Self::MutTx {
        let metrics = ExecutionMetrics::default();
        let ctx = ExecutionContext::with_workload(self.database_identity, workload);

        let timer = Instant::now();
        let committed_state_write_lock = self.committed_state.write_arc();
        let lock_wait_time = timer.elapsed();
        let tx_state = TxState::new(&committed_state_write_lock.storage);

        MutTxId {
            committed_state_write_lock,
            tx_state,
            lock_wait_time,
            read_sets: <_>::default(),
            view_instances: <_>::default(),
            timer,
            ctx,
            metrics,
            _not_send: std::marker::PhantomData,
        }
    }

    fn rollback_mut_tx(&self, tx: Self::MutTx) -> (TxOffset, TxMetrics, Option<ReducerName>) {
        tx.rollback()
    }

    /// This method only updates the in-memory `committed_state`.
    /// For durability, see `RelationalDB::commit_tx`.
    fn commit_mut_tx(&self, tx: Self::MutTx) -> Result<Option<(TxOffset, TxData, TxMetrics, Option<ReducerName>)>> {
        tx.commit().map(Some)
    }
}

impl Locking {
    #[cfg(any(feature = "test", test))]
    pub fn try_begin_mut_tx(&self, _isolation_level: IsolationLevel, workload: Workload) -> Option<MutTxId> {
        let metrics = ExecutionMetrics::default();
        let ctx = ExecutionContext::with_workload(self.database_identity, workload);

        let timer = Instant::now();
        let committed_state_write_lock = self.committed_state.try_write_arc()?;
        let lock_wait_time = timer.elapsed();
        let tx_state = TxState::new(&committed_state_write_lock.storage);

        Some(MutTxId {
            committed_state_write_lock,
            tx_state,
            lock_wait_time,
            read_sets: <_>::default(),
            view_instances: <_>::default(),
            timer,
            ctx,
            metrics,
            _not_send: std::marker::PhantomData,
        })
    }

    pub fn rollback_mut_tx_downgrade(&self, tx: MutTxId, workload: Workload) -> (TxMetrics, TxId) {
        tx.rollback_downgrade(workload)
    }

    /// This method only updates the in-memory `committed_state`.
    /// For durability, see `RelationalDB::commit_tx_downgrade`.
    pub fn commit_mut_tx_downgrade(&self, tx: MutTxId, workload: Workload) -> Result<(TxData, TxMetrics, TxId)> {
        tx.commit_downgrade(workload)
    }

    /// Commit `tx` and invoke `before_release` while the write lock is still held.
    #[allow(clippy::type_complexity)]
    pub fn commit_mut_tx_and_then(
        &self,
        tx: MutTxId,
        before_release: impl FnOnce(&Arc<TxData>),
    ) -> Result<Option<(TxOffset, Arc<TxData>, TxMetrics, Option<ReducerName>, u64)>> {
        tx.commit_and_then(before_release).map(Some)
    }

    /// Commit `tx`, invoke `before_downgrade` while the write lock is still held,
    /// then downgrade the lock to a read-only transaction.
    pub fn commit_mut_tx_downgrade_and_then(
        &self,
        tx: MutTxId,
        workload: Workload,
        before_downgrade: impl FnOnce(&Arc<TxData>),
    ) -> Result<(Arc<TxData>, TxMetrics, TxId, u64)> {
        tx.commit_downgrade_and_then(workload, before_downgrade)
    }
}

/// Construct a [`Metadata`] from the given [`RowRef`],
/// reading only the columns necessary to construct the value.
fn metadata_from_row(row: RowRef<'_>) -> Result<Metadata> {
    Ok(Metadata {
        database_identity: read_identity_from_col(&row, StModuleFields::DatabaseIdentity)?,
        owner_identity: read_identity_from_col(&row, StModuleFields::OwnerIdentity)?,
        program_hash: read_hash_from_col(&row, StModuleFields::ProgramHash)?,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::error::IndexError;
    use crate::locking_tx_datastore::tx_state::PendingSchemaChange;
    use crate::locking_tx_datastore::ViewCallInfo;
    use crate::system_tables::{
        system_tables, IdentityViaU256, StColumnRow, StConnectionCredentialsFields, StConstraintData,
        StConstraintFields, StConstraintRow, StEventTableFields, StInboundMsgResultStatus, StInboundMsgRow,
        StInboundStreamRow, StIndexAlgorithm, StIndexFields, StIndexRow, StOutboundMsgRow, StOutboundStreamRow,
        StRowLevelSecurityFields, StScheduledFields, StSequenceFields, StSequenceRow, StTableRow, StVarFields,
        StViewArgFields, StViewEventFields, StViewFields, ST_CLIENT_ID, ST_CLIENT_NAME, ST_COLUMN_ACCESSOR_ID,
        ST_COLUMN_ACCESSOR_NAME, ST_COLUMN_ID, ST_COLUMN_NAME, ST_CONNECTION_CREDENTIALS_ID,
        ST_CONNECTION_CREDENTIALS_NAME, ST_CONSTRAINT_ID, ST_CONSTRAINT_NAME, ST_EVENT_TABLE_ID, ST_EVENT_TABLE_NAME,
        ST_INDEX_ACCESSOR_ID, ST_INDEX_ACCESSOR_NAME, ST_INDEX_ID, ST_INDEX_NAME, ST_MODULE_NAME,
        ST_RESERVED_SEQUENCE_RANGE, ST_ROW_LEVEL_SECURITY_ID, ST_ROW_LEVEL_SECURITY_NAME, ST_SCHEDULED_ID,
        ST_SCHEDULED_NAME, ST_SEQUENCE_ID, ST_SEQUENCE_NAME, ST_TABLE_ACCESSOR_ID, ST_TABLE_ACCESSOR_NAME,
        ST_TABLE_CACHE_POLICY_ID, ST_TABLE_CACHE_POLICY_NAME, ST_TABLE_NAME, ST_VAR_ID, ST_VAR_NAME, ST_VIEW_ARG_ID,
        ST_VIEW_ARG_NAME, ST_VIEW_COLUMN_ID, ST_VIEW_COLUMN_NAME, ST_VIEW_EVENT_ID, ST_VIEW_EVENT_NAME, ST_VIEW_ID,
        ST_VIEW_NAME, ST_VIEW_PARAM_ID, ST_VIEW_PARAM_NAME, ST_VIEW_SUB_ID, ST_VIEW_SUB_NAME,
    };
    use crate::system_tables::{
        ST_ENV_ID, ST_ENV_NAME, ST_FILE_DELETED_ID, ST_FILE_DELETED_NAME, ST_FILE_ID, ST_FILE_NAME, ST_FILE_STAGED_ID,
        ST_FILE_STAGED_NAME, ST_FILE_STORAGE_ID, ST_FILE_STORAGE_NAME, ST_INBOUND_MSG_ID, ST_INBOUND_MSG_NAME,
        ST_INBOUND_STREAM_ID, ST_INBOUND_STREAM_NAME, ST_OUTBOUND_MSG_ID, ST_OUTBOUND_MSG_NAME, ST_OUTBOUND_STREAM_ID,
        ST_OUTBOUND_STREAM_NAME, ST_OUTBOX_ID, ST_OUTBOX_NAME, ST_UPLOAD_ID, ST_UPLOAD_NAME,
    };
    use crate::traits::{IsolationLevel, MutTx};
    use crate::Result;
    use bytes::Bytes;
    use core::{fmt, mem};
    use itertools::Itertools;
    use pretty_assertions::{assert_eq, assert_matches};
    use spacetimedb_execution::dml::MutDatastore as _;
    use spacetimedb_execution::Datastore;
    use spacetimedb_lib::db::auth::{StAccess, StTableType};
    use spacetimedb_lib::error::ResultTest;
    use spacetimedb_lib::st_var::StVarValue;
    use spacetimedb_lib::{resolved_type_via_v9, Identity, ScheduleAt, TimeDuration};
    use spacetimedb_primitives::{col_list, ArgId, ColId, ColSet, ScheduleId, TableId, ViewId};
    use spacetimedb_sats::algebraic_value::ser::value_serialize;
    use spacetimedb_sats::bsatn::{to_vec, ToBsatn};
    use spacetimedb_sats::layout::RowTypeLayout;
    use spacetimedb_sats::raw_identifier::RawNamespacedIdentifier;
    use spacetimedb_sats::{product, AlgebraicType, GroundSpacetimeType, SumTypeVariant, SumValue};
    use spacetimedb_schema::def::BTreeAlgorithm;
    use spacetimedb_schema::identifier::{Identifier, NamespacedIdentifier};
    use spacetimedb_schema::reducer_name::ReducerName;
    use spacetimedb_schema::schema::{
        columns_to_row_type, ColumnSchema, ConstraintSchema, IndexSchema, OutboxSchema, RowLevelSecuritySchema,
        ScheduleSchema, SequenceSchema, TableCachePolicy,
    };
    use spacetimedb_schema::table_name::TableName;
    use spacetimedb_table::blob_store::BlobHash;
    use spacetimedb_table::tiered::{metrics::CacheTier, BlobError, ByteBudget, ByteBudgetConfig};

    /// For the first user-created table, sequences in the system tables start
    /// from this value.
    /// N.B. This used to be one higher (before 1.4) because of how we treated `allocated`.
    const FIRST_NON_SYSTEM_ID: u32 = ST_RESERVED_SEQUENCE_RANGE;

    /// Utility to query the system tables and return their concrete table row
    pub struct SystemTableQuery<'a> {
        db: &'a MutTxId,
    }

    fn query_st_tables(tx: &MutTxId) -> SystemTableQuery<'_> {
        SystemTableQuery { db: tx }
    }

    impl SystemTableQuery<'_> {
        pub fn scan_st_tables(&self) -> Result<Vec<StTableRow>> {
            Ok(self
                .db
                .iter(ST_TABLE_ID)?
                .map(|row| StTableRow::try_from(row.unwrap()).unwrap())
                .sorted_by_key(|x| x.table_id)
                .collect::<Vec<_>>())
        }

        pub fn scan_st_tables_by_col(
            &self,
            cols: impl Into<ColList>,
            value: &AlgebraicValue,
        ) -> Result<Vec<StTableRow>> {
            Ok(self
                .db
                .iter_by_col_eq(ST_TABLE_ID, cols.into(), value)?
                .map(|row| StTableRow::try_from(row.unwrap()).unwrap())
                .sorted_by_key(|x| x.table_id)
                .collect::<Vec<_>>())
        }

        pub fn scan_st_columns(&self) -> Result<Vec<StColumnRow>> {
            Ok(self
                .db
                .iter(ST_COLUMN_ID)?
                .map(|row| StColumnRow::try_from(row.unwrap()).unwrap())
                .sorted_by_key(|x| (x.table_id, x.col_pos))
                .collect::<Vec<_>>())
        }

        pub fn scan_st_columns_by_col(
            &self,
            cols: impl Into<ColList>,
            value: &AlgebraicValue,
        ) -> Result<Vec<StColumnRow>> {
            Ok(self
                .db
                .iter_by_col_eq(ST_COLUMN_ID, cols.into(), value)?
                .map(|row| StColumnRow::try_from(row.unwrap()).unwrap())
                .sorted_by_key(|x| (x.table_id, x.col_pos))
                .collect::<Vec<_>>())
        }

        pub fn scan_st_constraints(&self) -> Result<Vec<StConstraintRow>> {
            Ok(self
                .db
                .iter(ST_CONSTRAINT_ID)?
                .map(|row| StConstraintRow::try_from(row.unwrap()).unwrap())
                .sorted_by_key(|x| x.constraint_id)
                .collect::<Vec<_>>())
        }

        pub fn scan_st_sequences(&self) -> Result<Vec<StSequenceRow>> {
            Ok(self
                .db
                .iter(ST_SEQUENCE_ID)?
                .map(|row| StSequenceRow::try_from(row.unwrap()).unwrap())
                .sorted_by_key(|x| (x.table_id, x.sequence_id))
                .collect::<Vec<_>>())
        }

        pub fn scan_st_indexes(&self) -> Result<Vec<StIndexRow>> {
            Ok(self
                .db
                .iter(ST_INDEX_ID)?
                .map(|row| StIndexRow::try_from(row.unwrap()).unwrap())
                .sorted_by_key(|x| x.index_id)
                .collect::<Vec<_>>())
        }
    }

    pub(crate) fn u32_str_u32(a: u32, b: &str, c: u32) -> ProductValue {
        product![a, b, c]
    }

    fn get_datastore() -> Result<Locking> {
        Locking::bootstrap(Identity::ZERO, TieredStorageConfig::new_for_test())
    }

    fn col(col: u16) -> ColList {
        col.into()
    }

    fn map_array<A, B: From<A>, const N: usize>(a: [A; N]) -> Vec<B> {
        map_array_fn(a, Into::into)
    }

    fn map_array_fn<A, B, F: Fn(A) -> B, const N: usize>(a: [A; N], f: F) -> Vec<B> {
        a.map(f).into()
    }

    struct IndexRow<'a> {
        id: u32,
        table: u32,
        col: ColList,
        name: &'a str,
    }
    impl From<IndexRow<'_>> for StIndexRow {
        fn from(value: IndexRow<'_>) -> Self {
            Self {
                index_id: value.id.into(),
                table_id: value.table.into(),
                index_name: RawNamespacedIdentifier::new(value.name),
                index_algorithm: StIndexAlgorithm::BTree { columns: value.col },
            }
        }
    }
    impl From<IndexRow<'_>> for IndexSchema {
        fn from(value: IndexRow<'_>) -> Self {
            let st = StIndexRow::from(value);
            st.into()
        }
    }

    struct TableRow<'a> {
        id: u32,
        name: &'a str,
        ty: StTableType,
        access: StAccess,
        primary_key: Option<ColId>,
    }
    impl From<TableRow<'_>> for StTableRow {
        fn from(value: TableRow<'_>) -> Self {
            Self {
                table_id: value.id.into(),
                table_name: TableName::for_test(value.name),
                table_type: value.ty,
                table_access: value.access,
                table_primary_key: value.primary_key.map(ColList::new),
            }
        }
    }

    struct ColRow<'a> {
        table: u32,
        pos: u16,
        name: &'a str,
        ty: AlgebraicType,
    }
    impl From<ColRow<'_>> for StColumnRow {
        fn from(value: ColRow<'_>) -> Self {
            Self {
                table_id: value.table.into(),
                col_pos: value.pos.into(),
                col_name: Identifier::for_test(value.name),
                col_type: value.ty.into(),
            }
        }
    }
    impl From<ColRow<'_>> for ColumnSchema {
        fn from(value: ColRow<'_>) -> Self {
            Self {
                table_id: value.table.into(),
                col_pos: value.pos.into(),
                col_name: Identifier::for_test(value.name),
                col_type: value.ty,
                alias: None,
            }
        }
    }

    struct SequenceRow<'a> {
        id: u32,
        name: &'a str,
        table: u32,
        col_pos: u16,
        start: i128,
    }
    impl From<SequenceRow<'_>> for StSequenceRow {
        fn from(value: SequenceRow<'_>) -> Self {
            Self {
                sequence_id: value.id.into(),
                sequence_name: RawNamespacedIdentifier::new(value.name),
                table_id: value.table.into(),
                col_pos: value.col_pos.into(),
                increment: 1,
                start: value.start,
                min_value: 1,
                max_value: i128::MAX,
                allocated: value.start,
            }
        }
    }

    impl From<SequenceRow<'_>> for SequenceSchema {
        fn from(value: SequenceRow<'_>) -> Self {
            Self {
                sequence_id: value.id.into(),
                sequence_name: RawNamespacedIdentifier::new(value.name),
                table_id: value.table.into(),
                col_pos: value.col_pos.into(),
                start: value.start,
            }
        }
    }

    struct ConstraintRow<'a> {
        constraint_id: u32,
        constraint_name: &'a str,
        table_id: u32,
        unique_columns: ColList,
    }
    impl From<ConstraintRow<'_>> for StConstraintRow {
        fn from(value: ConstraintRow<'_>) -> Self {
            Self {
                constraint_id: value.constraint_id.into(),
                constraint_name: RawNamespacedIdentifier::new(value.constraint_name),
                table_id: value.table_id.into(),
                constraint_data: StConstraintData::Unique {
                    columns: value.unique_columns.into(),
                },
            }
        }
    }

    impl From<ConstraintRow<'_>> for ConstraintSchema {
        fn from(value: ConstraintRow<'_>) -> Self {
            let st = StConstraintRow::from(value);
            st.into()
        }
    }

    fn begin_tx(datastore: &Locking) -> TxId {
        datastore.begin_tx(Workload::ForTests)
    }

    pub(crate) fn begin_mut_tx(datastore: &Locking) -> MutTxId {
        datastore.begin_mut_tx(IsolationLevel::Serializable, Workload::ForTests)
    }

    pub(crate) fn commit(datastore: &Locking, tx: MutTxId) -> ResultTest<TxData> {
        let (_, tx_data, _, _) = datastore.commit_mut_tx(tx)?.expect("commit should produce `TxData`");
        Ok(tx_data)
    }

    #[rustfmt::skip]
    fn basic_table_schema_cols() -> [ColRow<'static>; 3] {
        let table = FIRST_NON_SYSTEM_ID;
        [
            ColRow { table, pos: 0, name: "id", ty: AlgebraicType::U32 },
            ColRow { table, pos: 1, name: "name", ty: AlgebraicType::String },
            ColRow { table, pos: 2, name: "age", ty: AlgebraicType::U32 },
        ]
    }

    fn basic_indices() -> Vec<IndexSchema> {
        vec![
            IndexSchema::for_test("Foo_id_idx_btree", BTreeAlgorithm::from(0)),
            IndexSchema::for_test("Foo_name_idx_btree", BTreeAlgorithm::from(1)),
        ]
    }

    fn extract_index_id(datastore: &Locking, tx: &MutTxId, index: &IndexSchema) -> ResultTest<IndexId> {
        let index_id = datastore.index_id_from_name_mut_tx(tx, &index.index_name)?;
        Ok(index_id.expect("the index should exist"))
    }

    fn basic_constraints() -> Vec<ConstraintSchema> {
        vec![
            ConstraintSchema::unique_for_test("Foo_id_key", 0),
            ConstraintSchema::unique_for_test("Foo_name_key", 1),
        ]
    }

    fn user_public_table(
        cols: impl Into<Vec<ColumnSchema>>,
        indices: impl Into<Vec<IndexSchema>>,
        constraints: impl Into<Vec<ConstraintSchema>>,
        seqs: impl Into<Vec<SequenceSchema>>,
        schedule: Option<ScheduleSchema>,
        pk: Option<ColId>,
    ) -> TableSchema {
        let mut schema = TableSchema::new(
            TableId::SENTINEL,
            TableName::for_test("Foo"),
            None,
            cols.into(),
            indices.into(),
            constraints.into(),
            seqs.into(),
            StTableType::User,
            StAccess::Public,
            schedule,
            pk,
            false,
            None,
            None,
        );
        schema.cache_policy = TableCachePolicy::NoRequirement;

        schema
    }

    fn basic_table_schema_with_indices(
        indices: impl Into<Vec<IndexSchema>>,
        constraints: impl Into<Vec<ConstraintSchema>>,
    ) -> TableSchema {
        let seq = SequenceSchema {
            sequence_id: SequenceId::SENTINEL,
            table_id: TableId::SENTINEL,
            col_pos: 0.into(),
            sequence_name: "Foo_id_seq".into(),
            start: 1,
        };
        user_public_table(
            map_array(basic_table_schema_cols()),
            indices,
            constraints,
            vec![seq],
            None,
            None,
        )
    }

    #[rustfmt::skip]
    fn basic_table_schema_created() -> TableSchema {
        let table = TableId::SENTINEL.into();
        let seq_start = FIRST_NON_SYSTEM_ID;

        user_public_table(
            map_array(basic_table_schema_cols()),
             map_array([
                IndexRow { id: seq_start,     table, col: ColList::new(0.into()), name: "Foo_id_idx_btree", },
                IndexRow { id: seq_start + 1, table, col: ColList::new(1.into()), name: "Foo_name_idx_btree", },
            ]),
            map_array([
                ConstraintRow { constraint_id: seq_start,     table_id: table, unique_columns: col(0), constraint_name: "Foo_id_key" },
                ConstraintRow { constraint_id: seq_start + 1, table_id: table, unique_columns: col(1), constraint_name: "Foo_name_key" }
            ]),
             map_array([
                SequenceRow { id: seq_start, table, col_pos: 0, name: "Foo_id_seq", start: 1 }
            ]),
            None,
            None
        )
    }

    fn setup_table_with_indices(
        indices: impl Into<Vec<IndexSchema>>,
        constraints: impl Into<Vec<ConstraintSchema>>,
    ) -> ResultTest<(Locking, MutTxId, TableId)> {
        let datastore = get_datastore()?;
        let mut tx = begin_mut_tx(&datastore);
        let schema = basic_table_schema_with_indices(indices, constraints);
        let table_id = datastore.create_table_mut_tx(&mut tx, schema)?;
        Ok((datastore, tx, table_id))
    }

    fn setup_table() -> ResultTest<(Locking, MutTxId, TableId)> {
        setup_table_with_indices(basic_indices(), basic_constraints())
    }

    fn random_row() -> ProductValue {
        u32_str_u32(42, "foo", 24)
    }

    pub(crate) fn all_rows(datastore: &Locking, tx: &MutTxId, table_id: TableId) -> Vec<ProductValue> {
        datastore
            .iter_mut_tx(tx, table_id)
            .unwrap()
            .map(|r| r.unwrap().to_product_value().clone())
            .collect()
    }

    fn all_rows_tx(tx: &TxId, table_id: TableId) -> Vec<ProductValue> {
        tx.iter(table_id)
            .unwrap()
            .map(|r| r.unwrap().to_product_value().clone())
            .collect()
    }

    fn insert<'a>(
        datastore: &'a Locking,
        tx: &'a mut MutTxId,
        table_id: TableId,
        row: &ProductValue,
    ) -> Result<(AlgebraicValue, RowRef<'a>)> {
        let row = to_vec(&row).unwrap();
        let (gen_cols, row_ref, _) = datastore.insert_mut_tx(tx, table_id, &row)?;
        let gen_cols = row_ref.project(&gen_cols)?;
        Ok((gen_cols, row_ref))
    }

    fn update<'a>(
        datastore: &'a Locking,
        tx: &'a mut MutTxId,
        table_id: TableId,
        index_id: IndexId,
        row: &ProductValue,
    ) -> Result<(AlgebraicValue, RowRef<'a>)> {
        let row = to_vec(&row).unwrap();
        let (gen_cols, row_ref, _) = datastore.update_mut_tx(tx, table_id, index_id, &row)?;
        let gen_cols = row_ref.project(&gen_cols)?;
        Ok((gen_cols, row_ref))
    }

    #[test]
    fn test_bootstrapping_sets_up_tables() -> ResultTest<()> {
        let datastore = get_datastore()?;
        let tx = begin_mut_tx(&datastore);
        let query = query_st_tables(&tx);
        #[rustfmt::skip]
        assert_eq!(query.scan_st_tables()?, map_array([
            TableRow { id: ST_TABLE_ID.into(), name: ST_TABLE_NAME, ty: StTableType::System, access: StAccess::Public, primary_key: Some(StTableFields::TableId.into()) },
            TableRow { id: ST_COLUMN_ID.into(), name: ST_COLUMN_NAME, ty: StTableType::System, access: StAccess::Public, primary_key: None },
            TableRow { id: ST_SEQUENCE_ID.into(), name: ST_SEQUENCE_NAME, ty: StTableType::System, access: StAccess::Public, primary_key: Some(StSequenceFields::SequenceId.into()) },
            TableRow { id: ST_INDEX_ID.into(), name: ST_INDEX_NAME, ty: StTableType::System, access: StAccess::Public, primary_key: Some(StIndexFields::IndexId.into()) },
            TableRow { id: ST_CONSTRAINT_ID.into(), name: ST_CONSTRAINT_NAME, ty: StTableType::System, access: StAccess::Public, primary_key: Some(StConstraintFields::ConstraintId.into()) },
            TableRow { id: ST_MODULE_ID.into(), name: ST_MODULE_NAME, ty: StTableType::System, access: StAccess::Public, primary_key: None },
            TableRow { id: ST_CLIENT_ID.into(), name: ST_CLIENT_NAME, ty: StTableType::System, access: StAccess::Public, primary_key: None },
            TableRow { id: ST_VAR_ID.into(), name: ST_VAR_NAME, ty: StTableType::System, access: StAccess::Public, primary_key: Some(StVarFields::Name.into()) },
            TableRow { id: ST_SCHEDULED_ID.into(), name: ST_SCHEDULED_NAME, ty: StTableType::System, access: StAccess::Public, primary_key: Some(StScheduledFields::ScheduleId.into()) },
            TableRow { id: ST_ROW_LEVEL_SECURITY_ID.into(), name: ST_ROW_LEVEL_SECURITY_NAME, ty: StTableType::System, access: StAccess::Public, primary_key: Some(StRowLevelSecurityFields::Sql.into()) },
            TableRow { id: ST_CONNECTION_CREDENTIALS_ID.into(), name: ST_CONNECTION_CREDENTIALS_NAME, ty: StTableType::System, access: StAccess::Private, primary_key: Some(StConnectionCredentialsFields::ConnectionId.into()) },
            TableRow { id: ST_VIEW_ID.into(), name: ST_VIEW_NAME, ty: StTableType::System, access: StAccess::Public, primary_key: Some(StViewFields::ViewId.into()) },
            TableRow { id: ST_VIEW_PARAM_ID.into(), name: ST_VIEW_PARAM_NAME, ty: StTableType::System, access: StAccess::Public, primary_key: None },
            TableRow { id: ST_VIEW_COLUMN_ID.into(), name: ST_VIEW_COLUMN_NAME, ty: StTableType::System, access: StAccess::Public, primary_key: None },
            TableRow { id: ST_VIEW_SUB_ID.into(), name: ST_VIEW_SUB_NAME, ty: StTableType::System, access: StAccess::Public, primary_key: None },
            TableRow { id: ST_VIEW_ARG_ID.into(), name: ST_VIEW_ARG_NAME, ty: StTableType::System, access: StAccess::Public, primary_key: Some(StViewArgFields::Id.into()) },
            TableRow { id: ST_EVENT_TABLE_ID.into(), name: ST_EVENT_TABLE_NAME, ty: StTableType::System, access: StAccess::Public, primary_key: Some(StEventTableFields::TableId.into()) },
            TableRow { id: ST_TABLE_ACCESSOR_ID.into(), name: ST_TABLE_ACCESSOR_NAME, ty: StTableType::System, access: StAccess::Public, primary_key: None },
            TableRow { id: ST_INDEX_ACCESSOR_ID.into(), name: ST_INDEX_ACCESSOR_NAME, ty: StTableType::System, access: StAccess::Public, primary_key: None },
            TableRow { id: ST_COLUMN_ACCESSOR_ID.into(), name: ST_COLUMN_ACCESSOR_NAME, ty: StTableType::System, access: StAccess::Public, primary_key: None },
            TableRow { id: ST_ENV_ID.into(), name: ST_ENV_NAME, ty: StTableType::System, access: StAccess::Private, primary_key: Some(ColId(0)) },
            TableRow { id: ST_OUTBOUND_STREAM_ID.into(), name: ST_OUTBOUND_STREAM_NAME, ty: StTableType::System, access: StAccess::Private, primary_key: Some(ColId(0)) },
            TableRow { id: ST_OUTBOUND_MSG_ID.into(), name: ST_OUTBOUND_MSG_NAME, ty: StTableType::System, access: StAccess::Private, primary_key: None },
            TableRow { id: ST_INBOUND_STREAM_ID.into(), name: ST_INBOUND_STREAM_NAME, ty: StTableType::System, access: StAccess::Private, primary_key: None },
            TableRow { id: ST_INBOUND_MSG_ID.into(), name: ST_INBOUND_MSG_NAME, ty: StTableType::System, access: StAccess::Private, primary_key: None },
            TableRow { id: ST_OUTBOX_ID.into(), name: ST_OUTBOX_NAME, ty: StTableType::System, access: StAccess::Private, primary_key: Some(ColId(0)) },
            TableRow { id: ST_TABLE_CACHE_POLICY_ID.into(), name: ST_TABLE_CACHE_POLICY_NAME, ty: StTableType::System, access: StAccess::Private, primary_key: Some(ColId(0)) },
            TableRow { id: ST_FILE_ID.into(), name: ST_FILE_NAME, ty: StTableType::System, access: StAccess::Private, primary_key: Some(ColId(0)) },
            TableRow { id: ST_FILE_STAGED_ID.into(), name: ST_FILE_STAGED_NAME, ty: StTableType::System, access: StAccess::Private, primary_key: Some(ColId(0)) },
            TableRow { id: ST_UPLOAD_ID.into(), name: ST_UPLOAD_NAME, ty: StTableType::System, access: StAccess::Private, primary_key: None },
            TableRow { id: ST_FILE_DELETED_ID.into(), name: ST_FILE_DELETED_NAME, ty: StTableType::System, access: StAccess::Private, primary_key: Some(ColId(0)) },
            TableRow { id: ST_FILE_STORAGE_ID.into(), name: ST_FILE_STORAGE_NAME, ty: StTableType::System, access: StAccess::Private, primary_key: None },
            TableRow { id: ST_VIEW_EVENT_ID.into(), name: ST_VIEW_EVENT_NAME, ty: StTableType::System, access: StAccess::Public, primary_key: Some(StViewEventFields::ViewId.into()) },
        ]));
        #[rustfmt::skip]
        assert_eq!(query.scan_st_columns()?, map_array([
            ColRow { table: ST_TABLE_ID.into(), pos: 0, name: "table_id", ty: TableId::get_type() },
            ColRow { table: ST_TABLE_ID.into(), pos: 1, name: "table_name", ty: AlgebraicType::String },
            ColRow { table: ST_TABLE_ID.into(), pos: 2, name: "table_type", ty: AlgebraicType::String },
            ColRow { table: ST_TABLE_ID.into(), pos: 3, name: "table_access", ty: AlgebraicType::String },
            ColRow { table: ST_TABLE_ID.into(), pos: 4, name: "table_primary_key", ty: AlgebraicType::option(resolved_type_via_v9::<ColList>()) },

            ColRow { table: ST_COLUMN_ID.into(), pos: 0, name: "table_id", ty: TableId::get_type() },
            ColRow { table: ST_COLUMN_ID.into(), pos: 1, name: "col_pos", ty: ColId::get_type() },
            ColRow { table: ST_COLUMN_ID.into(), pos: 2, name: "col_name", ty: AlgebraicType::String },
            ColRow { table: ST_COLUMN_ID.into(), pos: 3, name: "col_type", ty: AlgebraicType::bytes() },

            ColRow { table: ST_SEQUENCE_ID.into(), pos: 0, name: "sequence_id", ty: SequenceId::get_type() },
            ColRow { table: ST_SEQUENCE_ID.into(), pos: 1, name: "sequence_name", ty: AlgebraicType::String },
            ColRow { table: ST_SEQUENCE_ID.into(), pos: 2, name: "table_id", ty: TableId::get_type() },
            ColRow { table: ST_SEQUENCE_ID.into(), pos: 3, name: "col_pos", ty: ColId::get_type() },
            ColRow { table: ST_SEQUENCE_ID.into(), pos: 4, name: "increment", ty: AlgebraicType::I128 },
            ColRow { table: ST_SEQUENCE_ID.into(), pos: 5, name: "start", ty: AlgebraicType::I128 },
            ColRow { table: ST_SEQUENCE_ID.into(), pos: 6, name: "min_value", ty: AlgebraicType::I128 },
            ColRow { table: ST_SEQUENCE_ID.into(), pos: 7, name: "max_value", ty: AlgebraicType::I128 },
            ColRow { table: ST_SEQUENCE_ID.into(), pos: 8, name: "allocated", ty: AlgebraicType::I128 },

            ColRow { table: ST_INDEX_ID.into(), pos: 0, name: "index_id", ty: IndexId::get_type() },
            ColRow { table: ST_INDEX_ID.into(), pos: 1, name: "table_id", ty: TableId::get_type() },
            ColRow { table: ST_INDEX_ID.into(), pos: 2, name: "index_name", ty: AlgebraicType::String },
            ColRow { table: ST_INDEX_ID.into(), pos: 3, name: "index_algorithm", ty: resolved_type_via_v9::<StIndexAlgorithm>() },

            ColRow { table: ST_CONSTRAINT_ID.into(), pos: 0, name: "constraint_id", ty: ConstraintId::get_type() },
            ColRow { table: ST_CONSTRAINT_ID.into(), pos: 1, name: "constraint_name", ty: AlgebraicType::String },
            ColRow { table: ST_CONSTRAINT_ID.into(), pos: 2, name: "table_id", ty: TableId::get_type() },
            ColRow { table: ST_CONSTRAINT_ID.into(), pos: 3, name: "constraint_data", ty: resolved_type_via_v9::<StConstraintData>() },

            ColRow { table: ST_MODULE_ID.into(), pos: 0, name: "database_identity", ty: AlgebraicType::U256 },
            ColRow { table: ST_MODULE_ID.into(), pos: 1, name: "owner_identity", ty: AlgebraicType::U256 },
            ColRow { table: ST_MODULE_ID.into(), pos: 2, name: "program_kind", ty: AlgebraicType::U8 },
            ColRow { table: ST_MODULE_ID.into(), pos: 3, name: "program_hash", ty: AlgebraicType::U256 },
            ColRow { table: ST_MODULE_ID.into(), pos: 4, name: "program_bytes", ty: AlgebraicType::bytes() },
            ColRow { table: ST_MODULE_ID.into(), pos: 5, name: "module_version", ty: AlgebraicType::String },

            ColRow { table: ST_CLIENT_ID.into(), pos: 0, name: "identity", ty: AlgebraicType::U256},
            ColRow { table: ST_CLIENT_ID.into(), pos: 1, name: "connection_id", ty: AlgebraicType::U128},

            ColRow { table: ST_VAR_ID.into(), pos: 0, name: "name", ty: AlgebraicType::String },
            ColRow { table: ST_VAR_ID.into(), pos: 1, name: "value", ty: resolved_type_via_v9::<StVarValue>() },

            ColRow { table: ST_SCHEDULED_ID.into(), pos: 0, name: "schedule_id", ty: ScheduleId::get_type() },
            ColRow { table: ST_SCHEDULED_ID.into(), pos: 1, name: "table_id", ty: TableId::get_type() },
            ColRow { table: ST_SCHEDULED_ID.into(), pos: 2, name: "reducer_name", ty: AlgebraicType::String },
            ColRow { table: ST_SCHEDULED_ID.into(), pos: 3, name: "schedule_name", ty: AlgebraicType::String },
            ColRow { table: ST_SCHEDULED_ID.into(), pos: 4, name: "at_column", ty: AlgebraicType::U16 },

            ColRow { table: ST_ROW_LEVEL_SECURITY_ID.into(), pos: 0, name: "table_id", ty: TableId::get_type() },
            ColRow { table: ST_ROW_LEVEL_SECURITY_ID.into(), pos: 1, name: "sql", ty: AlgebraicType::String },

            ColRow { table: ST_CONNECTION_CREDENTIALS_ID.into(), pos: 0, name: "connection_id", ty: AlgebraicType::U128 },
            ColRow { table: ST_CONNECTION_CREDENTIALS_ID.into(), pos: 1, name: "jwt_payload", ty: AlgebraicType::String },

            ColRow { table: ST_VIEW_ID.into(), pos: 0, name: "view_id", ty: ViewId::get_type() },
            ColRow { table: ST_VIEW_ID.into(), pos: 1, name: "view_name", ty: AlgebraicType::String },
            ColRow { table: ST_VIEW_ID.into(), pos: 2, name: "table_id", ty: AlgebraicType::option(TableId::get_type()) },
            ColRow { table: ST_VIEW_ID.into(), pos: 3, name: "is_public", ty: AlgebraicType::Bool },
            ColRow { table: ST_VIEW_ID.into(), pos: 4, name: "is_anonymous", ty: AlgebraicType::Bool },

            ColRow { table: ST_VIEW_PARAM_ID.into(), pos: 0, name: "view_id", ty: ViewId::get_type() },
            ColRow { table: ST_VIEW_PARAM_ID.into(), pos: 1, name: "param_pos", ty: ColId::get_type() },
            ColRow { table: ST_VIEW_PARAM_ID.into(), pos: 2, name: "param_name", ty: AlgebraicType::String },
            ColRow { table: ST_VIEW_PARAM_ID.into(), pos: 3, name: "param_type", ty: AlgebraicType::bytes() },

            ColRow { table: ST_VIEW_COLUMN_ID.into(), pos: 0, name: "view_id", ty: ViewId::get_type() },
            ColRow { table: ST_VIEW_COLUMN_ID.into(), pos: 1, name: "col_pos", ty: ColId::get_type() },
            ColRow { table: ST_VIEW_COLUMN_ID.into(), pos: 2, name: "col_name", ty: AlgebraicType::String },
            ColRow { table: ST_VIEW_COLUMN_ID.into(), pos: 3, name: "col_type", ty: AlgebraicType::bytes() },

            ColRow { table: ST_VIEW_SUB_ID.into(), pos: 0, name: "view_id", ty: ViewId::get_type() },
            ColRow { table: ST_VIEW_SUB_ID.into(), pos: 1, name: "arg_id", ty: ArgId::get_type() },
            ColRow { table: ST_VIEW_SUB_ID.into(), pos: 2, name: "identity", ty: AlgebraicType::U256 },
            ColRow { table: ST_VIEW_SUB_ID.into(), pos: 3, name: "num_subscribers", ty: AlgebraicType::U64 },
            ColRow { table: ST_VIEW_SUB_ID.into(), pos: 4, name: "has_subscribers", ty: AlgebraicType::Bool },
            ColRow { table: ST_VIEW_SUB_ID.into(), pos: 5, name: "last_called", ty: AlgebraicType::I64 },

            ColRow { table: ST_VIEW_ARG_ID.into(), pos: 0, name: "id", ty: AlgebraicType::U64 },
            ColRow { table: ST_VIEW_ARG_ID.into(), pos: 1, name: "bytes", ty: AlgebraicType::bytes() },

            ColRow { table: ST_EVENT_TABLE_ID.into(), pos: 0, name: "table_id", ty: TableId::get_type() },

            ColRow { table: ST_TABLE_ACCESSOR_ID.into(), pos: 0, name: "table_name", ty: AlgebraicType::String },
            ColRow { table: ST_TABLE_ACCESSOR_ID.into(), pos: 1, name: "accessor_name", ty: AlgebraicType::String },

            ColRow { table: ST_INDEX_ACCESSOR_ID.into(), pos: 0, name: "index_name", ty: AlgebraicType::String },
            ColRow { table: ST_INDEX_ACCESSOR_ID.into(), pos: 1, name: "accessor_name", ty: AlgebraicType::String },

            ColRow { table: ST_COLUMN_ACCESSOR_ID.into(), pos: 0, name: "table_name", ty: AlgebraicType::String },
            ColRow { table: ST_COLUMN_ACCESSOR_ID.into(), pos: 1, name: "col_name", ty: AlgebraicType::String },
            ColRow { table: ST_COLUMN_ACCESSOR_ID.into(), pos: 2, name: "accessor_name", ty: AlgebraicType::String },
            ColRow { table: ST_ENV_ID.into(), pos: 0, name: "key", ty: AlgebraicType::String },
            ColRow { table: ST_ENV_ID.into(), pos: 1, name: "value", ty: AlgebraicType::String },

            ColRow { table: ST_OUTBOUND_STREAM_ID.into(), pos: 0, name: "stream_id", ty: AlgebraicType::U64 },
            ColRow { table: ST_OUTBOUND_STREAM_ID.into(), pos: 1, name: "outbox_table_id", ty: TableId::get_type() },
            ColRow { table: ST_OUTBOUND_STREAM_ID.into(), pos: 2, name: "target_identity", ty: AlgebraicType::U256 },
            ColRow { table: ST_OUTBOUND_STREAM_ID.into(), pos: 3, name: "next_seq", ty: AlgebraicType::U64 },
            ColRow { table: ST_OUTBOUND_STREAM_ID.into(), pos: 4, name: "ack_prefix", ty: AlgebraicType::U64 },

            ColRow { table: ST_OUTBOUND_MSG_ID.into(), pos: 0, name: "stream_id", ty: AlgebraicType::U64 },
            ColRow { table: ST_OUTBOUND_MSG_ID.into(), pos: 1, name: "msg_id", ty: AlgebraicType::U64 },
            ColRow { table: ST_OUTBOUND_MSG_ID.into(), pos: 2, name: "seq", ty: AlgebraicType::U64 },
            ColRow { table: ST_OUTBOUND_MSG_ID.into(), pos: 3, name: "retry_count", ty: AlgebraicType::U32 },
            ColRow { table: ST_OUTBOUND_MSG_ID.into(), pos: 4, name: "last_transport_error", ty: AlgebraicType::option(AlgebraicType::String) },
            ColRow { table: ST_OUTBOUND_MSG_ID.into(), pos: 5, name: "result_status", ty: AlgebraicType::option(AlgebraicType::U8) },
            ColRow { table: ST_OUTBOUND_MSG_ID.into(), pos: 6, name: "result_payload", ty: AlgebraicType::option(AlgebraicType::bytes()) },

            ColRow { table: ST_INBOUND_STREAM_ID.into(), pos: 0, name: "sender_identity", ty: AlgebraicType::U256 },
            ColRow { table: ST_INBOUND_STREAM_ID.into(), pos: 1, name: "stream_id", ty: AlgebraicType::U64 },
            ColRow { table: ST_INBOUND_STREAM_ID.into(), pos: 2, name: "applied_prefix", ty: AlgebraicType::U64 },

            ColRow { table: ST_INBOUND_MSG_ID.into(), pos: 0, name: "sender_identity", ty: AlgebraicType::U256 },
            ColRow { table: ST_INBOUND_MSG_ID.into(), pos: 1, name: "stream_id", ty: AlgebraicType::U64 },
            ColRow { table: ST_INBOUND_MSG_ID.into(), pos: 2, name: "seq", ty: AlgebraicType::U64 },
            ColRow { table: ST_INBOUND_MSG_ID.into(), pos: 3, name: "result_status", ty: AlgebraicType::U8 },
            ColRow { table: ST_INBOUND_MSG_ID.into(), pos: 4, name: "result_payload", ty: AlgebraicType::bytes() },

            ColRow { table: ST_OUTBOX_ID.into(), pos: 0, name: "table_id", ty: TableId::get_type() },
            ColRow { table: ST_OUTBOX_ID.into(), pos: 1, name: "remote_reducer", ty: resolved_type_via_v9::<NamespacedIdentifier>() },
            ColRow { table: ST_OUTBOX_ID.into(), pos: 2, name: "target_column", ty: ColId::get_type() },
            ColRow { table: ST_OUTBOX_ID.into(), pos: 3, name: "arg_columns", ty: resolved_type_via_v9::<Vec<ColId>>() },
            ColRow { table: ST_OUTBOX_ID.into(), pos: 4, name: "on_result_reducer", ty: AlgebraicType::option(resolved_type_via_v9::<NamespacedIdentifier>()) },
            ColRow { table: ST_OUTBOX_ID.into(), pos: 5, name: "signature_hash", ty: AlgebraicType::String },

            ColRow { table: ST_TABLE_CACHE_POLICY_ID.into(), pos: 0, name: "table_id", ty: TableId::get_type() },
            ColRow { table: ST_TABLE_CACHE_POLICY_ID.into(), pos: 1, name: "policy", ty: resolved_type_via_v9::<TableCachePolicy>() },
            ColRow { table: ST_FILE_ID.into(), pos: 0, name: "file_id", ty: AlgebraicType::U128 },
            ColRow { table: ST_FILE_ID.into(), pos: 1, name: "read_secret", ty: AlgebraicType::U128 },
            ColRow { table: ST_FILE_ID.into(), pos: 2, name: "content_hash", ty: AlgebraicType::U256 },
            ColRow { table: ST_FILE_ID.into(), pos: 3, name: "size", ty: AlgebraicType::U64 },
            ColRow { table: ST_FILE_ID.into(), pos: 4, name: "created_at", ty: AlgebraicType::I64 },
            ColRow { table: ST_FILE_ID.into(), pos: 5, name: "content_type", ty: AlgebraicType::option(AlgebraicType::String) },
            ColRow { table: ST_FILE_STAGED_ID.into(), pos: 0, name: "content_hash", ty: AlgebraicType::U256 },
            ColRow { table: ST_FILE_STAGED_ID.into(), pos: 1, name: "bytes", ty: AlgebraicType::bytes() },
            ColRow { table: ST_UPLOAD_ID.into(), pos: 0, name: "sender", ty: AlgebraicType::U256 },
            ColRow { table: ST_UPLOAD_ID.into(), pos: 1, name: "idempotency_key", ty: AlgebraicType::String },
            ColRow { table: ST_UPLOAD_ID.into(), pos: 2, name: "file_id", ty: AlgebraicType::U128 },
            ColRow { table: ST_UPLOAD_ID.into(), pos: 3, name: "completed_at", ty: AlgebraicType::I64 },
            ColRow { table: ST_FILE_DELETED_ID.into(), pos: 0, name: "file_id", ty: AlgebraicType::U128 },
            ColRow { table: ST_FILE_DELETED_ID.into(), pos: 1, name: "read_secret", ty: AlgebraicType::U128 },
            ColRow { table: ST_FILE_DELETED_ID.into(), pos: 2, name: "content_hash", ty: AlgebraicType::U256 },
            ColRow { table: ST_FILE_DELETED_ID.into(), pos: 3, name: "size", ty: AlgebraicType::U64 },
            ColRow { table: ST_FILE_DELETED_ID.into(), pos: 4, name: "created_at", ty: AlgebraicType::I64 },
            ColRow { table: ST_FILE_DELETED_ID.into(), pos: 5, name: "content_type", ty: AlgebraicType::option(AlgebraicType::String) },
            ColRow { table: ST_FILE_DELETED_ID.into(), pos: 6, name: "deleted_at_offset", ty: AlgebraicType::U64 },

            ColRow { table: ST_FILE_STORAGE_ID.into(), pos: 0, name: "num_files", ty: AlgebraicType::U64 },
            ColRow { table: ST_FILE_STORAGE_ID.into(), pos: 1, name: "bytes_used_by_files", ty: AlgebraicType::U64 },
            ColRow { table: ST_VIEW_EVENT_ID.into(), pos: 0, name: "view_id", ty: ViewId::get_type() },
        ]));
        #[rustfmt::skip]
        assert_eq!(query.scan_st_indexes()?, map_array([
            IndexRow { id: 1, table: ST_TABLE_ID.into(), col: col(0), name: "st_table_table_id_idx_btree", },
            IndexRow { id: 2, table: ST_TABLE_ID.into(), col: col(1), name: "st_table_table_name_idx_btree", },
            IndexRow { id: 3, table: ST_COLUMN_ID.into(), col: col_list![0, 1], name: "st_column_table_id_col_pos_idx_btree", },
            IndexRow { id: 4, table: ST_SEQUENCE_ID.into(), col: col(0), name: "st_sequence_sequence_id_idx_btree", },
            IndexRow { id: 5, table: ST_INDEX_ID.into(), col: col(0), name: "st_index_index_id_idx_btree", },
            IndexRow { id: 6, table: ST_CONSTRAINT_ID.into(), col: col(0), name: "st_constraint_constraint_id_idx_btree", },
            IndexRow { id: 7, table: ST_CLIENT_ID.into(), col: col_list![0, 1], name: "st_client_identity_connection_id_idx_btree", },
            IndexRow { id: 8, table: ST_VAR_ID.into(), col: col(0), name: "st_var_name_idx_btree", },
            IndexRow { id: 9, table: ST_SCHEDULED_ID.into(), col: col(0), name: "st_scheduled_schedule_id_idx_btree", },
            IndexRow { id: 10, table: ST_SCHEDULED_ID.into(), col: col(1), name: "st_scheduled_table_id_idx_btree", },
            IndexRow { id: 11, table: ST_ROW_LEVEL_SECURITY_ID.into(), col: col(0), name: "st_row_level_security_table_id_idx_btree", },
            IndexRow { id: 12, table: ST_ROW_LEVEL_SECURITY_ID.into(), col: col(1), name: "st_row_level_security_sql_idx_btree", },
            IndexRow { id: 13, table: ST_CONNECTION_CREDENTIALS_ID.into(), col: col(0), name: "st_connection_credentials_connection_id_idx_btree", },
            IndexRow { id: 14, table: ST_VIEW_ID.into(), col: col(0), name: "st_view_view_id_idx_btree", },
            IndexRow { id: 15, table: ST_VIEW_ID.into(), col: col(1), name: "st_view_view_name_idx_btree", },
            IndexRow { id: 16, table: ST_VIEW_PARAM_ID.into(), col: col_list![0, 1], name: "st_view_param_view_id_param_pos_idx_btree", },
            IndexRow { id: 17, table: ST_VIEW_COLUMN_ID.into(), col: col_list![0, 1], name: "st_view_column_view_id_col_pos_idx_btree", },
            IndexRow { id: 18, table: ST_VIEW_SUB_ID.into(), col: col(2), name: "st_view_sub_identity_idx_btree", },
            IndexRow { id: 19, table: ST_VIEW_SUB_ID.into(), col: col(4), name: "st_view_sub_has_subscribers_idx_btree", },
            IndexRow { id: 20, table: ST_VIEW_SUB_ID.into(), col: col_list![0, 1, 2], name: "st_view_sub_view_id_arg_id_identity_idx_btree", },
            IndexRow { id: 21, table: ST_VIEW_ARG_ID.into(), col: col(0), name: "st_view_arg_id_idx_btree", },
            IndexRow { id: 22, table: ST_VIEW_ARG_ID.into(), col: col(1), name: "st_view_arg_bytes_idx_btree", },
            IndexRow { id: 23, table: ST_EVENT_TABLE_ID.into(), col: col(0), name: "st_event_table_table_id_idx_btree", },
            IndexRow { id: 24, table: ST_TABLE_ACCESSOR_ID.into(), col: col(0), name: "st_table_accessor_table_name_idx_btree", },
            IndexRow { id: 25, table: ST_TABLE_ACCESSOR_ID.into(), col: col(1), name: "st_table_accessor_accessor_name_idx_btree", },
            IndexRow { id: 26, table: ST_INDEX_ACCESSOR_ID.into(), col: col(0), name: "st_index_accessor_index_name_idx_btree", },
            IndexRow { id: 27, table: ST_INDEX_ACCESSOR_ID.into(), col: col(1), name: "st_index_accessor_accessor_name_idx_btree", },
            IndexRow { id: 28, table: ST_COLUMN_ACCESSOR_ID.into(), col: col_list![0, 1], name: "st_column_accessor_table_name_col_name_idx_btree", },
            IndexRow { id: 29, table: ST_COLUMN_ACCESSOR_ID.into(), col: col_list![0, 2], name: "st_column_accessor_table_name_accessor_name_idx_btree", },
            IndexRow { id: 30, table: ST_ENV_ID.into(), col: col_list![0], name: "st_env_key_idx_btree", },
            IndexRow { id: 31, table: ST_OUTBOUND_STREAM_ID.into(), col: col(0), name: "st_outbound_stream_stream_id_idx_btree", },
            IndexRow { id: 32, table: ST_OUTBOUND_STREAM_ID.into(), col: col_list![1, 2], name: "st_outbound_stream_outbox_table_id_target_identity_idx_btree", },
            IndexRow { id: 33, table: ST_OUTBOUND_MSG_ID.into(), col: col_list![0, 2], name: "st_outbound_msg_stream_id_seq_idx_btree", },
            IndexRow { id: 34, table: ST_INBOUND_STREAM_ID.into(), col: col_list![0, 1], name: "st_inbound_stream_sender_identity_stream_id_idx_btree", },
            IndexRow { id: 35, table: ST_INBOUND_MSG_ID.into(), col: col_list![0, 1, 2], name: "st_inbound_msg_sender_identity_stream_id_seq_idx_btree", },
            IndexRow { id: 36, table: ST_OUTBOUND_MSG_ID.into(), col: col_list![0, 1], name: "st_outbound_msg_stream_id_msg_id_idx_btree", },
            IndexRow { id: 37, table: ST_OUTBOX_ID.into(), col: col(0), name: "st_outbox_table_id_idx_btree", },
            IndexRow { id: 38, table: ST_TABLE_CACHE_POLICY_ID.into(), col: col(0), name: "st_table_cache_policy_table_id_idx_btree", },
            IndexRow { id: 39, table: ST_FILE_ID.into(), col: col_list![0], name: "st_file_file_id_idx_btree", },
            IndexRow { id: 40, table: ST_FILE_ID.into(), col: col_list![2], name: "st_file_content_hash_idx_btree", },
            IndexRow { id: 41, table: ST_FILE_STAGED_ID.into(), col: col_list![0], name: "st_file_staged_content_hash_idx_btree", },
            IndexRow { id: 42, table: ST_UPLOAD_ID.into(), col: col_list![0, 1], name: "st_upload_sender_idempotency_key_idx_btree", },
            IndexRow { id: 43, table: ST_FILE_DELETED_ID.into(), col: col_list![0], name: "st_file_deleted_file_id_idx_btree", },
            IndexRow { id: 44, table: ST_FILE_DELETED_ID.into(), col: col_list![2], name: "st_file_deleted_content_hash_idx_btree", },
            IndexRow { id: 45, table: ST_VIEW_EVENT_ID.into(), col: col(0), name: "st_view_event_view_id_idx_btree", },
        ]));
        let start = ST_RESERVED_SEQUENCE_RANGE as i128 + 1;
        #[rustfmt::skip]
        assert_eq!(query.scan_st_sequences()?, map_array_fn(
            [
                SequenceRow { id: 1, table: ST_TABLE_ID.into(), col_pos: 0, name: "st_table_table_id_seq", start },
                SequenceRow { id: 5, table: ST_SEQUENCE_ID.into(), col_pos: 0, name: "st_sequence_sequence_id_seq", start },
                SequenceRow { id: 2, table: ST_INDEX_ID.into(), col_pos: 0, name: "st_index_index_id_seq", start },
                SequenceRow { id: 3, table: ST_CONSTRAINT_ID.into(), col_pos: 0, name: "st_constraint_constraint_id_seq", start },
                SequenceRow { id: 4, table: ST_SCHEDULED_ID.into(), col_pos: 0, name: "st_scheduled_schedule_id_seq", start },
                SequenceRow { id: 6, table: ST_VIEW_ID.into(), col_pos: 0, name: "st_view_view_id_seq", start },
                SequenceRow { id: 7, table: ST_VIEW_ARG_ID.into(), col_pos: 0, name: "st_view_arg_id_seq", start },
                SequenceRow { id: 8, table: ST_OUTBOUND_STREAM_ID.into(), col_pos: 0, name: "st_outbound_stream_stream_id_seq", start },
            ],
            |row| StSequenceRow {
                allocated: start - 1,
                ..StSequenceRow::from(row)
            }
        ));
        #[rustfmt::skip]
        assert_eq!(query.scan_st_constraints()?, map_array([
            ConstraintRow { constraint_id: 1, table_id: ST_TABLE_ID.into(), unique_columns: col(0), constraint_name: "st_table_table_id_key", },
            ConstraintRow { constraint_id: 2, table_id: ST_TABLE_ID.into(), unique_columns: col(1), constraint_name: "st_table_table_name_key", },
            ConstraintRow { constraint_id: 3, table_id: ST_COLUMN_ID.into(), unique_columns: col_list![0, 1], constraint_name: "st_column_table_id_col_pos_key", },
            ConstraintRow { constraint_id: 4, table_id: ST_SEQUENCE_ID.into(), unique_columns: col(0), constraint_name: "st_sequence_sequence_id_key", },
            ConstraintRow { constraint_id: 5, table_id: ST_INDEX_ID.into(), unique_columns: col(0), constraint_name: "st_index_index_id_key", },
            ConstraintRow { constraint_id: 6, table_id: ST_CONSTRAINT_ID.into(), unique_columns: col(0), constraint_name: "st_constraint_constraint_id_key", },
            ConstraintRow { constraint_id: 7, table_id: ST_CLIENT_ID.into(), unique_columns: col_list![0, 1], constraint_name: "st_client_identity_connection_id_key", },
            ConstraintRow { constraint_id: 8, table_id: ST_VAR_ID.into(), unique_columns: col(0), constraint_name: "st_var_name_key", },
            ConstraintRow { constraint_id: 9, table_id: ST_SCHEDULED_ID.into(), unique_columns: col(0), constraint_name: "st_scheduled_schedule_id_key", },
            ConstraintRow { constraint_id: 10, table_id: ST_SCHEDULED_ID.into(), unique_columns: col(1), constraint_name: "st_scheduled_table_id_key", },
            ConstraintRow { constraint_id: 11, table_id: ST_ROW_LEVEL_SECURITY_ID.into(), unique_columns: col(1), constraint_name: "st_row_level_security_sql_key", },
            ConstraintRow { constraint_id: 12, table_id: ST_CONNECTION_CREDENTIALS_ID.into(), unique_columns: col(0), constraint_name: "st_connection_credentials_connection_id_key", },
            ConstraintRow { constraint_id: 13, table_id: ST_VIEW_ID.into(), unique_columns: col(0), constraint_name: "st_view_view_id_key", },
            ConstraintRow { constraint_id: 14, table_id: ST_VIEW_ID.into(), unique_columns: col(1), constraint_name: "st_view_view_name_key", },
            ConstraintRow { constraint_id: 15, table_id: ST_VIEW_PARAM_ID.into(), unique_columns: col_list![0, 1], constraint_name: "st_view_param_view_id_param_pos_key", },
            ConstraintRow { constraint_id: 16, table_id: ST_VIEW_COLUMN_ID.into(), unique_columns: col_list![0, 1], constraint_name: "st_view_column_view_id_col_pos_key", },
            ConstraintRow { constraint_id: 17, table_id: ST_VIEW_ARG_ID.into(), unique_columns: col(0), constraint_name: "st_view_arg_id_key", },
            ConstraintRow { constraint_id: 18, table_id: ST_VIEW_ARG_ID.into(), unique_columns: col(1), constraint_name: "st_view_arg_bytes_key", },
            ConstraintRow { constraint_id: 19, table_id: ST_EVENT_TABLE_ID.into(), unique_columns: col(0), constraint_name: "st_event_table_table_id_key", },
            ConstraintRow { constraint_id: 20, table_id: ST_TABLE_ACCESSOR_ID.into(), unique_columns: col(0), constraint_name: "st_table_accessor_table_name_key", },
            ConstraintRow { constraint_id: 21, table_id: ST_TABLE_ACCESSOR_ID.into(), unique_columns: col(1), constraint_name: "st_table_accessor_accessor_name_key", },
            ConstraintRow { constraint_id: 22, table_id: ST_INDEX_ACCESSOR_ID.into(), unique_columns: col(0), constraint_name: "st_index_accessor_index_name_key", },
            ConstraintRow { constraint_id: 23, table_id: ST_INDEX_ACCESSOR_ID.into(), unique_columns: col(1), constraint_name: "st_index_accessor_accessor_name_key", },
            ConstraintRow { constraint_id: 24, table_id: ST_COLUMN_ACCESSOR_ID.into(), unique_columns: col_list![0, 1], constraint_name: "st_column_accessor_table_name_col_name_key", },
            ConstraintRow { constraint_id: 25, table_id: ST_COLUMN_ACCESSOR_ID.into(), unique_columns: col_list![0, 2], constraint_name: "st_column_accessor_table_name_accessor_name_key", },
            ConstraintRow { constraint_id: 26, table_id: ST_ENV_ID.into(), unique_columns: col_list![0], constraint_name: "st_env_key_key", },
            ConstraintRow { constraint_id: 27, table_id: ST_OUTBOUND_STREAM_ID.into(), unique_columns: col(0), constraint_name: "st_outbound_stream_stream_id_key", },
            ConstraintRow { constraint_id: 28, table_id: ST_OUTBOUND_STREAM_ID.into(), unique_columns: col_list![1, 2], constraint_name: "st_outbound_stream_outbox_table_id_target_identity_key", },
            ConstraintRow { constraint_id: 29, table_id: ST_OUTBOUND_MSG_ID.into(), unique_columns: col_list![0, 2], constraint_name: "st_outbound_msg_stream_id_seq_key", },
            ConstraintRow { constraint_id: 30, table_id: ST_INBOUND_STREAM_ID.into(), unique_columns: col_list![0, 1], constraint_name: "st_inbound_stream_sender_identity_stream_id_key", },
            ConstraintRow { constraint_id: 31, table_id: ST_INBOUND_MSG_ID.into(), unique_columns: col_list![0, 1, 2], constraint_name: "st_inbound_msg_sender_identity_stream_id_seq_key", },
            ConstraintRow { constraint_id: 32, table_id: ST_OUTBOUND_MSG_ID.into(), unique_columns: col_list![0, 1], constraint_name: "st_outbound_msg_stream_id_msg_id_key", },
            ConstraintRow { constraint_id: 33, table_id: ST_OUTBOX_ID.into(), unique_columns: col(0), constraint_name: "st_outbox_table_id_key", },
            ConstraintRow { constraint_id: 34, table_id: ST_TABLE_CACHE_POLICY_ID.into(), unique_columns: col(0), constraint_name: "st_table_cache_policy_table_id_key", },
            ConstraintRow { constraint_id: 35, table_id: ST_FILE_ID.into(), unique_columns: col_list![0], constraint_name: "st_file_file_id_key", },
            ConstraintRow { constraint_id: 36, table_id: ST_FILE_STAGED_ID.into(), unique_columns: col_list![0], constraint_name: "st_file_staged_content_hash_key", },
            ConstraintRow { constraint_id: 37, table_id: ST_UPLOAD_ID.into(), unique_columns: col_list![0, 1], constraint_name: "st_upload_sender_idempotency_key_key", },
            ConstraintRow { constraint_id: 38, table_id: ST_FILE_DELETED_ID.into(), unique_columns: col_list![0], constraint_name: "st_file_deleted_file_id_key", },
            ConstraintRow { constraint_id: 39, table_id: ST_VIEW_EVENT_ID.into(), unique_columns: col(0), constraint_name: "st_view_event_view_id_key", },
            ]));

        // Verify we get back the tables correctly with the proper ids...
        let cols = query.scan_st_columns()?;
        let idx = query.scan_st_indexes()?;
        let seq = query.scan_st_sequences()?;
        let ct = query.scan_st_constraints()?;

        for st in system_tables() {
            let schema = datastore.schema_for_table_mut_tx(&tx, st.table_id).unwrap();
            assert_eq!(
                schema.columns().to_vec(),
                cols.iter()
                    .filter(|x| x.table_id == st.table_id)
                    .cloned()
                    .map(Into::into)
                    .collect::<Vec<_>>(),
                "Columns for {}",
                schema.table_name
            );

            assert_eq!(
                schema
                    .indexes
                    .clone()
                    .into_iter()
                    .sorted_by_key(|x| x.index_id)
                    .collect::<Vec<_>>(),
                idx.iter()
                    .sorted_by_key(|x| x.index_id)
                    .filter(|x| x.table_id == st.table_id)
                    .cloned()
                    .map(Into::into)
                    .collect::<Vec<_>>(),
                "Indexes for {}",
                schema.table_name
            );

            assert_eq!(
                schema
                    .sequences
                    .clone()
                    .into_iter()
                    .sorted_by_key(|x| x.sequence_id)
                    .collect::<Vec<_>>(),
                seq.iter()
                    .sorted_by_key(|x| x.sequence_id)
                    .filter(|x| x.table_id == st.table_id)
                    .cloned()
                    .map(Into::into)
                    .collect::<Vec<_>>(),
                "Sequences for {}",
                schema.table_name
            );

            assert_eq!(
                schema
                    .constraints
                    .clone()
                    .into_iter()
                    .sorted_by_key(|x| x.constraint_id)
                    .collect::<Vec<_>>(),
                ct.iter()
                    .sorted_by_key(|x| x.constraint_id)
                    .filter(|x| x.table_id == st.table_id)
                    .cloned()
                    .map(Into::into)
                    .collect::<Vec<_>>(),
                "Constraints for {}",
                schema.table_name
            );
        }

        let _ = datastore.rollback_mut_tx(tx);
        Ok(())
    }

    #[test]
    fn test_create_table_pre_commit() -> ResultTest<()> {
        let (_, tx, table_id) = setup_table()?;
        let query = query_st_tables(&tx);

        let table_rows = query.scan_st_tables_by_col(ColId(0), &table_id.into())?;
        #[rustfmt::skip]
        assert_eq!(table_rows, map_array([
            TableRow { id: FIRST_NON_SYSTEM_ID, name: "Foo", ty: StTableType::User, access: StAccess::Public, primary_key: None }
        ]));
        let column_rows = query.scan_st_columns_by_col(ColId(0), &table_id.into())?;
        #[rustfmt::skip]
        assert_eq!(column_rows, map_array(basic_table_schema_cols()));
        Ok(())
    }

    #[test]
    fn test_create_table_post_commit() -> ResultTest<()> {
        let (datastore, tx, table_id) = setup_table()?;
        datastore.commit_mut_tx(tx)?;
        let tx = begin_mut_tx(&datastore);
        let query = query_st_tables(&tx);

        let table_rows = query.scan_st_tables_by_col(ColId(0), &table_id.into())?;
        #[rustfmt::skip]
        assert_eq!(table_rows, map_array([
            TableRow { id: FIRST_NON_SYSTEM_ID, name: "Foo", ty: StTableType::User, access: StAccess::Public, primary_key: None }
        ]));
        let column_rows = query.scan_st_columns_by_col(ColId(0), &table_id.into())?;
        #[rustfmt::skip]
        assert_eq!(column_rows, map_array(basic_table_schema_cols()));

        Ok(())
    }

    #[test]
    fn test_create_table_post_rollback() -> ResultTest<()> {
        let (datastore, tx, table_id) = setup_table()?;
        let _ = datastore.rollback_mut_tx(tx);
        let tx = begin_mut_tx(&datastore);
        assert!(
            !datastore.table_id_exists_mut_tx(&tx, &table_id),
            "Table should not exist"
        );
        let query = query_st_tables(&tx);

        let table_rows = query.scan_st_tables_by_col(ColId(0), &table_id.into())?;
        assert_eq!(table_rows, []);
        let column_rows = query.scan_st_columns_by_col(ColId(0), &table_id.into())?;
        assert_eq!(column_rows, []);
        Ok(())
    }

    fn verify_schemas_consistent(tx: &mut MutTxId, table_id: TableId) {
        let s1 = tx.get_schema(table_id).expect("should exist");
        let s2 = tx.schema_for_table_raw(table_id).expect("should exist");
        assert_eq!(**s1, s2);
    }

    /// A view's params must be the same whether its schema was built from the module def
    /// or reloaded from `st_view_param`.
    #[test]
    fn test_view_params_consistent_with_st_view_param() -> ResultTest<()> {
        use spacetimedb_lib::db::raw_def::v10::RawModuleDefV10Builder;
        use spacetimedb_sats::ProductType;
        use spacetimedb_schema::def::ModuleDef;

        let mut builder = RawModuleDefV10Builder::new();
        let row = builder.add_algebraic_type(
            [],
            "row",
            AlgebraicType::Product(ProductType::from_iter([("x", AlgebraicType::U8)])),
            true,
        );
        let params = ProductType::from_iter([("id", AlgebraicType::U32)]);
        builder.add_view(
            "v",
            0,
            true,
            true,
            params.clone(),
            AlgebraicType::array(AlgebraicType::Ref(row)),
        );
        let module_def: ModuleDef = builder.finish().try_into()?;
        let view_def = module_def.view("v").expect("view should exist");

        let datastore = get_datastore()?;
        let mut tx = begin_mut_tx(&datastore);
        let (_, table_id) = tx.create_view(&module_def, view_def)?;

        verify_schemas_consistent(&mut tx, table_id);
        let schema = tx.get_schema(table_id).expect("should exist");
        assert_eq!(schema.view_info.as_ref().expect("should be a view").params, params);
        Ok(())
    }

    /// Event views are marked in `st_view_event` and behave as event tables.
    #[test]
    fn test_event_view_marker() -> ResultTest<()> {
        use spacetimedb_lib::db::raw_def::v10::RawModuleDefV10Builder;
        use spacetimedb_lib::db::view::QUERY_VIEW_RETURN_TAG;
        use spacetimedb_sats::{u256, ProductType};
        use spacetimedb_schema::def::ModuleDef;
        use spacetimedb_schema::identifier::{Identifier, NamespacePath};

        let mut builder = RawModuleDefV10Builder::new();
        let row = ProductType::from([("id", AlgebraicType::U64)]);
        let hit_ref = builder
            .build_table_with_new_type("hit", row.clone(), true)
            .with_event(true)
            .finish();
        let counter_ref = builder.build_table_with_new_type("counter", row, true).finish();
        let query_of = |row_ref| AlgebraicType::product([(QUERY_VIEW_RETURN_TAG, AlgebraicType::Ref(row_ref))]);
        builder.add_view("hits", 0, true, true, ProductType::unit(), query_of(hit_ref));
        builder.add_view("counters", 1, true, true, ProductType::unit(), query_of(counter_ref));
        let module_def: ModuleDef = builder.finish().try_into()?;
        let hits = module_def.view("hits").expect("view should exist");
        let counters = module_def.view("counters").expect("view should exist");

        let datastore = get_datastore()?;
        let mut tx = begin_mut_tx(&datastore);
        let (hits_view, hits_table) = tx.create_view(&module_def, hits)?;
        let lib = NamespacePath::root().child(Identifier::for_test("lib"));
        let (lib_hits_view, lib_hits_table) = tx.create_view_with_prefix(&module_def, hits, &lib)?;
        let (counters_view, counters_table) = tx.create_view(&module_def, counters)?;
        commit(&datastore, tx)?;

        let is_marked = |tx: &MutTxId, view_id: ViewId| {
            tx.iter_by_col_eq(ST_VIEW_EVENT_ID, StViewEventFields::ViewId, &view_id.into())
                .unwrap()
                .next()
                .is_some()
        };
        let in_st_event_table = |tx: &MutTxId, table_id: TableId| {
            tx.iter_by_col_eq(ST_EVENT_TABLE_ID, StEventTableFields::TableId, &table_id.into())
                .unwrap()
                .next()
                .is_some()
        };

        let mut tx = begin_mut_tx(&datastore);
        for (view_id, table_id, is_event) in [
            (hits_view, hits_table, true),
            (lib_hits_view, lib_hits_table, true),
            (counters_view, counters_table, false),
        ] {
            verify_schemas_consistent(&mut tx, table_id);
            assert_eq!(tx.get_schema(table_id).unwrap().is_event, is_event);
            assert_eq!(is_marked(&tx, view_id), is_event);
            assert!(!in_st_event_table(&tx, table_id));
        }

        let row = product![AlgebraicValue::U256(Box::new(u256::new(0))), 1u64];
        insert(&datastore, &mut tx, hits_table, &row)?;
        let tx_data = commit(&datastore, tx)?;
        assert_eq!(
            tx_data.inserts_for_table(hits_table).expect("should have inserts"),
            &[row]
        );

        let mut tx = begin_mut_tx(&datastore);
        assert_eq!(all_rows(&datastore, &tx, hits_table), []);
        tx.drop_view(hits_view)?;
        tx.drop_view(counters_view)?;
        assert!(!is_marked(&tx, hits_view));
        assert!(is_marked(&tx, lib_hits_view));
        assert!(!is_marked(&tx, counters_view));
        assert!(!in_st_event_table(&tx, counters_table));

        // Dropping the backing table without `drop_view` also unmarks the view.
        tx.drop_table(lib_hits_table)?;
        assert!(!is_marked(&tx, lib_hits_view));
        assert!(!in_st_event_table(&tx, lib_hits_table));
        commit(&datastore, tx)?;
        Ok(())
    }

    #[test]
    fn test_schema_for_table_pre_commit() -> ResultTest<()> {
        let (datastore, mut tx, table_id) = setup_table()?;
        let schema = &*datastore.schema_for_table_mut_tx(&tx, table_id)?;

        verify_schemas_consistent(&mut tx, table_id);

        let mut expected_schema = basic_table_schema_created();
        expected_schema.update_table_id(table_id);
        assert_eq!(schema, &expected_schema);
        Ok(())
    }

    #[test]
    fn test_schema_for_table_post_commit() -> ResultTest<()> {
        let (datastore, tx, table_id) = setup_table()?;
        datastore.commit_mut_tx(tx)?;
        let mut tx = begin_mut_tx(&datastore);
        verify_schemas_consistent(&mut tx, table_id);
        let schema = &*datastore.schema_for_table_mut_tx(&tx, table_id)?;
        let mut expected_schema = basic_table_schema_created();
        expected_schema.update_table_id(table_id);
        assert_eq!(schema, &expected_schema);
        Ok(())
    }

    #[test]
    fn test_schema_for_table_alter_indexes() -> ResultTest<()> {
        let (datastore, tx, table_id) = setup_table()?;
        datastore.commit_mut_tx(tx)?;

        let mut tx = begin_mut_tx(&datastore);
        let schema = datastore.schema_for_table_mut_tx(&tx, table_id)?;

        assert!(tx.pending_schema_changes().is_empty());
        let mut dropped_indexes = 0;
        for (pos, index) in schema.indexes.iter().enumerate() {
            datastore.drop_index_mut_tx(&mut tx, index.index_id)?;
            dropped_indexes += 1;

            let psc = &tx.pending_schema_changes()[pos];
            let PendingSchemaChange::IndexRemoved(tid, iid, _, schema) = psc else {
                panic!("wrong pending schema change: {psc:?}");
            };
            assert_eq!(table_id, *tid);
            assert_eq!(index.index_id, *iid);
            assert_eq!(index, schema);
        }
        assert!(
            datastore.schema_for_table_mut_tx(&tx, table_id)?.indexes.is_empty(),
            "no indexes should be left in the schema pre-commit"
        );
        datastore.commit_mut_tx(tx)?;

        let mut tx = begin_mut_tx(&datastore);
        assert!(tx.pending_schema_changes().is_empty());
        assert!(
            datastore.schema_for_table_mut_tx(&tx, table_id)?.indexes.is_empty(),
            "no indexes should be left in the schema post-commit"
        );

        verify_schemas_consistent(&mut tx, table_id);

        datastore.create_index_mut_tx(
            &mut tx,
            IndexSchema {
                index_id: IndexId::SENTINEL,
                table_id,
                index_name: "Foo_id_idx_btree".into(),
                index_algorithm: BTreeAlgorithm::from(0).into(),
                alias: None,
            },
            true,
        )?;
        assert_matches!(
            tx.pending_schema_changes(),
            [PendingSchemaChange::IndexAdded(tid, _, Some(_))]
            if *tid == table_id
        );

        verify_schemas_consistent(&mut tx, table_id);

        let expected_indexes = [IndexRow {
            id: FIRST_NON_SYSTEM_ID + dropped_indexes,
            table: FIRST_NON_SYSTEM_ID,
            col: col_list![0],
            name: "Foo_id_idx_btree",
        }]
        .map(Into::into);
        assert_eq!(
            datastore.schema_for_table_mut_tx(&tx, table_id)?.indexes,
            expected_indexes,
            "created index should be present in schema pre-commit"
        );

        datastore.commit_mut_tx(tx)?;

        let tx = begin_mut_tx(&datastore);
        assert!(tx.pending_schema_changes().is_empty());
        assert_eq!(
            datastore.schema_for_table_mut_tx(&tx, table_id)?.indexes,
            expected_indexes,
            "created index should be present in schema post-commit"
        );

        datastore.commit_mut_tx(tx)?;

        Ok(())
    }

    #[test]
    fn test_schema_for_table_rollback() -> ResultTest<()> {
        let (datastore, tx, table_id) = setup_table()?;
        assert_eq!(tx.pending_schema_changes().len(), 6);
        let _ = datastore.rollback_mut_tx(tx);
        let tx = begin_mut_tx(&datastore);
        assert!(tx.pending_schema_changes().is_empty());
        let schema = datastore.schema_for_table_mut_tx(&tx, table_id);
        assert!(schema.is_err());
        Ok(())
    }

    #[test]
    fn test_insert_pre_commit() -> ResultTest<()> {
        let (datastore, mut tx, table_id) = setup_table()?;
        let row = u32_str_u32(0, "Foo", 18); // 0 will be ignored.
        insert(&datastore, &mut tx, table_id, &row)?;
        #[rustfmt::skip]
        assert_eq!(all_rows(&datastore, &tx, table_id), vec![u32_str_u32(1, "Foo", 18)]);
        Ok(())
    }

    #[test]
    fn test_insert_wrong_schema_pre_commit() -> ResultTest<()> {
        let (datastore, mut tx, table_id) = setup_table()?;
        let row = product!(0, "Foo");
        assert!(insert(&datastore, &mut tx, table_id, &row).is_err());
        #[rustfmt::skip]
        assert_eq!(all_rows(&datastore, &tx, table_id), vec![]);
        Ok(())
    }

    #[test]
    fn test_insert_post_commit() -> ResultTest<()> {
        let (datastore, mut tx, table_id) = setup_table()?;
        // 0 will be ignored.
        insert(&datastore, &mut tx, table_id, &u32_str_u32(0, "Foo", 18))?;
        datastore.commit_mut_tx(tx)?;
        let tx = begin_mut_tx(&datastore);
        #[rustfmt::skip]
        assert_eq!(all_rows(&datastore, &tx, table_id), vec![u32_str_u32(1, "Foo", 18)]);
        Ok(())
    }

    #[test]
    fn test_large_blob_insert_post_commit() -> ResultTest<()> {
        let (datastore, mut tx, table_id) = setup_table()?;
        let large = "x".repeat(2048);
        insert(&datastore, &mut tx, table_id, &u32_str_u32(0, &large, 18))?;
        datastore.commit_mut_tx(tx)?;

        let tx = begin_mut_tx(&datastore);
        assert_eq!(all_rows(&datastore, &tx, table_id), vec![u32_str_u32(1, &large, 18)]);
        Ok(())
    }

    #[test]
    fn test_large_blob_changes_post_rollback() -> ResultTest<()> {
        let (datastore, tx, table_id) = setup_table()?;
        datastore.commit_mut_tx(tx)?;

        let original_blob = "x".repeat(2048);
        let replacement_blob = "y".repeat(2048);

        // A rolled-back insertion must release its transaction-local page and
        // blob references, including the sequence value it generated.
        let mut tx = begin_mut_tx(&datastore);
        insert(&datastore, &mut tx, table_id, &u32_str_u32(0, &original_blob, 18))?;
        let _ = datastore.rollback_mut_tx(tx);

        let mut tx = begin_mut_tx(&datastore);
        assert!(all_rows(&datastore, &tx, table_id).is_empty());
        insert(&datastore, &mut tx, table_id, &u32_str_u32(0, &original_blob, 18))?;
        datastore.commit_mut_tx(tx)?;

        // Roll back a transaction which removes a committed blob reference and
        // creates a different transaction-local one.
        let original_row = u32_str_u32(1, &original_blob, 18);
        let mut tx = begin_mut_tx(&datastore);
        assert_eq!(
            datastore.delete_by_rel_mut_tx(&mut tx, table_id, [original_row.clone()]),
            1
        );
        insert(&datastore, &mut tx, table_id, &u32_str_u32(0, &replacement_blob, 19))?;
        let _ = datastore.rollback_mut_tx(tx);

        let tx = begin_mut_tx(&datastore);
        assert_eq!(all_rows(&datastore, &tx, table_id), vec![original_row]);
        Ok(())
    }

    #[test]
    fn test_insert_post_rollback() -> ResultTest<()> {
        let (datastore, tx, table_id) = setup_table()?;
        let row = u32_str_u32(15, "Foo", 18); // 15 is ignored.
        datastore.commit_mut_tx(tx)?;
        let mut tx = begin_mut_tx(&datastore);
        insert(&datastore, &mut tx, table_id, &row)?;
        let _ = datastore.rollback_mut_tx(tx);
        let tx = begin_mut_tx(&datastore);
        #[rustfmt::skip]
        assert_eq!(all_rows(&datastore, &tx, table_id), vec![]);
        Ok(())
    }

    #[test]
    fn test_insert_commit_delete_insert() -> ResultTest<()> {
        let (datastore, mut tx, table_id) = setup_table()?;
        let row = u32_str_u32(0, "Foo", 18); // 0 will be ignored.
        insert(&datastore, &mut tx, table_id, &row)?;
        datastore.commit_mut_tx(tx)?;
        let mut tx = begin_mut_tx(&datastore);
        let created_row = u32_str_u32(1, "Foo", 18);
        let num_deleted = datastore.delete_by_rel_mut_tx(&mut tx, table_id, [created_row]);
        assert_eq!(num_deleted, 1);
        assert_eq!(all_rows(&datastore, &tx, table_id).len(), 0);
        let created_row = u32_str_u32(1, "Foo", 19);
        insert(&datastore, &mut tx, table_id, &created_row)?;
        #[rustfmt::skip]
        assert_eq!(all_rows(&datastore, &tx, table_id), vec![u32_str_u32(1, "Foo", 19)]);
        Ok(())
    }

    #[test]
    fn test_clear_counts_only_visible_rows() -> ResultTest<()> {
        let (datastore, mut tx, table_id) = setup_table()?;
        let first = u32_str_u32(1, "First", 18);
        insert(&datastore, &mut tx, table_id, &first)?;
        insert(&datastore, &mut tx, table_id, &u32_str_u32(2, "Second", 19))?;
        datastore.commit_mut_tx(tx)?;
        let mut tx = begin_mut_tx(&datastore);
        assert_eq!(datastore.delete_by_rel_mut_tx(&mut tx, table_id, [first]), 1);
        insert(&datastore, &mut tx, table_id, &u32_str_u32(3, "Third", 20))?;
        assert_eq!(tx.clear_table(table_id)?, 2);
        assert_eq!(tx.clear_table(table_id)?, 0);
        assert!(all_rows(&datastore, &tx, table_id).is_empty());
        Ok(())
    }

    #[test]
    fn test_insert_delete_insert_delete_insert() -> ResultTest<()> {
        let (datastore, mut tx, table_id) = setup_table()?;
        let row = u32_str_u32(1, "Foo", 18); // 0 will be ignored.
        insert(&datastore, &mut tx, table_id, &row)?;
        for i in 0..2 {
            assert_eq!(
                all_rows(&datastore, &tx, table_id),
                vec![row.clone()],
                "Found unexpected set of rows before deleting",
            );
            let num_deleted = datastore.delete_by_rel_mut_tx(&mut tx, table_id, [row.clone()]);
            assert_eq!(
                num_deleted, 1,
                "delete_by_rel deleted an unexpected number of rows on iter {i}",
            );
            assert_eq!(
                &all_rows(&datastore, &tx, table_id),
                &[],
                "Found rows present after deleting",
            );
            insert(&datastore, &mut tx, table_id, &row)?;
            assert_eq!(
                all_rows(&datastore, &tx, table_id),
                vec![row.clone()],
                "Found unexpected set of rows after inserting",
            );
        }
        Ok(())
    }

    #[test]
    fn test_unique_constraint_pre_commit() -> ResultTest<()> {
        let (datastore, mut tx, table_id) = setup_table()?;
        let row = u32_str_u32(0, "Foo", 18); // 0 will be ignored.
        insert(&datastore, &mut tx, table_id, &row)?;
        let result = insert(&datastore, &mut tx, table_id, &row);
        match result {
            Err(DatastoreError::Index(IndexError::UniqueConstraintViolation(_))) => (),
            _ => panic!("Expected an unique constraint violation error."),
        }
        #[rustfmt::skip]
        assert_eq!(all_rows(&datastore, &tx, table_id), vec![u32_str_u32(1, "Foo", 18)]);
        Ok(())
    }

    #[test]
    fn test_unique_constraint_post_commit() -> ResultTest<()> {
        let (datastore, mut tx, table_id) = setup_table()?;
        let row = u32_str_u32(0, "Foo", 18); // 0 will be ignored.
        insert(&datastore, &mut tx, table_id, &row)?;
        datastore.commit_mut_tx(tx)?;
        let mut tx = begin_mut_tx(&datastore);
        let result = insert(&datastore, &mut tx, table_id, &row);
        match result {
            Err(DatastoreError::Index(IndexError::UniqueConstraintViolation(_))) => (),
            _ => panic!("Expected an unique constraint violation error."),
        }
        #[rustfmt::skip]
        assert_eq!(all_rows(&datastore, &tx, table_id), vec![u32_str_u32(1, "Foo", 18)]);
        Ok(())
    }

    #[test]
    fn test_unique_constraint_post_rollback() -> ResultTest<()> {
        let (datastore, tx, table_id) = setup_table()?;
        commit(&datastore, tx)?;
        let mut tx = begin_mut_tx(&datastore);
        let row = u32_str_u32(0, "Foo", 18); // 0 will be ignored.
        insert(&datastore, &mut tx, table_id, &row)?;
        let _ = datastore.rollback_mut_tx(tx);
        let mut tx = begin_mut_tx(&datastore);
        insert(&datastore, &mut tx, table_id, &row)?;
        // The rolled-back insert did not consume the first auto-inc value.
        #[rustfmt::skip]
        assert_eq!(all_rows(&datastore, &tx, table_id), vec![u32_str_u32(1, "Foo", 18)]);
        Ok(())
    }

    #[test]
    fn sequence_occasionally_skips_values_to_simulate_reallocation() -> ResultTest<()> {
        let datastore = get_datastore()?;
        let mut tx = begin_mut_tx(&datastore);
        let mut schema = basic_table_schema_with_indices(basic_indices(), basic_constraints());
        schema.primary_key = Some(0.into());
        let table_id = datastore.create_table_mut_tx(&mut tx, schema)?;
        commit(&datastore, tx)?;

        let mut tx = begin_mut_tx(&datastore);
        let mut previous_value = 0;

        // Determined experimentally;
        // the fixed seed we use for tests first hits a simulated reallocation point
        // somewhere between rows 8192 and 16384.
        const MAX_ROWS: u32 = 16384;

        for row_number in 0..MAX_ROWS {
            let row = product![0_u32, format!("row_{row_number}"), 0_u32];
            let (_, row_ref) = insert(&datastore, &mut tx, table_id, &row)?;
            let value = row_ref.read_col::<u32>(0).unwrap();
            if value != previous_value + 1 {
                return Ok(());
            }
            previous_value = value;
        }

        panic!("did not simulate a sequence reallocation after inserting {MAX_ROWS} rows");
    }

    fn assert_st_indices(tx: &MutTxId, include_age: bool) -> ResultTest<()> {
        let seq_start = FIRST_NON_SYSTEM_ID;
        #[rustfmt::skip]
        let mut known_index_rows = [
            IndexRow { id: 1, table: ST_TABLE_ID.into(), col: col(0), name: "st_table_table_id_idx_btree", },
            IndexRow { id: 2, table: ST_TABLE_ID.into(), col: col(1), name: "st_table_table_name_idx_btree", },
            IndexRow { id: 3, table: ST_COLUMN_ID.into(), col: col_list![0, 1], name: "st_column_table_id_col_pos_idx_btree", },
            IndexRow { id: 4, table: ST_SEQUENCE_ID.into(), col: col(0), name: "st_sequence_sequence_id_idx_btree", },
            IndexRow { id: 5, table: ST_INDEX_ID.into(), col: col(0), name: "st_index_index_id_idx_btree", },
            IndexRow { id: 6, table: ST_CONSTRAINT_ID.into(), col: col(0), name: "st_constraint_constraint_id_idx_btree", },
            IndexRow { id: 7, table: ST_CLIENT_ID.into(), col: col_list![0, 1], name: "st_client_identity_connection_id_idx_btree", },
            IndexRow { id: 8, table: ST_VAR_ID.into(), col: col(0), name: "st_var_name_idx_btree", },
            IndexRow { id: 9, table: ST_SCHEDULED_ID.into(), col: col(0), name: "st_scheduled_schedule_id_idx_btree", },
            IndexRow { id: 10, table: ST_SCHEDULED_ID.into(), col: col(1), name: "st_scheduled_table_id_idx_btree", },
            IndexRow { id: 11, table: ST_ROW_LEVEL_SECURITY_ID.into(), col: col(0), name: "st_row_level_security_table_id_idx_btree", },
            IndexRow { id: 12, table: ST_ROW_LEVEL_SECURITY_ID.into(), col: col(1), name: "st_row_level_security_sql_idx_btree", },
            IndexRow { id: 13, table: ST_CONNECTION_CREDENTIALS_ID.into(), col: col(0), name: "st_connection_credentials_connection_id_idx_btree", },
            IndexRow { id: 14, table: ST_VIEW_ID.into(), col: col(0), name: "st_view_view_id_idx_btree", },
            IndexRow { id: 15, table: ST_VIEW_ID.into(), col: col(1), name: "st_view_view_name_idx_btree", },
            IndexRow { id: 16, table: ST_VIEW_PARAM_ID.into(), col: col_list![0, 1], name: "st_view_param_view_id_param_pos_idx_btree", },
            IndexRow { id: 17, table: ST_VIEW_COLUMN_ID.into(), col: col_list![0, 1], name: "st_view_column_view_id_col_pos_idx_btree", },
            IndexRow { id: 18, table: ST_VIEW_SUB_ID.into(), col: col(2), name: "st_view_sub_identity_idx_btree", },
            IndexRow { id: 19, table: ST_VIEW_SUB_ID.into(), col: col(4), name: "st_view_sub_has_subscribers_idx_btree", },
            IndexRow { id: 20, table: ST_VIEW_SUB_ID.into(), col: col_list![0, 1, 2], name: "st_view_sub_view_id_arg_id_identity_idx_btree", },
            IndexRow { id: 21, table: ST_VIEW_ARG_ID.into(), col: col(0), name: "st_view_arg_id_idx_btree", },
            IndexRow { id: 22, table: ST_VIEW_ARG_ID.into(), col: col(1), name: "st_view_arg_bytes_idx_btree", },
            IndexRow { id: 23, table: ST_EVENT_TABLE_ID.into(), col: col(0), name: "st_event_table_table_id_idx_btree", },
            IndexRow { id: 24, table: ST_TABLE_ACCESSOR_ID.into(), col: col(0), name: "st_table_accessor_table_name_idx_btree", },
            IndexRow { id: 25, table: ST_TABLE_ACCESSOR_ID.into(), col: col(1), name: "st_table_accessor_accessor_name_idx_btree", },
            IndexRow { id: 26, table: ST_INDEX_ACCESSOR_ID.into(), col: col(0), name: "st_index_accessor_index_name_idx_btree", },
            IndexRow { id: 27, table: ST_INDEX_ACCESSOR_ID.into(), col: col(1), name: "st_index_accessor_accessor_name_idx_btree", },
            IndexRow { id: 28, table: ST_COLUMN_ACCESSOR_ID.into(), col: col_list![0, 1], name: "st_column_accessor_table_name_col_name_idx_btree", },
            IndexRow { id: 29, table: ST_COLUMN_ACCESSOR_ID.into(), col: col_list![0, 2], name: "st_column_accessor_table_name_accessor_name_idx_btree", },
            IndexRow { id: 30, table: ST_ENV_ID.into(), col: col_list![0], name: "st_env_key_idx_btree", },
            IndexRow { id: 31, table: ST_OUTBOUND_STREAM_ID.into(), col: col(0), name: "st_outbound_stream_stream_id_idx_btree", },
            IndexRow { id: 32, table: ST_OUTBOUND_STREAM_ID.into(), col: col_list![1, 2], name: "st_outbound_stream_outbox_table_id_target_identity_idx_btree", },
            IndexRow { id: 33, table: ST_OUTBOUND_MSG_ID.into(), col: col_list![0, 2], name: "st_outbound_msg_stream_id_seq_idx_btree", },
            IndexRow { id: 34, table: ST_INBOUND_STREAM_ID.into(), col: col_list![0, 1], name: "st_inbound_stream_sender_identity_stream_id_idx_btree", },
            IndexRow { id: 35, table: ST_INBOUND_MSG_ID.into(), col: col_list![0, 1, 2], name: "st_inbound_msg_sender_identity_stream_id_seq_idx_btree", },
            IndexRow { id: 36, table: ST_OUTBOUND_MSG_ID.into(), col: col_list![0, 1], name: "st_outbound_msg_stream_id_msg_id_idx_btree", },
            IndexRow { id: 37, table: ST_OUTBOX_ID.into(), col: col(0), name: "st_outbox_table_id_idx_btree", },
            IndexRow { id: 38, table: ST_TABLE_CACHE_POLICY_ID.into(), col: col(0), name: "st_table_cache_policy_table_id_idx_btree" },
            IndexRow { id: 39, table: ST_FILE_ID.into(), col: col_list![0], name: "st_file_file_id_idx_btree", },
            IndexRow { id: 40, table: ST_FILE_ID.into(), col: col_list![2], name: "st_file_content_hash_idx_btree", },
            IndexRow { id: 41, table: ST_FILE_STAGED_ID.into(), col: col_list![0], name: "st_file_staged_content_hash_idx_btree", },
            IndexRow { id: 42, table: ST_UPLOAD_ID.into(), col: col_list![0, 1], name: "st_upload_sender_idempotency_key_idx_btree", },
            IndexRow { id: 43, table: ST_FILE_DELETED_ID.into(), col: col_list![0], name: "st_file_deleted_file_id_idx_btree", },
            IndexRow { id: 44, table: ST_FILE_DELETED_ID.into(), col: col_list![2], name: "st_file_deleted_content_hash_idx_btree", },
            IndexRow { id: 45, table: ST_VIEW_EVENT_ID.into(), col: col(0), name: "st_view_event_view_id_idx_btree" },
            IndexRow { id: seq_start,     table: FIRST_NON_SYSTEM_ID, col: col(0), name: "Foo_id_idx_btree",  },
            IndexRow { id: seq_start + 1, table: FIRST_NON_SYSTEM_ID, col: col(1), name: "Foo_name_idx_btree",  },
            IndexRow { id: seq_start + 2, table: FIRST_NON_SYSTEM_ID, col: col(2), name: "Foo_age_idx_btree",  },
        ].map(Into::into).to_vec();

        if !include_age {
            known_index_rows.pop();
        }

        let query = query_st_tables(tx);
        let index_rows = query.scan_st_indexes()?;
        assert_eq!(index_rows, known_index_rows);
        Ok(())
    }

    fn create_foo_age_idx_btree(datastore: &Locking, tx: &mut MutTxId, table_id: TableId) -> ResultTest<()> {
        let index_def = IndexSchema {
            index_id: IndexId::SENTINEL,
            table_id,
            index_name: "Foo_age_idx_btree".into(),
            index_algorithm: BTreeAlgorithm::from(2).into(),
            alias: None,
        };
        // TODO: it's slightly incorrect to create an index with `is_unique: true` without creating a corresponding constraint.
        // But the `Table` crate allows it for now.
        datastore.create_index_mut_tx(tx, index_def, true)?;
        Ok(())
    }

    #[test]
    fn test_create_index_ignores_deleted_committed_rows() -> ResultTest<()> {
        // Setup a table, insert a row, and commit.
        let (datastore, mut tx, table_id) = setup_table()?;
        let row_to_delete = u32_str_u32(1, "Foo", 18); // 1 to avoid autoinc.
        insert(&datastore, &mut tx, table_id, &row_to_delete)?;
        commit(&datastore, tx)?;

        // Delete `row` but don't commit.
        let mut tx = begin_mut_tx(&datastore);
        assert!(tx.delete_by_row_value(table_id, &row_to_delete)?);
        // Ensure that deleting again is a no-op.
        assert!(!tx.delete_by_row_value(table_id, &row_to_delete)?);

        // Insert a row that could conflict with the deleted one.
        let row_potential_conflict = u32_str_u32(1, "Bar", 18);
        insert(&datastore, &mut tx, table_id, &row_potential_conflict)?;

        // Create the unique index on the last field. This should not error.
        create_foo_age_idx_btree(&datastore, &mut tx, table_id)?;

        Ok(())
    }

    #[test]
    fn test_create_index_pre_commit() -> ResultTest<()> {
        let (datastore, tx, table_id) = setup_table()?;
        commit(&datastore, tx)?;

        let mut tx = begin_mut_tx(&datastore);
        let row = u32_str_u32(0, "Foo", 18); // 0 will be ignored.
        insert(&datastore, &mut tx, table_id, &row)?;
        commit(&datastore, tx)?;

        let mut tx = begin_mut_tx(&datastore);
        assert!(tx.pending_schema_changes().is_empty());
        create_foo_age_idx_btree(&datastore, &mut tx, table_id)?;
        assert_matches!(tx.pending_schema_changes(), [PendingSchemaChange::IndexAdded(.., None)]);
        assert_st_indices(&tx, true)?;
        let row = u32_str_u32(0, "Bar", 18); // 0 will be ignored.
        let result = insert(&datastore, &mut tx, table_id, &row);
        match result {
            Err(DatastoreError::Index(IndexError::UniqueConstraintViolation(_))) => (),
            e => panic!("Expected an unique constraint violation error but got {e:?}."),
        }
        #[rustfmt::skip]
        assert_eq!(all_rows(&datastore, &tx, table_id), vec![u32_str_u32(1, "Foo", 18)]);
        Ok(())
    }

    #[test]
    fn test_create_index_post_commit() -> ResultTest<()> {
        let (datastore, mut tx, table_id) = setup_table()?;
        let row = u32_str_u32(0, "Foo", 18); // 0 will be ignored.
        insert(&datastore, &mut tx, table_id, &row)?;
        commit(&datastore, tx)?;

        let mut tx = begin_mut_tx(&datastore);
        create_foo_age_idx_btree(&datastore, &mut tx, table_id)?;
        commit(&datastore, tx)?;

        let mut tx = begin_mut_tx(&datastore);
        assert!(tx.pending_schema_changes().is_empty());
        assert_st_indices(&tx, true)?;
        let row = u32_str_u32(0, "Bar", 18); // 0 will be ignored.
        let result = insert(&datastore, &mut tx, table_id, &row);
        match result {
            Err(DatastoreError::Index(IndexError::UniqueConstraintViolation(_))) => (),
            _ => panic!("Expected an unique constraint violation error."),
        }
        #[rustfmt::skip]
        assert_eq!(all_rows(&datastore, &tx, table_id), vec![u32_str_u32(1, "Foo", 18)]);
        Ok(())
    }

    #[test]
    fn test_create_index_post_rollback() -> ResultTest<()> {
        let (datastore, mut tx, table_id) = setup_table()?;
        let row = u32_str_u32(0, "Foo", 18); // 0 will be ignored.
        insert(&datastore, &mut tx, table_id, &row)?;
        datastore.commit_mut_tx(tx)?;
        let mut tx = begin_mut_tx(&datastore);
        create_foo_age_idx_btree(&datastore, &mut tx, table_id)?;

        let _ = datastore.rollback_mut_tx(tx);
        let mut tx = begin_mut_tx(&datastore);
        assert_st_indices(&tx, false)?;
        let row = u32_str_u32(0, "Bar", 18); // 0 will be ignored.
        insert(&datastore, &mut tx, table_id, &row)?;
        #[rustfmt::skip]
        assert_eq!(all_rows(&datastore, &tx, table_id), vec![
            u32_str_u32(1, "Foo", 18),
            u32_str_u32(2, "Bar", 18),
        ]);
        Ok(())
    }

    #[test]
    fn test_undo_preserves_pointer_map_after_index_addition() -> ResultTest<()> {
        for unique in [false, true] {
            let (datastore, mut tx, table_id) = setup_table_with_indices(vec![], vec![])?;
            let original = u32_str_u32(1, "original", 30);
            insert(&datastore, &mut tx, table_id, &original)?;
            commit(&datastore, tx)?;

            let mut tx = begin_mut_tx(&datastore);
            let mut index = IndexSchema::for_test("temporary_index", BTreeAlgorithm::from(0));
            index.table_id = table_id;
            let index_id = datastore.create_index_mut_tx(&mut tx, index, unique)?;
            assert_eq!(
                tx.committed_state_write_lock.tables[&table_id].has_pointer_map(),
                !unique
            );
            let _ = datastore.rollback_mut_tx(tx);

            // Inspect committed state after full rollback, then exercise its
            // duplicate detection rather than only checking catalog metadata.
            let mut tx = begin_mut_tx(&datastore);
            let table = &tx.committed_state_write_lock.tables[&table_id];
            assert!(table.has_pointer_map(), "rollback lost the committed pointer map");
            assert!(table.get_index_by_id(index_id).is_none());
            insert(&datastore, &mut tx, table_id, &original)?;
            assert_eq!(all_rows(&datastore, &tx, table_id), vec![original]);
            let _ = datastore.rollback_mut_tx(tx);
        }
        Ok(())
    }

    #[test]
    fn test_create_drop_sequence_transactionality() -> ResultTest<()> {
        // Start a transaction. Schema changes empty so far.
        let datastore = get_datastore()?;
        let mut tx = begin_mut_tx(&datastore);
        assert!(tx.pending_schema_changes().is_empty());

        // Make the table and witness `TableAdded`. Commit.
        let column = ColumnSchema::for_test(0, "id", AlgebraicType::I32);
        let schema = user_public_table([column], [], [], [], None, None);
        let table_id = datastore.create_table_mut_tx(&mut tx, schema)?;
        assert_matches!(tx.pending_schema_changes(), [PendingSchemaChange::TableAdded(..)]);
        commit(&datastore, tx)?;

        // Start a new tx. Insert a row and witness that a sequence isn't used.
        let mut tx = begin_mut_tx(&datastore);
        let zero = product![0];
        let one = product![1];
        let insert_assert_and_remove = |tx: &mut MutTxId, ins: &ProductValue, exp: &ProductValue| -> ResultTest<()> {
            insert(&datastore, tx, table_id, ins)?;
            assert_eq!(all_rows(&datastore, tx, table_id), std::slice::from_ref(exp));
            datastore.delete_by_rel_mut_tx(tx, table_id, [exp.clone()]);
            assert_eq!(all_rows(&datastore, tx, table_id), []);
            Ok(())
        };
        insert_assert_and_remove(&mut tx, &zero, &zero)?;

        // Add the sequence, and witness that it works.
        let sequence = SequenceSchema {
            sequence_id: SequenceId::SENTINEL,
            table_id,
            col_pos: 0.into(),
            sequence_name: "seq".into(),
            start: 1,
        };
        let seq_id = datastore.create_sequence_mut_tx(&mut tx, sequence.clone())?;
        assert_matches!(
            tx.pending_schema_changes(),
            [PendingSchemaChange::SequenceAdded(_, added_seq_id)]
                if *added_seq_id == seq_id
        );
        insert_assert_and_remove(&mut tx, &zero, &one)?;

        // Drop the uncommitted sequence.
        datastore.drop_sequence_mut_tx(&mut tx, seq_id)?;
        assert_matches!(
            tx.pending_schema_changes(),
            [
                PendingSchemaChange::SequenceAdded(..),
                PendingSchemaChange::SequenceRemoved(.., schema),
            ]
                if schema.sequence_id == seq_id
        );
        insert_assert_and_remove(&mut tx, &zero, &zero)?;

        // Add the sequence again and rollback, witnessing that this had no effect in the next tx.
        let seq_id = datastore.create_sequence_mut_tx(&mut tx, sequence.clone())?;
        assert_matches!(
            tx.pending_schema_changes(),
            [
                PendingSchemaChange::SequenceAdded(..),
                PendingSchemaChange::SequenceRemoved(..),
                PendingSchemaChange::SequenceAdded(_, added_seq_id),
            ]
                if *added_seq_id == seq_id
        );
        let _ = datastore.rollback_mut_tx(tx);
        let mut tx: MutTxId = begin_mut_tx(&datastore);
        assert!(tx.pending_schema_changes().is_empty());
        insert_assert_and_remove(&mut tx, &zero, &zero)?;

        // Add the sequence and this time actually commit. Check that it exists in next tx.
        assert!(tx.pending_schema_changes().is_empty());
        let seq_id = datastore.create_sequence_mut_tx(&mut tx, sequence.clone())?;
        assert_matches!(
            tx.pending_schema_changes(),
            [PendingSchemaChange::SequenceAdded(_, added_seq_id)]
                if *added_seq_id == seq_id
        );
        commit(&datastore, tx)?;
        let mut tx = begin_mut_tx(&datastore);
        assert!(tx.pending_schema_changes().is_empty());
        insert_assert_and_remove(&mut tx, &zero, &one)?;

        // We have the sequence in committed state.
        // Drop it and then rollback, so in the next tx the seq is still there.
        datastore.drop_sequence_mut_tx(&mut tx, seq_id)?;
        assert_matches!(tx.pending_schema_changes(), [PendingSchemaChange::SequenceRemoved(..)]);
        insert_assert_and_remove(&mut tx, &zero, &zero)?;
        let _ = datastore.rollback_mut_tx(tx);
        let mut tx = begin_mut_tx(&datastore);
        assert!(tx.pending_schema_changes().is_empty());
        // The auto-inc value generated before the rollback remains available.
        insert_assert_and_remove(&mut tx, &zero, &one)?;

        // Drop the seq and commit this time around. In the next tx, we witness that there's no seq.
        datastore.drop_sequence_mut_tx(&mut tx, seq_id)?;
        assert_matches!(tx.pending_schema_changes(), [PendingSchemaChange::SequenceRemoved(..)]);
        insert_assert_and_remove(&mut tx, &zero, &zero)?;
        commit(&datastore, tx)?;
        let mut tx = begin_mut_tx(&datastore);
        assert!(tx.pending_schema_changes().is_empty());
        insert_assert_and_remove(&mut tx, &zero, &zero)?;

        Ok(())
    }

    #[test]
    fn test_update_reinsert() -> ResultTest<()> {
        let (datastore, mut tx, table_id) = setup_table()?;

        // Insert a row and commit the tx.
        let row = u32_str_u32(0, "Foo", 18); // 0 will be ignored.
                                             // Because of auto_inc columns, we will get a slightly different
                                             // value than the one we inserted.
        let row = insert(&datastore, &mut tx, table_id, &row)?.1.to_product_value();
        datastore.commit_mut_tx(tx)?;

        let all_rows_col_0_eq_1 = |tx: &MutTxId| {
            datastore
                .iter_by_col_eq_mut_tx(tx, table_id, ColId(0), &AlgebraicValue::U32(1))
                .unwrap()
                .map(|row_ref| row_ref.unwrap().to_product_value())
                .collect::<Vec<_>>()
        };

        // Update the db with the same actual value for that row, in a new tx.
        let mut tx = begin_mut_tx(&datastore);
        // Iterate over all rows with the value 1 (from the auto_inc) in column 0.
        let rows = all_rows_col_0_eq_1(&tx);
        assert_eq!(rows.len(), 1);
        assert_eq!(row, rows[0]);
        // Delete the row.
        let count_deleted = datastore.delete_by_rel_mut_tx(&mut tx, table_id, rows);
        assert_eq!(count_deleted, 1);

        // We shouldn't see the row when iterating now that it's deleted.
        assert_eq!(all_rows_col_0_eq_1(&tx).len(), 0);

        // Reinsert the row.
        let reinserted_row = insert(&datastore, &mut tx, table_id, &row)?.1.to_product_value();
        assert_eq!(reinserted_row, row);

        // The actual test: we should be able to iterate again, while still in the
        // second transaction, and see exactly one row.
        assert_eq!(all_rows_col_0_eq_1(&tx).len(), 1);

        datastore.commit_mut_tx(tx)?;

        Ok(())
    }

    fn expect_index_err(res: Result<impl fmt::Debug>) -> IndexError {
        match res.expect_err("`res` should be an error") {
            DatastoreError::Index(err) => err,
            _ => panic!("the error should be an `IndexError`"),
        }
    }

    fn test_under_tx_and_commit(
        datastore: &Locking,
        mut tx: MutTxId,
        mut test: impl FnMut(&mut MutTxId) -> ResultTest<()>,
    ) -> ResultTest<()> {
        // Test the tx state.
        test(&mut tx)?;

        // Test the commit state.
        commit(datastore, tx)?;
        test(&mut begin_mut_tx(datastore))
    }

    /// Checks that update validates the row against the row type.
    #[test]
    fn test_update_wrong_row_type() -> ResultTest<()> {
        let (datastore, tx, table_id) = setup_table_with_indices([], [])?;
        test_under_tx_and_commit(&datastore, tx, |tx| {
            // We provide an index that doesn't exist on purpose.
            let index_id = 0.into();
            // Remove the last field of the row, invalidating it.
            let mut row = Vec::from(random_row().elements);
            let _ = row.pop().expect("there should be an element to remove");
            let row = row.into();
            // Now attempt the update.
            let err = update(&datastore, tx, table_id, index_id, &row).expect_err("the update should fail");

            assert_matches!(
                err,
                DatastoreError::Table(TableError::Bflatn(spacetimedb_table::bflatn_to::Error::Decode(..)))
            );
            Ok(())
        })
    }

    /// Checks that update checks if the index exists.
    #[test]
    fn test_regression_2134() -> ResultTest<()> {
        // Get us a datastore and tx.
        let datastore = get_datastore()?;
        let mut tx = begin_mut_tx(&datastore);

        // Create the table. The minimal repro is a one column table with a unique constraint.
        let table_schema = user_public_table(
            [ColumnSchema::for_test(0, "id", AlgebraicType::I32)],
            [IndexSchema::for_test("btree", BTreeAlgorithm::from(0))],
            [ConstraintSchema::unique_for_test("constraint", 0)],
            [],
            None,
            None,
        );
        let table_id = datastore.create_table_mut_tx(&mut tx, table_schema)?;
        commit(&datastore, tx)?;

        // A "reducer" that deletes and then inserts the same row.
        let row = &product![1];
        let update = |datastore| -> ResultTest<_> {
            let mut tx = begin_mut_tx(datastore);
            // Delete the row.
            let deleted = tx.delete_by_row_value(table_id, row)?;
            // Insert it again.
            insert(datastore, &mut tx, table_id, row)?;
            let tx_data = commit(datastore, tx)?;
            Ok((deleted, tx_data))
        };

        // In two separate transactions, we update a row to itself.
        // What should happen is that the row is added to the committed state the first time,
        // as the delete does nothing.
        //
        // The second time however,
        // the delete should first mark the committed row as deleted in the delete tables,
        // and then it should remove it from the delete tables upon insertion,
        // rather than actually inserting it in the tx state.
        // So the second transaction should be observationally a no-op.
        // There was a bug in the datastore that did not respect this in the presence of a unique index.
        let (deleted_1, tx_data_1) = update(&datastore)?;
        let (deleted_2, tx_data_2) = update(&datastore)?;

        // In the first tx, the row is not deleted, but it is inserted, so we end up with the row committed.
        assert_eq!(deleted_1, false);
        let entries_1 = tx_data_1.iter_table_entries().collect_vec();
        assert_eq!(entries_1.len(), 1);
        assert_eq!(entries_1[0].0, table_id);
        assert_eq!(entries_1[0].1.deletes.len(), 0);
        assert_eq!(entries_1[0].1.inserts, [row.clone()].into());

        // In the second tx, the row is deleted from the commit state,
        // by marking it in the delete tables.
        // Then, when inserting, it is un-deleted by un-marking.
        // This sequence results in an empty tx-data.
        assert_eq!(deleted_2, true);
        assert_eq!(tx_data_2.iter_table_entries().count(), 0);
        Ok(())
    }

    #[test]
    fn test_update_brings_back_deleted_commit_row_repro_2296() -> ResultTest<()> {
        // Get us a datastore and tx.
        let datastore = get_datastore()?;
        let mut tx = begin_mut_tx(&datastore);

        // Create the table. The minimal repro is a two column table with a unique constraint.
        let table_schema = user_public_table(
            [0, 1].map(|pos| ColumnSchema::for_test(pos, format!("c{pos}"), AlgebraicType::U32)),
            [IndexSchema::for_test("index", BTreeAlgorithm::from(0))],
            [ConstraintSchema::unique_for_test("constraint", 0)],
            [],
            None,
            None,
        );
        let table_id = datastore.create_table_mut_tx(&mut tx, table_schema)?;
        let index_id = datastore.index_id_from_name_mut_tx(&tx, "index")?.unwrap();
        let find_row_by_key = |tx: &MutTxId, key: u32| {
            let key: AlgebraicValue = key.into();
            Datastore::index_scan_range(tx, table_id, index_id, &key)
                .unwrap()
                .map(|row| row.unwrap().pointer())
                .collect::<Vec<_>>()
        };

        // Insert `Foo { c0: 0, c1: 0 }`.
        const KEY: u32 = 0;
        const DATA: u32 = 0;
        let row = &product![KEY, DATA];
        let row_prime = &product![KEY, DATA + 1];
        insert(&datastore, &mut tx, table_id, row)?;

        // It's important for the test that the row is committed.
        commit(&datastore, tx)?;

        // Start a new transaction where we:
        let mut tx = begin_mut_tx(&datastore);
        // 1. delete the row.
        let row_to_del = find_row_by_key(&tx, KEY);
        datastore.delete_mut_tx(&mut tx, table_id, row_to_del.iter().copied());
        // 2. insert a new row with the same key as the one we deleted but different extra field.
        // We should now have a committed row `row` marked as deleted and a row `row_prime`.
        // These share `KEY`.
        insert(&datastore, &mut tx, table_id, row_prime)?;
        // 3. update `row_prime` -> `row`.
        // Because `row` exists in the committed state but was marked as deleted,
        // it should be undeleted, without a new row being added to the tx state.
        let (_, row_ref) = update(&datastore, &mut tx, table_id, index_id, row)?;
        assert_eq!([row_ref.pointer()], &*row_to_del);
        assert_eq!(row_to_del, find_row_by_key(&tx, KEY));

        // Commit the transaction.
        // We expect the transaction to be a noop.
        let tx_data = commit(&datastore, tx)?;
        assert_eq!(tx_data.iter_table_entries().count(), 0);
        Ok(())
    }

    #[test]
    fn test_update_no_such_index() -> ResultTest<()> {
        let (datastore, tx, table_id) = setup_table_with_indices([], [])?;
        test_under_tx_and_commit(&datastore, tx, |tx| {
            let index_id = 0.into();
            let err = expect_index_err(update(&datastore, tx, table_id, index_id, &random_row()));
            assert_eq!(err, IndexError::NotFound(index_id));
            Ok(())
        })
    }

    /// Checks that update checks if the index exists and that this considers tx-state index deletion.
    #[test]
    fn test_update_no_such_index_because_deleted() -> ResultTest<()> {
        // Setup and immediately commit.
        let (datastore, tx, table_id) = setup_table()?;
        assert_eq!(tx.pending_schema_changes().len(), 6);
        commit(&datastore, tx)?;

        // Remove index in tx state.
        let mut tx = begin_mut_tx(&datastore);
        assert!(tx.pending_schema_changes().is_empty());
        let index_id = extract_index_id(&datastore, &tx, &basic_indices()[0])?;
        tx.drop_index(index_id)?;
        assert_matches!(
            tx.pending_schema_changes(),
            [PendingSchemaChange::IndexRemoved(tid, iid, _, _)]
            if *tid == table_id && *iid == index_id
        );

        test_under_tx_and_commit(&datastore, tx, |tx: &mut _| {
            let err = expect_index_err(update(&datastore, tx, table_id, index_id, &random_row()));
            assert_eq!(err, IndexError::NotFound(index_id));
            Ok(())
        })
    }

    /// Checks that update ensures the index is unique.
    #[test]
    fn test_update_index_not_unique() -> ResultTest<()> {
        let indices = basic_indices();
        let (datastore, mut tx, table_id) = setup_table_with_indices(indices.clone(), [])?;
        let row = &random_row();
        insert(&datastore, &mut tx, table_id, row)?;

        test_under_tx_and_commit(&datastore, tx, |tx| {
            for index in &indices {
                let index_id = extract_index_id(&datastore, tx, index)?;
                let err = expect_index_err(update(&datastore, tx, table_id, index_id, row));
                assert_eq!(err, IndexError::NotUnique(index_id));
            }
            Ok(())
        })
    }

    /// Checks that update ensures that the row-to-update exists.
    #[test]
    fn test_update_no_such_row() -> ResultTest<()> {
        let (datastore, tx, table_id) = setup_table()?;

        test_under_tx_and_commit(&datastore, tx, |tx| {
            let row = &random_row();
            for (index_pos, index) in basic_indices().into_iter().enumerate() {
                let index_id = extract_index_id(&datastore, tx, &index)?;
                let err = expect_index_err(update(&datastore, tx, table_id, index_id, row));
                let needle = row.get_field(index_pos, None).unwrap().clone();
                assert_eq!(err, IndexError::KeyNotFound(index_id, needle));
            }
            Ok(())
        })
    }

    /// Checks that update ensures that the row-to-update exists and considers delete tables.
    #[test]
    fn test_update_no_such_row_because_deleted() -> ResultTest<()> {
        let (datastore, mut tx, table_id) = setup_table()?;

        // Insert the row, commit, and delete it.
        let row = &random_row();
        insert(&datastore, &mut tx, table_id, row)?;
        commit(&datastore, tx)?;
        let mut tx = begin_mut_tx(&datastore);
        assert_eq!(1, datastore.delete_by_rel_mut_tx(&mut tx, table_id, [row.clone()]));

        test_under_tx_and_commit(&datastore, tx, |tx| {
            for (index_pos, index) in basic_indices().into_iter().enumerate() {
                let index_id = extract_index_id(&datastore, tx, &index)?;
                let err = expect_index_err(update(&datastore, tx, table_id, index_id, row));
                let needle = row.get_field(index_pos, None).unwrap().clone();
                assert_eq!(err, IndexError::KeyNotFound(index_id, needle));
            }
            Ok(())
        })
    }

    /// Checks that update ensures that the row-to-update exists and considers delete tables.
    #[test]
    fn test_update_no_such_row_because_deleted_new_index_in_tx() -> ResultTest<()> {
        let (datastore, mut tx, table_id) = setup_table_with_indices([], [])?;
        assert_matches!(
            tx.pending_schema_changes(),
            [
                PendingSchemaChange::TableAdded(_),
                PendingSchemaChange::SequenceAdded(..),
            ]
        );

        // Insert the row and commit.
        let row = &random_row();
        insert(&datastore, &mut tx, table_id, row)?;
        commit(&datastore, tx)?;

        // Now add the indices and then delete the row.
        let mut tx = begin_mut_tx(&datastore);
        assert!(tx.pending_schema_changes().is_empty());
        let mut indices = basic_indices();
        for (pos, index) in indices.iter_mut().enumerate() {
            index.table_id = table_id;
            index.index_id = datastore.create_index_mut_tx(&mut tx, index.clone(), true)?;
            assert_matches!(
                &tx.pending_schema_changes()[pos],
                PendingSchemaChange::IndexAdded(_, iid, _)
                if *iid == index.index_id
            );
        }
        assert_eq!(1, datastore.delete_by_rel_mut_tx(&mut tx, table_id, [row.clone()]));

        test_under_tx_and_commit(&datastore, tx, |tx| {
            for (index_pos, index) in indices.iter().enumerate() {
                let err = expect_index_err(update(&datastore, tx, table_id, index.index_id, row));
                let needle = row.get_field(index_pos, None).unwrap().clone();
                assert_eq!(err, IndexError::KeyNotFound(index.index_id, needle));
            }
            Ok(())
        })
    }

    /// Checks that update ensures that the row-to-update exists and that sequences were used.
    #[test]
    fn test_update_no_such_row_seq_triggered() -> ResultTest<()> {
        let (datastore, tx, table_id) = setup_table()?;
        test_under_tx_and_commit(&datastore, tx, |tx| {
            let mut row = random_row();
            let field_before = mem::replace(&mut row.elements[0], 0u32.into());

            // Use the index on the first u32 field as it's unique auto_inc.
            let index_id = extract_index_id(&datastore, tx, &basic_indices()[0])?;

            // Attempt the update.
            let err = expect_index_err(update(&datastore, tx, table_id, index_id, &row));
            assert_matches!(err, IndexError::KeyNotFound(_, key) if key != field_before);
            Ok(())
        })
    }

    /// Checks that update checks other unique constraints against the committed state.
    #[test]
    fn test_update_violates_commit_unique_constraints() -> ResultTest<()> {
        let (datastore, mut tx, table_id) = setup_table_with_indices([], [])?;

        // Insert two rows.
        let mut row = random_row();
        insert(&datastore, &mut tx, table_id, &row)?;
        row.elements[0] = 24u32.into();
        let original_string = mem::replace(&mut row.elements[1], "bar".into());
        insert(&datastore, &mut tx, table_id, &row)?;
        row.elements[1] = original_string;

        // Add the index on the string field.
        let mut indices = basic_indices();
        for index in &mut indices {
            index.table_id = table_id;
        }
        datastore.create_index_mut_tx(&mut tx, indices.swap_remove(1), true)?;
        // Commit.
        commit(&datastore, tx)?;

        // *After committing*, add the u32 field index.
        // We'll use that index to seek whilst changing the second field to the first row we added.
        let mut tx = begin_mut_tx(&datastore);
        let index_id = datastore.create_index_mut_tx(&mut tx, indices.swap_remove(0), true)?;

        test_under_tx_and_commit(&datastore, tx, |tx| {
            // Attempt the update. There should be a unique constraint violation on the string field.
            let err = expect_index_err(update(&datastore, tx, table_id, index_id, &row));
            assert_matches!(err, IndexError::UniqueConstraintViolation(_));
            Ok(())
        })
    }

    /// Checks that update checks other unique constraints against the committed state.
    #[test]
    fn test_update_violates_tx_unique_constraints() -> ResultTest<()> {
        let (datastore, mut tx, table_id) = setup_table()?;

        // Insert two rows.
        let mut row = random_row();
        insert(&datastore, &mut tx, table_id, &row)?;
        row.elements[0] = 24u32.into();
        let original_string = mem::replace(&mut row.elements[1], "bar".into());
        insert(&datastore, &mut tx, table_id, &row)?;
        row.elements[1] = original_string;

        // Seek the index on the first u32 field.
        let index_id = extract_index_id(&datastore, &tx, &basic_indices()[0])?;

        test_under_tx_and_commit(&datastore, tx, |tx| {
            // Attempt the update. There should be a unique constraint violation on the string field.
            let err = expect_index_err(update(&datastore, tx, table_id, index_id, &row));
            assert_matches!(err, IndexError::UniqueConstraintViolation(_));
            Ok(())
        })
    }

    /// Checks that update is idempotent.
    #[test]
    fn test_update_idempotent() -> ResultTest<()> {
        let (datastore, mut tx, table_id) = setup_table()?;

        // Insert a row.
        let row = &random_row();
        insert(&datastore, &mut tx, table_id, row)?;
        // Seek the index on the first u32 field.
        let index_id = extract_index_id(&datastore, &tx, &basic_indices()[0])?;

        // Test before commit:
        let (_, new_row) = update(&datastore, &mut tx, table_id, index_id, row).expect("update should have succeeded");
        assert_eq!(row, &new_row.to_product_value());
        // Commit.
        let tx_data_1 = commit(&datastore, tx)?;
        let mut tx = begin_mut_tx(&datastore);
        // Test after commit:
        let (_, new_row) = update(&datastore, &mut tx, table_id, index_id, row).expect("update should have succeeded");
        assert_eq!(row, &new_row.to_product_value());
        let tx_data_2 = commit(&datastore, tx)?;
        // Ensure that none of the commits deleted rows in our table.
        for tx_data in [&tx_data_1, &tx_data_2] {
            assert_eq!(
                tx_data
                    .iter_table_entries()
                    .find(|(tid, e)| *tid == table_id && !e.deletes.is_empty()),
                None
            );
        }
        // Ensure that the first commit added the row but that the second didn't.
        for (tx_data, expected_rows) in [(&tx_data_1, vec![row.clone()]), (&tx_data_2, vec![])] {
            let inserted_rows = tx_data
                .iter_table_entries()
                .find(|(tid, _)| *tid == table_id)
                .map(|(_, e)| e.inserts.to_vec())
                .unwrap_or_default();
            assert_eq!(inserted_rows, expected_rows);
        }

        Ok(())
    }

    /// Checks that update successfully uses sequences.
    #[test]
    fn test_update_uses_sequences() -> ResultTest<()> {
        let (datastore, mut tx, table_id) = setup_table()?;

        // Insert a row.
        let mut row = random_row();
        row.elements[0] = 0u32.into();
        insert(&datastore, &mut tx, table_id, &row)?;

        // Seek the index on the string field.
        let index_id = extract_index_id(&datastore, &tx, &basic_indices()[1])?;

        test_under_tx_and_commit(&datastore, tx, |tx| {
            let mut row = row.clone();
            let (seq_val, new_row) =
                update(&datastore, tx, table_id, index_id, &row).expect("update should have succeeded");
            let new_row = new_row.to_product_value();
            assert_eq!(&seq_val, &new_row.elements[0]);
            row.elements[0] = seq_val;
            assert_eq!(row, new_row);
            Ok(())
        })
    }

    #[test]
    /// Test that two read-only TXes can operate concurrently without deadlock or blocking,
    /// and that both observe correct results for a simple table scan.
    fn test_read_only_tx_shared_lock() -> ResultTest<()> {
        let (datastore, mut tx, table_id) = setup_table()?;
        let row1 = u32_str_u32(1, "Foo", 18);
        insert(&datastore, &mut tx, table_id, &row1)?;
        let row2 = u32_str_u32(2, "Bar", 20);
        insert(&datastore, &mut tx, table_id, &row2)?;
        datastore.commit_mut_tx(tx)?;

        // create multiple read only tx, and use them together.
        let read_tx_1 = begin_tx(&datastore);
        let read_tx_2 = begin_tx(&datastore);
        let rows = &[row1, row2];
        assert_eq!(&all_rows_tx(&read_tx_2, table_id), rows);
        assert_eq!(&all_rows_tx(&read_tx_1, table_id), rows);
        let _ = read_tx_2.release();
        let _ = read_tx_1.release();
        Ok(())
    }

    #[test]
    fn test_scheduled_table_insert_and_update() -> ResultTest<()> {
        // Build the minimal schema that is a valid scheduler table.
        let schema = user_public_table(
            [
                ColumnSchema::for_test(0, "id", AlgebraicType::U64),
                ColumnSchema::for_test(1, "at", ScheduleAt::get_type()),
            ],
            [IndexSchema::for_test("id_idx", BTreeAlgorithm::from(0))],
            [ConstraintSchema::unique_for_test("id_unique", 0)],
            [],
            Some(ScheduleSchema::for_test("schedule", "reducer", 1)),
            Some(ColId(0)),
        );

        // Create the table.
        let datastore = get_datastore()?;
        let mut tx = begin_mut_tx(&datastore);
        let table_id = datastore.create_table_mut_tx(&mut tx, schema)?;
        let index_id = datastore
            .index_id_from_name_mut_tx(&tx, "id_idx")?
            .expect("there should be an index with this name");

        // Make us a row and insert + identity update.
        let row = &product![
            24u64,
            value_serialize(&ScheduleAt::Interval(TimeDuration::from_micros(42)))
        ];
        let row = &to_vec(row).unwrap();
        let (_, _, insert_flags) = datastore.insert_mut_tx(&mut tx, table_id, row)?;
        let (_, _, update_flags) = datastore.update_mut_tx(&mut tx, table_id, index_id, row)?;

        // The whole point of the test.
        assert!(insert_flags.is_scheduler_table);
        assert!(update_flags.is_scheduler_table);

        Ok(())
    }

    #[test]
    fn test_outbox_insert_records_stream_sequence() -> ResultTest<()> {
        let mut schema = user_public_table(
            [
                ColumnSchema::for_test(0, "msg_id", AlgebraicType::U64),
                ColumnSchema::for_test(1, "target", AlgebraicType::identity()),
            ],
            [],
            [],
            [],
            None,
            Some(ColId(0)),
        );
        schema.outbox = Some(OutboxSchema {
            remote_reducer: ReducerName::for_test("receive"),
            target_column: ColId(1),
            arg_columns: vec![ColId(2)],
            on_result_reducer: None,
            signature_hash: spacetimedb_lib::Hash::ZERO,
        });

        let datastore = get_datastore()?;
        let mut tx = begin_mut_tx(&datastore);
        let table_id = datastore.create_table_mut_tx(&mut tx, schema)?;
        let target = Identity::ONE;

        for msg_id in [10u64, 11] {
            let row = to_vec(&product![msg_id, target]).unwrap();
            let (row_ptr, insert_flags) = {
                let (_, row_ref, insert_flags) = datastore.insert_mut_tx(&mut tx, table_id, &row)?;
                (row_ref.pointer(), insert_flags)
            };
            assert!(insert_flags.is_outbox_table);
            tx.record_outbox_insert(table_id, row_ptr)?;
            tx.record_outbox_insert(table_id, row_ptr)?;
        }

        let stream_rows = tx
            .iter(ST_OUTBOUND_STREAM_ID)?
            .map(|row| row.and_then(StOutboundStreamRow::try_from))
            .collect::<Result<Vec<_>>>()?;
        assert_eq!(stream_rows.len(), 1);
        assert_eq!(stream_rows[0].outbox_table_id, table_id);
        assert_eq!(stream_rows[0].target_identity, IdentityViaU256(target));
        assert_eq!(stream_rows[0].next_seq, 3);
        assert_eq!(stream_rows[0].ack_prefix, 0);

        let stream_id = stream_rows[0].stream_id;
        let mut outbound_rows = tx
            .iter(ST_OUTBOUND_MSG_ID)?
            .map(|row| row.and_then(StOutboundMsgRow::try_from))
            .collect::<Result<Vec<_>>>()?;
        outbound_rows.sort_by_key(|row| row.seq);
        assert_eq!(outbound_rows.iter().map(|row| row.seq).collect::<Vec<_>>(), vec![1, 2]);
        assert_eq!(
            outbound_rows.iter().map(|row| row.msg_id).collect::<Vec<_>>(),
            vec![10, 11]
        );

        // Reads in a write transaction include uncommitted rows and isolate each stream.
        let row = to_vec(&product![20u64, Identity::ZERO]).unwrap();
        let row_ptr = datastore.insert_mut_tx(&mut tx, table_id, &row)?.1.pointer();
        let other = tx.record_outbox_insert(table_id, row_ptr)?;
        assert_ne!(stream_id, other.stream_id);
        assert_eq!(
            StOutboundMsgRow::try_from(tx.outbound_msg_by_stream_seq(stream_id, 1)?.unwrap())?.msg_id,
            10
        );
        assert_eq!(
            StOutboundMsgRow::try_from(tx.outbound_msg_by_stream_seq(other.stream_id, 1)?.unwrap())?.msg_id,
            20
        );
        assert!(tx.outbound_msg_by_stream_seq(stream_id, 3)?.is_none());

        // The same helpers work after commit through a read-only transaction.
        datastore.commit_mut_tx(tx)?;
        let tx = begin_tx(&datastore);
        assert_eq!(tx.st_outbound_stream_by_id(stream_id)?.unwrap().next_seq, 3);
        assert_eq!(
            StOutboundMsgRow::try_from(tx.outbound_msg_by_stream_seq(stream_id, 2)?.unwrap())?.msg_id,
            11
        );
        drop(tx);

        let mut tx = begin_mut_tx(&datastore);
        tx.record_outbound_idc_transport_error(stream_id, 1, "connection reset".into())?;
        let row = StOutboundMsgRow::try_from(tx.outbound_msg_by_stream_seq(stream_id, 1)?.unwrap())?;
        assert_eq!(row.retry_count, 1);
        assert_eq!(row.last_transport_error.as_deref(), Some("connection reset"));
        let payload = Bytes::from_static(b"reducer failed");
        tx.record_outbound_idc_result(stream_id, 1, StInboundMsgResultStatus::Err, payload.clone())?;
        let row = StOutboundMsgRow::try_from(tx.outbound_msg_by_stream_seq(stream_id, 1)?.unwrap())?;
        assert_eq!(row.result_status, Some(StInboundMsgResultStatus::Err));
        assert_eq!(row.result_payload, Some(payload));
        assert_eq!(row.last_transport_error, None);

        // Reject out-of-order acknowledgments before changing either the stream or its messages.
        let stream_before = tx.st_outbound_stream_by_id(stream_id)?;
        assert!(tx.ack_outbound_idc_msg(stream_id, 2).is_err());
        assert_eq!(tx.st_outbound_stream_by_id(stream_id)?, stream_before);
        assert!(tx.outbound_msg_by_stream_seq(stream_id, 1)?.is_some());
        assert!(tx.outbound_msg_by_stream_seq(stream_id, 2)?.is_some());

        // Repeated acknowledgments leave later messages and other streams alone.
        let mut expected_stream = tx.st_outbound_stream_by_id(stream_id)?.unwrap();
        expected_stream.ack_prefix = 1;
        tx.ack_outbound_idc_msg(stream_id, 1)?;
        tx.ack_outbound_idc_msg(stream_id, 1)?;
        assert_eq!(tx.st_outbound_stream_by_id(stream_id)?, Some(expected_stream));
        assert!(tx.outbound_msg_by_stream_seq(stream_id, 1)?.is_none());
        assert!(tx.outbound_msg_by_stream_seq(stream_id, 2)?.is_some());
        assert!(tx.outbound_msg_by_stream_seq(other.stream_id, 1)?.is_some());

        tx.ack_outbound_idc_msg(stream_id, 2)?;
        assert_eq!(tx.st_outbound_stream_by_id(stream_id)?.unwrap().ack_prefix, 2);
        assert!(tx.outbound_msg_by_stream_seq(stream_id, 2)?.is_none());

        Ok(())
    }

    #[test]
    fn test_inbound_idc_records_replays_and_trims_outcomes() -> ResultTest<()> {
        let datastore = get_datastore()?;
        let mut tx = begin_mut_tx(&datastore);
        // Bootstrap defers indexes until replay completes; duplicate checks require this one.
        tx.create_index(crate::system_tables::st_inbound_msg_schema().indexes[0].clone(), true)?;
        let sender = Identity::ONE;
        let stream_id = 7;

        assert_eq!(tx.inbound_idc_applied_prefix(sender, stream_id)?, 0);
        assert!(tx.inbound_idc_outcome(sender, stream_id, 1)?.is_none());

        tx.record_inbound_idc_outcome(
            sender,
            stream_id,
            1,
            StInboundMsgResultStatus::Ok,
            Bytes::from_static(b"ok"),
        )?;
        assert_eq!(tx.inbound_idc_applied_prefix(sender, stream_id)?, 1);

        let outcome = tx
            .inbound_idc_outcome(sender, stream_id, 1)?
            .expect("outcome should be retained for replay");
        assert_eq!(outcome.result_status, StInboundMsgResultStatus::Ok);
        assert_eq!(&outcome.result_payload[..], b"ok");
        for (status, payload) in [
            (StInboundMsgResultStatus::Ok, Bytes::from_static(b"ok")),
            (StInboundMsgResultStatus::Err, Bytes::from_static(b"changed")),
        ] {
            assert!(
                tx.record_inbound_idc_outcome(sender, stream_id, 1, status, payload)
                    .is_err(),
                "IDC outcomes are immutable and retries must replay the first decision ({status:?})",
            );
            assert_eq!(tx.inbound_idc_outcome(sender, stream_id, 1)?, Some(outcome.clone()));
        }

        tx.trim_inbound_idc_outcomes(sender, stream_id, 1)?;
        assert_eq!(tx.inbound_idc_applied_prefix(sender, stream_id)?, 1);
        assert!(tx.inbound_idc_outcome(sender, stream_id, 1)?.is_none());

        let stream_rows = tx
            .iter(ST_INBOUND_STREAM_ID)?
            .map(|row| StInboundStreamRow::try_from(row?))
            .collect::<Result<Vec<_>>>()?;
        assert_eq!(stream_rows.len(), 1);
        assert_eq!(stream_rows[0].sender_identity, IdentityViaU256(sender));
        assert_eq!(stream_rows[0].stream_id, stream_id);
        assert_eq!(stream_rows[0].applied_prefix, 1);

        let msg_rows = tx
            .iter(ST_INBOUND_MSG_ID)?
            .map(|row| StInboundMsgRow::try_from(row?))
            .collect::<Result<Vec<_>>>()?;
        assert!(msg_rows.is_empty());

        Ok(())
    }

    #[test]
    fn test_inbound_idc_trim_range_and_repeated_acknowledgments() -> ResultTest<()> {
        // The range scan must handle both the committed index and transaction-local rows.
        for commit_before_trim in [false, true] {
            let datastore = get_datastore()?;
            let mut tx = begin_mut_tx(&datastore);
            let sender = Identity::ONE;
            let stream_id = 7;
            let streams = [
                (sender, stream_id),
                (sender, 6),
                (sender, 8),
                (Identity::ZERO, stream_id),
            ];
            for (sender, stream_id) in streams {
                for seq in 1..=3 {
                    tx.record_inbound_idc_outcome(sender, stream_id, seq, StInboundMsgResultStatus::Ok, Bytes::new())?;
                }
            }
            if commit_before_trim {
                datastore.commit_mut_tx(tx)?;
                tx = begin_mut_tx(&datastore);
            }

            // Zero acknowledges nothing; repeated or older acknowledgments are harmless.
            tx.trim_inbound_idc_outcomes(sender, stream_id, 0)?;
            assert!(tx.inbound_idc_outcome(sender, stream_id, 1)?.is_some());
            for ack_prefix in [1, 1, 0] {
                tx.trim_inbound_idc_outcomes(sender, stream_id, ack_prefix)?;
                assert!(tx.inbound_idc_outcome(sender, stream_id, 1)?.is_none());
                assert!(tx.inbound_idc_outcome(sender, stream_id, 2)?.is_some());
                assert!(tx.inbound_idc_outcome(sender, stream_id, 3)?.is_some());
            }

            // Even the largest bound must stay within this sender and stream.
            tx.trim_inbound_idc_outcomes(sender, stream_id, u64::MAX)?;
            tx.trim_inbound_idc_outcomes(sender, stream_id, u64::MAX)?;
            for (other_sender, other_stream) in streams {
                let retained = (other_sender, other_stream) != (sender, stream_id);
                for seq in 1..=3 {
                    assert_eq!(
                        tx.inbound_idc_outcome(other_sender, other_stream, seq)?.is_some(),
                        retained
                    );
                }
                // Trimming results must not allow an old sequence to execute again.
                assert_eq!(tx.inbound_idc_applied_prefix(other_sender, other_stream)?, 3);
            }
        }
        Ok(())
    }

    #[test]
    fn test_row_level_security() -> ResultTest<()> {
        let (_, mut tx, table_id) = setup_table()?;

        let rls = RowLevelSecuritySchema {
            sql: "SELECT * FROM bar".into(),
            table_id,
        };
        tx.create_row_level_security(rls.clone())?;

        let result = tx.row_level_security_for_table_id(table_id)?;
        assert_eq!(
            result,
            vec![RowLevelSecuritySchema {
                sql: "SELECT * FROM bar".into(),
                table_id,
            }]
        );

        tx.drop_row_level_security(rls.sql)?;
        assert_eq!(tx.row_level_security_for_table_id(table_id)?, []);

        Ok(())
    }

    #[test]
    fn test_alter_table_outbox_updates_insert_flags() -> ResultTest<()> {
        let schema = user_public_table(
            [
                ColumnSchema::for_test(0, "msg_id", AlgebraicType::U64),
                ColumnSchema::for_test(1, "target", AlgebraicType::U256),
            ],
            [],
            [],
            [],
            None,
            Some(ColId(0)),
        );

        let datastore = get_datastore()?;
        let mut tx = begin_mut_tx(&datastore);
        let table_id = datastore.create_table_mut_tx(&mut tx, schema)?;
        commit(&datastore, tx)?;

        let outbox = OutboxSchema {
            remote_reducer: ReducerName::for_test("receive"),
            target_column: ColId(1),
            arg_columns: vec![],
            on_result_reducer: None,
            signature_hash: spacetimedb_lib::Hash::ZERO,
        };
        let row = to_vec(&product![1u64, IdentityViaU256(Identity::ONE)]).unwrap();

        let mut tx = begin_mut_tx(&datastore);
        let (_, _, insert_flags) = datastore.insert_mut_tx(&mut tx, table_id, &row)?;
        assert!(!insert_flags.is_outbox_table);

        tx.alter_table_outbox(table_id, Some(outbox.clone()))?;
        assert_eq!(tx.get_schema(table_id).unwrap().outbox, Some(outbox));
        assert_eq!(
            tx.schema_for_table_raw(table_id)?.outbox,
            tx.get_schema(table_id).unwrap().outbox
        );
        let row = to_vec(&product![2u64, IdentityViaU256(Identity::ONE)]).unwrap();
        let (_, _, insert_flags) = datastore.insert_mut_tx(&mut tx, table_id, &row)?;
        assert!(insert_flags.is_outbox_table);

        Ok(())
    }

    fn create_table(schema: TableSchema) -> ResultTest<(Locking, TableId)> {
        let datastore = get_datastore()?;
        let mut tx = begin_mut_tx(&datastore);
        let table_id = datastore.create_table_mut_tx(&mut tx, schema)?;
        datastore.commit_mut_tx(tx)?;
        Ok((datastore, table_id))
    }

    #[test]
    fn test_set_semantics() -> ResultTest<()> {
        // Create a table schema for (a: u8, b: u8)
        let table_schema = |index: Option<_>, constraint: Option<_>| {
            user_public_table(
                [("a", 0), ("b", 1)].map(|(name, pos)| ColumnSchema::for_test(pos, name, AlgebraicType::U8)),
                Vec::from_iter(index),
                Vec::from_iter(constraint),
                [],
                None,
                None,
            )
        };
        let table_schema_no_constraints = || table_schema(None, None);
        let table_schema_unique_constraint = || {
            table_schema(
                Some(IndexSchema::for_test("a_index", BTreeAlgorithm::from(0))),
                Some(ConstraintSchema::unique_for_test("a_unique", 0)),
            )
        };

        fn insert_rows(datastore: &Locking, rows: Vec<ProductValue>, table_id: TableId) -> ResultTest<()> {
            let mut tx = begin_mut_tx(datastore);
            for row in rows {
                insert(datastore, &mut tx, table_id, &row)?;
            }
            commit(datastore, tx)?;
            Ok(())
        }

        fn assert_rows(datastore: &Locking, table_id: TableId, rows: Vec<ProductValue>) -> ResultTest<()> {
            let tx = begin_tx(datastore);
            for (actual, expected) in datastore.iter_tx(&tx, table_id)?.zip_eq(rows) {
                assert_eq!(actual?.to_bsatn_vec()?, expected.to_bsatn_vec()?);
            }
            Ok(())
        }

        // Assert the datastore implements set semantics when inserting the same row
        fn assert_set_semantics_for_table(schema: impl Fn() -> TableSchema) -> ResultTest<()> {
            |(datastore, table_id)| -> ResultTest<()> {
                insert_rows(
                    &datastore,
                    vec![
                        // Insert one row
                        product!(1u8, 2u8),
                    ],
                    table_id,
                )?;
                assert_rows(
                    &datastore,
                    table_id,
                    vec![
                        // Assert one row
                        product!(1u8, 2u8),
                    ],
                )?;
                Ok(())
            }(create_table(schema())?)?;

            |(datastore, table_id)| -> ResultTest<()> {
                insert_rows(
                    &datastore,
                    vec![
                        // Insert two equal rows in the same tx
                        product!(1u8, 2u8),
                        product!(1u8, 2u8),
                    ],
                    table_id,
                )?;
                assert_rows(
                    &datastore,
                    table_id,
                    vec![
                        // Assert one row
                        product!(1u8, 2u8),
                    ],
                )?;
                Ok(())
            }(create_table(schema())?)?;

            |(datastore, table_id)| -> ResultTest<()> {
                insert_rows(
                    &datastore,
                    vec![
                        // Insert one row
                        product!(1u8, 2u8),
                    ],
                    table_id,
                )?;
                insert_rows(
                    &datastore,
                    vec![
                        // Insert same row in different tx
                        product!(1u8, 2u8),
                    ],
                    table_id,
                )?;
                assert_rows(
                    &datastore,
                    table_id,
                    vec![
                        // Assert one row
                        product!(1u8, 2u8),
                    ],
                )?;
                Ok(())
            }(create_table(schema())?)?;

            Ok(())
        }

        assert_set_semantics_for_table(table_schema_unique_constraint)?;
        assert_set_semantics_for_table(table_schema_no_constraints)?;

        Ok(())
    }

    #[test]
    fn add_twice_and_find_issue_2601() -> ResultTest<()> {
        let schema = user_public_table(
            [ColumnSchema::for_test(0, "field", AlgebraicType::I32)],
            [IndexSchema::for_test("index", BTreeAlgorithm::from(0))],
            [ConstraintSchema::unique_for_test("constraint", 0)],
            [],
            None,
            None,
        );

        let (datastore, table_id) = create_table(schema)?;

        let mut tx = begin_mut_tx(&datastore);

        let row = &product![42];
        let (_, first) = insert(&datastore, &mut tx, table_id, row)?;
        let first = first.pointer();
        // There was a bug where this insertion caused a removal of the first row.
        insert(&datastore, &mut tx, table_id, row)?;

        assert_eq!(
            datastore
                .iter_by_col_eq_mut_tx(&tx, table_id, 0, &42i32.into())
                .unwrap()
                .map(|r| r.unwrap().pointer())
                .collect::<Vec<_>>(),
            [first],
        );

        Ok(())
    }

    #[test]
    fn dropped_tables_release_repeated_blob_references_with_their_own_policy() -> ResultTest<()> {
        for dropped_policy in [
            TableCachePolicy::RequiredInMemory,
            TableCachePolicy::RequiredOnDisk,
            TableCachePolicy::NoRequirement,
        ] {
            for retained_policy in [
                TableCachePolicy::RequiredInMemory,
                TableCachePolicy::RequiredOnDisk,
                TableCachePolicy::NoRequirement,
            ] {
                let datastore = get_datastore()?;
                let mut tx = begin_mut_tx(&datastore);
                let baseline_bytes = tx.committed_state_write_lock.storage.resident_bytes_used_by_blobs();
                let mut schema = TableSchema::from_product_type(
                    [AlgebraicType::U64, AlgebraicType::String, AlgebraicType::String].into(),
                );
                schema.table_name = TableName::for_test("dropped");
                schema.cache_policy = dropped_policy;
                let dropped = datastore.create_table_mut_tx(&mut tx, schema.clone())?;
                schema.table_name = TableName::for_test("retained");
                schema.cache_policy = retained_policy;
                let retained = datastore.create_table_mut_tx(&mut tx, schema)?;

                let shared = "s".repeat(2048);
                let unique = "u".repeat(2048);
                let shared_hash = BlobHash::hash_from_bytes(shared.as_bytes());
                let unique_hash = BlobHash::hash_from_bytes(unique.as_bytes());
                let dropped_rows = [
                    product![1_u64, shared.clone(), shared.clone()],
                    product![2_u64, shared.clone(), unique],
                ];
                for row in &dropped_rows {
                    tx.insert_via_serialize_bsatn(dropped, row)?;
                }
                tx.insert_via_serialize_bsatn(retained, &product![3_u64, shared.clone(), shared.clone()])?;
                commit(&datastore, tx)?;

                // Schema removal is reversible until commit. Rolling it back
                // must restore the rows without changing any blob reference.
                let mut tx = begin_mut_tx(&datastore);
                tx.drop_table(dropped)?;
                let _ = datastore.rollback_mut_tx(tx);
                let mut tx = begin_mut_tx(&datastore);
                assert_eq!(all_rows(&datastore, &tx, dropped), dropped_rows);
                let blobs = tx.committed_state_write_lock.storage.blobs();
                assert_eq!(blobs.uses(shared_hash.into()).unwrap_or_default(), 5);
                assert_eq!(blobs.uses(unique_hash.into()).unwrap_or_default(), 1);

                tx.drop_table(dropped)?;
                let changes = commit(&datastore, tx)?;
                let (_, entry) = changes.iter_table_entries().find(|(id, _)| *id == dropped).unwrap();
                assert!(entry.truncated);
                assert_eq!(&*entry.deletes, dropped_rows.as_slice());

                // The shared hash occurred three times in the dropped table,
                // so now there must be two references remaining.
                // The unique hash must be gone from the set.
                let mut tx = begin_mut_tx(&datastore);
                let blobs = tx.committed_state_write_lock.storage.blobs();
                assert_eq!(blobs.uses(shared_hash.into()).unwrap_or_default(), 2);
                assert_eq!(blobs.uses(unique_hash.into()), None);
                blobs.evict(0)?;
                let retained_bytes = match retained_policy {
                    TableCachePolicy::RequiredInMemory => shared.len() as u64 + BlobHash::SIZE as u64,
                    _ => 0,
                };
                assert_eq!(blobs.resident_bytes_used_by_blobs(), baseline_bytes + retained_bytes);

                // Releasing the remaining owners must remove the entry entirely.
                tx.clear_table(retained)?;
                commit(&datastore, tx)?;

                let tx = begin_mut_tx(&datastore);
                let blobs = tx.committed_state_write_lock.storage.blobs();
                assert_eq!(blobs.uses(shared_hash.into()), None);
                assert_eq!(blobs.resident_bytes_used_by_blobs(), baseline_bytes);
                commit(&datastore, tx)?;
            }
        }
        Ok(())
    }

    #[test]
    fn failed_commit_preserves_prepared_dropped_table_blob_references() -> ResultTest<()> {
        const HARD_LIMIT_BYTES: u64 = 16 * 1024 * 1024;
        let budget = ByteBudget::new(ByteBudgetConfig {
            tier: CacheTier::Memory,
            low_water_bytes: 0,
            soft_limit_bytes: HARD_LIMIT_BYTES,
            hard_limit_bytes: HARD_LIMIT_BYTES,
        })?;
        let mut config = TieredStorageConfig::new_for_test();
        config.resident_budget = budget.clone();
        let datastore = Locking::bootstrap(Identity::ZERO, config)?;

        let mut tx = begin_mut_tx(&datastore);

        let mut schema = TableSchema::from_product_type([AlgebraicType::String].into());
        schema.table_name = TableName::for_test("dropped");
        let dropped = datastore.create_table_mut_tx(&mut tx, schema.clone())?;
        schema.table_name = TableName::for_test("faulting");
        schema.cache_policy = TableCachePolicy::NoRequirement;

        let faulting = datastore.create_table_mut_tx(&mut tx, schema)?;
        let required = "r".repeat(2048);
        let required_hash = BlobHash::hash_from_bytes(required.as_bytes());
        let required_row = product![required.clone()];
        tx.insert_via_serialize_bsatn(dropped, &required_row)?;

        let large_row = product!["x".repeat(1024 * 1024)];
        tx.insert_via_serialize_bsatn(faulting, &large_row)?;

        commit(&datastore, tx)?;

        let mut tx = begin_mut_tx(&datastore);
        tx.drop_table(dropped)?;
        tx.clear_table(faulting)?;
        tx.committed_state_write_lock.storage.blobs().evict(0)?;
        // The dropped table's small required blob stays resident, so its release
        // plan and deleted-row values can be prepared. The later deletion from
        // another table must fault a 1 MiB blob and fail before application.
        let reservation = budget.acquire(HARD_LIMIT_BYTES - budget.usage().accounted_bytes - 256 * 1024)?;
        let result = datastore.commit_mut_tx(tx);
        assert!(matches!(
            result,
            Err(DatastoreError::TableStorage(spacetimedb_table::table::TableError::Blob(error)))
                if matches!(*error, BlobError::MemoryLimitExceeded(_))
        ));
        drop(reservation);

        let mut tx = begin_mut_tx(&datastore);
        assert_eq!(all_rows(&datastore, &tx, dropped), [required_row]);
        assert_eq!(all_rows(&datastore, &tx, faulting), [large_row]);
        let blobs = tx.committed_state_write_lock.storage.blobs();
        assert_eq!(blobs.uses(required_hash.into()).unwrap_or_default(), 1);
        blobs.evict(0)?;
        assert_eq!(
            blobs.resident_bytes_used_by_blobs(),
            required.len() as u64 + BlobHash::SIZE as u64
        );

        // A retry after releasing memory pressure must still have valid rows
        // and references to release, including the restored required policy pin.
        tx.drop_table(dropped)?;
        commit(&datastore, tx)?;

        let tx = begin_mut_tx(&datastore);
        assert_eq!(
            tx.committed_state_write_lock
                .storage
                .blobs()
                .uses(required_hash.into())
                .unwrap_or_default(),
            0
        );
        commit(&datastore, tx)?;

        Ok(())
    }

    #[test]
    fn disk_to_memory_migration_rolls_back_when_over_budget() -> ResultTest<()> {
        use TableCachePolicy::{RequiredInMemory, RequiredOnDisk};

        const LIMIT_BYTES: u64 = 16 * 1024 * 1024;
        let budget = ByteBudget::new(ByteBudgetConfig {
            tier: CacheTier::Memory,
            low_water_bytes: 0,
            soft_limit_bytes: LIMIT_BYTES,
            hard_limit_bytes: LIMIT_BYTES,
        })?;
        let mut config = TieredStorageConfig::new_for_test();
        config.resident_budget = budget.clone();
        let datastore = Locking::bootstrap(Identity::ZERO, config)?;

        let mut tx = begin_mut_tx(&datastore);
        let mut schema = TableSchema::from_product_type([AlgebraicType::String].into());
        schema.cache_policy = RequiredOnDisk;
        let table_id = datastore.create_table_mut_tx(&mut tx, schema)?;
        let row = product!["x".repeat(1024 * 1024)];
        insert(&datastore, &mut tx, table_id, &row)?;
        commit(&datastore, tx)?;

        // Evict the blob, then leave too little memory to load it during migration.
        let mut tx = begin_mut_tx(&datastore);
        tx.alter_table_cache_policy(table_id, RequiredInMemory)?;
        tx.committed_state_write_lock.storage.blobs().evict(0)?;
        let reservation = budget.acquire(LIMIT_BYTES - budget.usage().accounted_bytes - 256 * 1024)?;
        let error = datastore.commit_mut_tx(tx).map(|_| ()).unwrap_err();
        assert_matches!(
            error,
            DatastoreError::TableStorage(spacetimedb_table::table::TableError::Blob(error))
                if matches!(*error, BlobError::MemoryLimitExceeded(_))
        );
        drop(reservation);

        // Failure must restore both the cached schema and the system-table metadata.
        let mut tx = begin_mut_tx(&datastore);
        assert_eq!(tx.schema_for_table(table_id)?.cache_policy, RequiredOnDisk);
        verify_schemas_consistent(&mut tx, table_id);
        assert_eq!(all_rows(&datastore, &tx, table_id), [row]);
        let blobs = tx.committed_state_write_lock.storage.blobs();
        blobs.evict(0)?;
        assert_eq!(blobs.resident_bytes_used_by_blobs(), 0);

        // With the memory available again, retry and check that the blob stays resident.
        tx.alter_table_cache_policy(table_id, RequiredInMemory)?;
        commit(&datastore, tx)?;
        let tx = begin_mut_tx(&datastore);
        assert_eq!(tx.schema_for_table(table_id)?.cache_policy, RequiredInMemory);
        let blobs = tx.committed_state_write_lock.storage.blobs();
        let resident_bytes = blobs.resident_bytes_used_by_blobs();
        assert!(resident_bytes > 0);
        blobs.evict(0)?;
        assert_eq!(blobs.resident_bytes_used_by_blobs(), resident_bytes);
        Ok(())
    }

    #[test]
    fn test_drop_table_is_transactional() -> ResultTest<()> {
        let (datastore, mut tx, table_id) = setup_table()?;

        // Insert a row and commit.
        let row: ProductValue = random_row();
        insert(&datastore, &mut tx, table_id, &row)?;
        commit(&datastore, tx)?;

        // Create a transaction and drop the table and roll back.
        let mut tx = begin_mut_tx(&datastore);
        assert!(tx.pending_schema_changes().is_empty());
        assert!(datastore.drop_table_mut_tx(&mut tx, table_id).is_ok());
        assert_matches!(
            tx.pending_schema_changes(),
            [
                PendingSchemaChange::IndexRemoved(..),
                PendingSchemaChange::IndexRemoved(..),
                PendingSchemaChange::SequenceRemoved(..),
                PendingSchemaChange::ConstraintRemoved(..),
                PendingSchemaChange::ConstraintRemoved(..),
                PendingSchemaChange::TableRemoved(removed_table_id, _)
            ]
                if *removed_table_id == table_id
        );
        let _ = datastore.rollback_mut_tx(tx);

        // Ensure the table still exists in the next transaction.
        let mut tx = begin_mut_tx(&datastore);
        assert!(tx.pending_schema_changes().is_empty());
        assert!(
            datastore.table_id_exists_mut_tx(&tx, &table_id),
            "Table should still exist",
        );
        assert_eq!(all_rows(&datastore, &tx, table_id), std::slice::from_ref(&row));

        // Now drop the table again and commit.
        assert!(datastore.drop_table_mut_tx(&mut tx, table_id).is_ok());
        let tx_data = commit(&datastore, tx)?;
        let (_, entry) = tx_data
            .iter_table_entries()
            .find(|(id, _)| *id == table_id)
            .expect("should have an entry for `table_id`");
        assert_eq!(&*entry.deletes, [row]);
        assert!(entry.truncated, "table should be truncated");

        // In the next transaction, the table doesn't exist.
        assert!(
            !datastore.table_id_exists_mut_tx(&begin_mut_tx(&datastore), &table_id),
            "Table should be removed",
        );
        assert!(
            !datastore.table_id_exists_tx(&begin_tx(&datastore), &table_id),
            "Table should be removed",
        );

        Ok(())
    }

    #[test]
    fn test_create_table_is_transactional() -> ResultTest<()> {
        // Create a table in a failed transaction.
        let (datastore, tx, table_id) = setup_table()?;
        assert_matches!(
            tx.pending_schema_changes(),
            [
                PendingSchemaChange::TableAdded(added_table_id),
                PendingSchemaChange::IndexAdded(.., Some(_)),
                PendingSchemaChange::IndexAdded(.., None),
                PendingSchemaChange::ConstraintAdded(..),
                PendingSchemaChange::ConstraintAdded(..),
                PendingSchemaChange::SequenceAdded(..),
            ]
                if *added_table_id == table_id
        );
        let _ = datastore.rollback_mut_tx(tx);

        // Nothing should have happened.
        let tx = begin_mut_tx(&datastore);
        assert!(tx.pending_schema_changes().is_empty());
        assert!(
            !datastore.table_id_exists_mut_tx(&tx, &table_id),
            "Table should not exist"
        );
        Ok(())
    }

    #[test]
    fn test_alter_table_access_is_transactional() -> ResultTest<()> {
        // Create a table.
        let (datastore, tx, table_id) = setup_table()?;
        commit(&datastore, tx)?;

        // In a new transaction, alter the table access and then rollback.
        let mut tx = begin_mut_tx(&datastore);
        let assert_access =
            |tx: &MutTxId, access| assert_eq!(tx.get_schema(table_id).map(|s| s.table_access), Some(access));
        assert_access(&tx, StAccess::Public);
        tx.alter_table_access(table_id, StAccess::Private)?;
        assert_matches!(
            tx.pending_schema_changes(),
            [PendingSchemaChange::TableAlterAccess(tid, StAccess::Public)] if *tid == table_id
        );
        let _ = datastore.rollback_mut_tx(tx);

        // Check that the access was reverted.
        let mut tx = begin_mut_tx(&datastore);
        assert_access(&tx, StAccess::Public);

        // Commit the change this time and check that it persisted.
        tx.alter_table_access(table_id, StAccess::Private)?;
        commit(&datastore, tx)?;
        let tx = begin_mut_tx(&datastore);
        assert_access(&tx, StAccess::Private);

        Ok(())
    }

    #[test]
    fn test_alter_table_row_type_rejects_some_bad_changes() -> ResultTest<()> {
        let datastore = get_datastore()?;

        // Setup the initial table.
        let mut tx = begin_mut_tx(&datastore);
        let schedule = ScheduleSchema {
            table_id: TableId::SENTINEL,
            schedule_id: ScheduleId::SENTINEL,
            schedule_name: Identifier::for_test("schedule"),
            function_name: Identifier::for_test("reducer").into(),
            at_column: 1.into(),
        };
        let sum_ty = AlgebraicType::sum([("foo", AlgebraicType::Bool), ("bar", AlgebraicType::U16)]);
        let columns = [
            ColumnSchema::for_test(0, "id", AlgebraicType::U64),
            ColumnSchema::for_test(1, "at", ScheduleAt::get_type()),
            ColumnSchema::for_test(2, "sum", sum_ty),
        ];
        let mut columns = columns.to_vec();
        let schema = user_public_table(columns.clone(), [], [], [], Some(schedule), Some(0.into()));
        let table_id = datastore.create_table_mut_tx(&mut tx, schema)?;
        commit(&datastore, tx)?;

        let mut tx = begin_mut_tx(&datastore);

        let mut change_add_restore = |idx: usize, add| {
            let col_ty = &mut columns[idx].col_type;
            let col_ty_old = col_ty.clone();

            let vars_ref = &mut col_ty.as_sum_mut().unwrap().variants;
            let mut vars = Vec::from(mem::take(vars_ref));
            vars.push(SumTypeVariant::new_named(add, "bad"));

            assert!(datastore
                .alter_table_row_type_mut_tx(&mut tx, table_id, columns.clone())
                .is_err());
            columns[idx].col_type = col_ty_old;
        };

        // Add a variant to `ScheduleAt`.
        change_add_restore(1, AlgebraicType::time_duration());

        // Add a variant to `sum` with an incompatible layout.
        change_add_restore(2, AlgebraicType::U32);

        // Add another field.
        columns.push(ColumnSchema::for_test(3, "bad", AlgebraicType::U8));
        assert!(datastore
            .alter_table_row_type_mut_tx(&mut tx, table_id, columns.clone())
            .is_err());

        Ok(())
    }

    #[test]
    fn test_alter_table_row_type_is_transactional() -> ResultTest<()> {
        let datastore = get_datastore()?;

        // Setup the initial table.
        let mut tx = begin_mut_tx(&datastore);
        let sum_original = AlgebraicType::sum([("ba", AlgebraicType::U16)]);
        let columns = [
            ColumnSchema::for_test(0, "a", AlgebraicType::U64),
            ColumnSchema::for_test(1, "b", sum_original.clone()),
        ];
        let indices = [
            IndexSchema::for_test("index_a", BTreeAlgorithm::from(0)),
            IndexSchema::for_test("index_b", BTreeAlgorithm::from(1)),
        ];
        let schema = user_public_table(columns, indices, [], [], None, None);
        let table_id = datastore.create_table_mut_tx(&mut tx, schema)?;
        let columns_original = tx.get_schema(table_id).unwrap().columns.to_vec();
        let mut columns = columns_original.clone();
        commit(&datastore, tx)?;

        // Change the `b` column, adding a variant.
        let vars_ref = &mut columns[1].col_type.as_sum_mut().unwrap().variants;
        let mut vars = Vec::from(mem::take(vars_ref));
        vars.push(SumTypeVariant::new_named(AlgebraicType::U8, "bb"));
        *vars_ref = vars.into();

        // Change the columns in datastore and roll back.
        let mut tx = begin_mut_tx(&datastore);
        datastore.alter_table_row_type_mut_tx(&mut tx, table_id, columns.clone())?;
        assert_matches!(
            tx.pending_schema_changes(),
            [PendingSchemaChange::TableAlterRowType(tid, old_columns)]
                if *tid == table_id && old_columns == &columns_original
        );
        assert_eq!(tx.get_schema(table_id).unwrap().columns, columns.clone());
        let _ = datastore.rollback_mut_tx(tx);

        // Assert no change to the schema type and index keys.
        let mut tx = begin_mut_tx(&datastore);
        assert_eq!(tx.get_schema(table_id).unwrap().columns, columns_original);
        let index_key_types = |tx: &MutTxId| {
            tx.committed_state_write_lock
                .get_table(table_id)
                .unwrap()
                .indexes
                .values()
                .map(|i| i.key_type().clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(index_key_types(&tx), [AlgebraicType::U64, sum_original]);

        // Alter successfully this time and insert a row.
        datastore.alter_table_row_type_mut_tx(&mut tx, table_id, columns.clone())?;
        let expected_row_type = columns_to_row_type(&columns);
        let schema = tx.get_schema(table_id).unwrap();
        assert_eq!(schema.columns, columns);
        assert_eq!(schema.get_row_type(), &expected_row_type);
        let sum_val = SumValue::new(1, 42u8);
        let id = 24u64;
        let (_, row_ref) = insert(&datastore, &mut tx, table_id, &product![id, sum_val.clone()])?;
        assert_eq!(row_ref.row_layout(), &RowTypeLayout::from(expected_row_type));
        assert_eq!(
            index_key_types(&tx),
            [
                AlgebraicType::U64,
                AlgebraicType::sum([("ba", AlgebraicType::U16), ("bb", AlgebraicType::U8)])
            ]
        );
        let tx_data = commit(&datastore, tx)?;
        // Ensure the change has been persisted in the commitlog.
        let to_product = |col: &ColumnSchema| value_serialize(&StColumnRow::from(col.clone())).into_product().unwrap();
        let entry = tx_data.entry_for(ST_COLUMN_ID).unwrap();
        assert_eq!(&*entry.inserts, [to_product(&columns[1])].as_slice());
        assert_eq!(&*entry.deletes, [to_product(&columns_original[1])].as_slice());
        assert!(!entry.truncated, "table should not be truncated");

        // Check that we can successfully scan using the new schema type post commit.
        let tx = begin_tx(&datastore);
        let row_ref = datastore
            .iter_by_col_eq_tx(&tx, table_id, 1, &sum_val.into())?
            .next()
            .unwrap()
            .unwrap();
        assert_eq!(row_ref.read_col::<u64>(0).unwrap(), id);

        Ok(())
    }
    // TODO: Add the following tests
    // - Create a tx that inserts 2000 rows with an auto_inc column
    // - Create a tx that inserts 2000 rows with an auto_inc column and then rolls back

    #[test]
    fn test_add_columns_to_table() -> ResultTest<()> {
        let datastore = get_datastore()?;

        let mut tx = begin_mut_tx(&datastore);

        let initial_sum_type = AlgebraicType::sum([("ba", AlgebraicType::U16)]);
        let initial_columns = [
            ColumnSchema::for_test(0, "a", AlgebraicType::U64),
            ColumnSchema::for_test(1, "b", initial_sum_type.clone()),
        ];

        let initial_indices = [
            IndexSchema::for_test("index_a", BTreeAlgorithm::from(0)),
            IndexSchema::for_test("index_b", BTreeAlgorithm::from(1)),
        ];

        let sequence = SequenceRow {
            id: SequenceId::SENTINEL.into(),
            table: 0,
            col_pos: 0,
            name: "Foo_id_seq",
            start: 5,
        };

        let schema = user_public_table(
            initial_columns,
            initial_indices.clone(),
            [],
            map_array([sequence]),
            None,
            None,
        );

        let table_id = datastore.create_table_mut_tx(&mut tx, schema)?;

        let mut columns_original = tx.get_schema(table_id).unwrap().columns.to_vec();

        // Insert initial rows
        let initial_row = product![0u64, AlgebraicValue::sum(0, AlgebraicValue::U16(1))];
        insert(&datastore, &mut tx, table_id, &initial_row).unwrap();
        insert(&datastore, &mut tx, table_id, &initial_row).unwrap();
        commit(&datastore, tx)?;

        // Alter Table: Add Variant and Column
        //
        // Change the `b` column, adding a variant.
        let vars_ref = &mut columns_original[1].col_type.as_sum_mut().unwrap().variants;
        let mut vars = Vec::from(mem::take(vars_ref));
        vars.push(SumTypeVariant::new_named(AlgebraicType::U8, "bb"));
        *vars_ref = vars.into();
        // Add column `c`
        let mut new_columns = columns_original.clone();
        new_columns.push(ColumnSchema::for_test(2, "c", AlgebraicType::U8));
        let defaults = vec![AlgebraicValue::U8(42)];

        let mut tx = begin_mut_tx(&datastore);
        // insert a row in tx_state before adding column
        tx.insert_product_value(table_id, &initial_row).unwrap();
        // add column and then rollback
        let rollback_table_id =
            datastore.add_columns_to_table_mut_tx(&mut tx, table_id, new_columns.clone(), defaults.clone())?;
        let _ = tx.rollback();

        let old_rows = [
            product![5u64, AlgebraicValue::sum(0, 1u16.into())],
            product![6u64, AlgebraicValue::sum(0, 1u16.into())],
        ];

        let mut tx = begin_mut_tx(&datastore);
        // check rollback was successful
        let rows = tx
            .table_scan(table_id)
            .unwrap()
            .map(|row| row.unwrap().to_product_value())
            .collect::<Vec<_>>();
        assert_eq!(rows, old_rows, "Rows shouldn't be changed if rolledback");
        let table = tx.table_name(rollback_table_id);
        assert!(table.is_none(), "new table shouldn't be created if rolledback");

        // Add column and actually commit this time.
        tx.insert_product_value(table_id, &initial_row).unwrap();
        let new_table_id = datastore.add_columns_to_table_mut_tx(&mut tx, table_id, new_columns.clone(), defaults)?;

        let tx_data = commit(&datastore, tx)?;

        assert_ne!(
            new_table_id, table_id,
            "New table ID after migration should differ from old one"
        );

        //  Validate Commitlog Changes
        let entry = tx_data
            .entry_for(table_id)
            .expect("Expected delete log for original table");

        assert_eq!(
            &*entry.deletes, &old_rows,
            "Unexpected delete entries after altering the table"
        );

        // The rolled-back migration did not consume 7, so the committed migration uses it
        // after the two initial committed rows with IDs 5 and 6.
        let inserted_rows = [
            product![5u64, AlgebraicValue::sum(0, 1u16.into()), 42u8],
            product![6u64, AlgebraicValue::sum(0, 1u16.into()), 42u8],
            product![7u64, AlgebraicValue::sum(0, 1u16.into()), 42u8],
        ];

        let new_entry = tx_data
            .entry_for(new_table_id)
            .expect("Expected insert log for new table");

        assert_eq!(
            &*new_entry.inserts, &inserted_rows,
            "Unexpected insert entries after altering the table"
        );

        // Insert Rows into New Table
        let mut tx = begin_mut_tx(&datastore);

        let new_row = product![0u64, AlgebraicValue::sum(0, 1u16.into()), 0u8];
        tx.insert_product_value(new_table_id, &new_row).unwrap();
        commit(&datastore, tx)?;

        // test for auto_inc feields
        let tx = begin_mut_tx(&datastore);
        let rows = tx
            .table_scan(new_table_id)
            .unwrap()
            .map(|row| row.unwrap().to_product_value());

        let mut last_row_auto_inc = 0;
        for row in rows {
            let auto_inc_col = row.get_field(0, None)?;
            if let AlgebraicValue::U64(val) = auto_inc_col {
                assert!(val > &last_row_auto_inc, "Auto-increment value did not increase");
                last_row_auto_inc = *val;
            }
        }

        Ok(())
    }

    #[test]
    fn test_committed_and_rollback_metrics() -> ResultTest<()> {
        let datastore = get_datastore()?;

        let tx = begin_mut_tx(&datastore);
        let (_, _, metrics, _) = tx.commit()?;
        assert!(metrics.committed);

        let tx = begin_mut_tx(&datastore);
        let (_, metrics, _) = tx.rollback();
        assert!(!metrics.committed);
        Ok(())
    }

    /// Create an event table with the basic schema (id: u32, name: String, age: u32).
    pub(crate) fn setup_event_table() -> ResultTest<(Locking, MutTxId, TableId)> {
        let datastore = get_datastore()?;
        let mut tx = begin_mut_tx(&datastore);
        let mut schema = basic_table_schema_with_indices(basic_indices(), basic_constraints());
        schema.is_event = true;
        let table_id = datastore.create_table_mut_tx(&mut tx, schema)?;
        Ok((datastore, tx, table_id))
    }

    #[test]
    fn test_event_table_insert_delete_noop() -> ResultTest<()> {
        let (datastore, tx, table_id) = setup_event_table()?;
        // Commit the table-creation tx first.
        commit(&datastore, tx)?;

        let mut tx = begin_mut_tx(&datastore);
        let row = u32_str_u32(1, "Alice", 30);
        insert(&datastore, &mut tx, table_id, &row)?;
        datastore.delete_by_rel_mut_tx(&mut tx, table_id, [row]);

        let tx_data = commit(&datastore, tx)?;

        // Insert+delete in same tx should cancel out: no TxData entry for this table.
        assert!(
            tx_data.inserts_for_table(table_id).is_none(),
            "insert+delete should cancel: no inserts in TxData"
        );
        assert!(
            tx_data.deletes_for_table(table_id).is_none(),
            "insert+delete should cancel: no deletes in TxData"
        );

        // Committed state should be empty for event tables.
        let tx = begin_mut_tx(&datastore);
        assert_eq!(all_rows(&datastore, &tx, table_id).len(), 0);
        Ok(())
    }

    #[test]
    fn test_event_table_update_only_final_row() -> ResultTest<()> {
        let (datastore, tx, table_id) = setup_event_table()?;
        // Commit the table-creation tx first.
        commit(&datastore, tx)?;

        let mut tx = begin_mut_tx(&datastore);
        let row_v1 = u32_str_u32(1, "Alice", 30);
        insert(&datastore, &mut tx, table_id, &row_v1)?;

        // Update via the index on column 0 (id) — replaces the row with same PK.
        let idx = extract_index_id(&datastore, &tx, &basic_indices()[0])?;
        let row_v2 = u32_str_u32(1, "Alice", 31);
        update(&datastore, &mut tx, table_id, idx, &row_v2)?;

        let tx_data = commit(&datastore, tx)?;

        // The update replaces the original insert, so TxData should have only the final row.
        let inserts = tx_data.inserts_for_table(table_id).expect("should have inserts");
        assert_eq!(inserts.len(), 1, "update should leave exactly 1 insert");
        assert_eq!(inserts[0], row_v2);

        // Committed state should still be empty for event tables.
        let tx = begin_mut_tx(&datastore);
        assert_eq!(all_rows(&datastore, &tx, table_id).len(), 0);
        Ok(())
    }

    #[test]
    fn test_event_table_insert_records_txdata_not_committed_state() -> ResultTest<()> {
        let (datastore, tx, table_id) = setup_event_table()?;
        // Commit the table-creation tx first.
        commit(&datastore, tx)?;

        let mut tx = begin_mut_tx(&datastore);
        let row = u32_str_u32(1, "Bob", 25);
        insert(&datastore, &mut tx, table_id, &row)?;

        let tx_data = commit(&datastore, tx)?;

        // TxData should record the insert.
        let inserts = tx_data
            .inserts_for_table(table_id)
            .expect("event table insert should appear in TxData");
        assert_eq!(inserts.len(), 1);
        assert_eq!(inserts[0], row);

        // But committed state should be empty.
        let tx = begin_mut_tx(&datastore);
        assert_eq!(all_rows(&datastore, &tx, table_id).len(), 0);
        Ok(())
    }

    /// Inserting a duplicate primary key within the same transaction should fail for event tables.
    #[test]
    fn test_event_table_primary_key_enforced_within_tx() -> ResultTest<()> {
        let datastore = get_datastore()?;
        let mut tx = begin_mut_tx(&datastore);
        let mut schema = basic_table_schema_with_indices(basic_indices(), basic_constraints());
        schema.is_event = true;
        schema.primary_key = Some(0.into()); // PK on column 0 (id)
        let table_id = datastore.create_table_mut_tx(&mut tx, schema)?;
        commit(&datastore, tx)?;

        let mut tx = begin_mut_tx(&datastore);
        let row1 = u32_str_u32(1, "Alice", 30);
        insert(&datastore, &mut tx, table_id, &row1)?;

        // Duplicate PK in same TX should error (unique constraint on col 0).
        let row2 = u32_str_u32(1, "Bob", 25);
        let result = insert(&datastore, &mut tx, table_id, &row2);
        assert!(result.is_err(), "duplicate PK in same TX should be rejected");
        Ok(())
    }

    /// Inserting a duplicate unique column value within the same transaction should fail for event tables.
    #[test]
    fn test_event_table_unique_constraint_within_tx() -> ResultTest<()> {
        let (datastore, tx, table_id) = setup_event_table()?;
        commit(&datastore, tx)?;

        let mut tx = begin_mut_tx(&datastore);
        let row1 = u32_str_u32(1, "Alice", 30);
        insert(&datastore, &mut tx, table_id, &row1)?;

        // Duplicate unique name in same TX should error (unique constraint on col 1).
        let row2 = u32_str_u32(2, "Alice", 25);
        let result = insert(&datastore, &mut tx, table_id, &row2);
        assert!(result.is_err(), "duplicate unique column in same TX should be rejected");
        Ok(())
    }

    /// Btree index lookups should work within a transaction for event tables.
    /// We verify this indirectly: if the index works, an update via that index succeeds.
    #[test]
    fn test_event_table_index_lookup_within_tx() -> ResultTest<()> {
        let (datastore, tx, table_id) = setup_event_table()?;
        commit(&datastore, tx)?;

        let mut tx = begin_mut_tx(&datastore);
        let row1 = u32_str_u32(1, "Alice", 30);
        let row2 = u32_str_u32(2, "Bob", 25);
        insert(&datastore, &mut tx, table_id, &row1)?;
        insert(&datastore, &mut tx, table_id, &row2)?;

        // Update via the btree index on column 0 (id) — this exercises index lookup.
        let idx = extract_index_id(&datastore, &tx, &basic_indices()[0])?;
        let row1_updated = u32_str_u32(1, "Alice", 31);
        update(&datastore, &mut tx, table_id, idx, &row1_updated)?;

        // Verify both rows are visible in the tx.
        let rows = all_rows(&datastore, &tx, table_id);
        assert_eq!(rows.len(), 2, "should have 2 rows after insert+update");
        assert!(rows.contains(&row1_updated), "updated row should be present");
        assert!(rows.contains(&row2), "other row should be present");
        Ok(())
    }

    /// Auto-increment should generate distinct values within a single transaction for event tables.
    #[test]
    fn test_event_table_auto_inc_within_tx() -> ResultTest<()> {
        let (datastore, tx, table_id) = setup_event_table()?;
        commit(&datastore, tx)?;

        let mut tx = begin_mut_tx(&datastore);
        // Insert with id=0 to trigger auto_inc on column 0.
        let row1 = u32_str_u32(0, "Alice", 30);
        let (gen1, _) = insert(&datastore, &mut tx, table_id, &row1)?;
        let row2 = u32_str_u32(0, "Bob", 25);
        let (gen2, _) = insert(&datastore, &mut tx, table_id, &row2)?;

        // Both auto-incremented ids should be distinct.
        assert_ne!(gen1, gen2, "auto_inc should produce distinct values within the same TX");
        Ok(())
    }

    /// Constraints on event tables should reset across transactions (no committed state carryover).
    #[test]
    fn test_event_table_constraints_reset_across_txs() -> ResultTest<()> {
        let (datastore, tx, table_id) = setup_event_table()?;
        commit(&datastore, tx)?;

        // TX1: insert row with id=1.
        let mut tx1 = begin_mut_tx(&datastore);
        let row = u32_str_u32(1, "Alice", 30);
        insert(&datastore, &mut tx1, table_id, &row)?;
        commit(&datastore, tx1)?;

        // TX2: insert row with same id=1 — should succeed because event tables
        // don't carry committed state.
        let mut tx2 = begin_mut_tx(&datastore);
        let row = u32_str_u32(1, "Bob", 25);
        let result = insert(&datastore, &mut tx2, table_id, &row);
        assert!(
            result.is_ok(),
            "same PK in a new TX should succeed for event tables (no committed state)"
        );
        Ok(())
    }

    /// Creates a table with a non-unique btree index on `cols` but no constraints.
    fn table_with_non_unique_index(cols: impl Into<ColList>) -> TableSchema {
        let indices = vec![IndexSchema::for_test(
            "Foo_idx_btree",
            BTreeAlgorithm { columns: cols.into() },
        )];
        basic_table_schema_with_indices(indices, Vec::<ConstraintSchema>::new())
    }

    #[test]
    fn test_create_constraint_makes_index_unique() -> ResultTest<()> {
        let datastore = get_datastore()?;

        // TX1: create table with non-unique index on col 0.
        let mut tx = begin_mut_tx(&datastore);
        let schema = table_with_non_unique_index(0u16);
        let table_id = datastore.create_table_mut_tx(&mut tx, schema)?;
        commit(&datastore, tx)?;

        // TX2: insert unique rows and commit.
        let mut tx = begin_mut_tx(&datastore);
        insert(&datastore, &mut tx, table_id, &u32_str_u32(1, "Alice", 30))?;
        insert(&datastore, &mut tx, table_id, &u32_str_u32(2, "Bob", 25))?;
        commit(&datastore, tx)?;

        // TX3: add unique constraint — should succeed since data is unique.
        let mut tx = begin_mut_tx(&datastore);
        let mut constraint = ConstraintSchema::unique_for_test("Foo_id_unique", 0u16);
        constraint.table_id = table_id;
        datastore.create_constraint_mut_tx(&mut tx, constraint)?;

        // Inserting a duplicate should now fail (index is unique).
        let dup_result = insert(&datastore, &mut tx, table_id, &u32_str_u32(1, "Charlie", 20));
        assert!(
            dup_result.is_err(),
            "duplicate insert should fail after adding unique constraint"
        );
        commit(&datastore, tx)?;

        Ok(())
    }

    #[test]
    fn test_create_constraint_rollback_restores_non_unique() -> ResultTest<()> {
        let datastore = get_datastore()?;

        // TX1: create table with non-unique index on col 0.
        let mut tx = begin_mut_tx(&datastore);
        let schema = table_with_non_unique_index(0u16);
        let table_id = datastore.create_table_mut_tx(&mut tx, schema)?;
        commit(&datastore, tx)?;

        // TX2: insert unique rows and commit.
        let mut tx = begin_mut_tx(&datastore);
        insert(&datastore, &mut tx, table_id, &u32_str_u32(1, "Alice", 30))?;
        insert(&datastore, &mut tx, table_id, &u32_str_u32(2, "Bob", 25))?;
        commit(&datastore, tx)?;

        // TX3: add unique constraint, then rollback.
        let mut tx = begin_mut_tx(&datastore);
        let mut constraint = ConstraintSchema::unique_for_test("Foo_id_unique", 0u16);
        constraint.table_id = table_id;
        datastore.create_constraint_mut_tx(&mut tx, constraint)?;
        let _ = datastore.rollback_mut_tx(tx);

        // TX4: after rollback, duplicates should be allowed again.
        let mut tx = begin_mut_tx(&datastore);
        let result = insert(&datastore, &mut tx, table_id, &u32_str_u32(1, "Charlie", 20));
        assert!(
            result.is_ok(),
            "duplicate insert should succeed after rollback of unique constraint"
        );
        Ok(())
    }

    #[test]
    fn test_undo_preserves_existing_index_uniqueness() -> ResultTest<()> {
        let (datastore, mut tx, table_id) = setup_table_with_indices(
            vec![IndexSchema::for_test("unique_index", BTreeAlgorithm::from(0))],
            vec![ConstraintSchema::unique_for_test("original_constraint", 0u16)],
        )?;
        insert(&datastore, &mut tx, table_id, &u32_str_u32(1, "original", 30))?;
        commit(&datastore, tx)?;

        let mut tx = begin_mut_tx(&datastore);
        let index_id = tx.index_id_from_name("unique_index")?.unwrap();
        let constraints_before = tx.committed_state_write_lock.tables[&table_id]
            .get_schema()
            .constraints
            .clone();
        let mut constraint = ConstraintSchema::unique_for_test("additional_constraint", 0u16);
        constraint.table_id = table_id;
        datastore.create_constraint_mut_tx(&mut tx, constraint)?;
        let _ = datastore.rollback_mut_tx(tx);

        // The original committed constraint and its enforcement must survive
        // rolling back another constraint on the same columns.
        let mut tx = begin_mut_tx(&datastore);
        let table = &tx.committed_state_write_lock.tables[&table_id];
        assert_eq!(table.get_schema().constraints, constraints_before);
        assert!(table.get_index_by_id(index_id).unwrap().is_unique());
        assert!(matches!(
            insert(&datastore, &mut tx, table_id, &u32_str_u32(1, "conflicting", 31)),
            Err(DatastoreError::Index(IndexError::UniqueConstraintViolation(_)))
        ));
        let _ = datastore.rollback_mut_tx(tx);
        Ok(())
    }

    #[test]
    fn test_create_constraint_fails_with_duplicates() -> ResultTest<()> {
        let datastore = get_datastore()?;

        // TX1: create table with non-unique index on col 0.
        let mut tx = begin_mut_tx(&datastore);
        let schema = table_with_non_unique_index(0u16);
        let table_id = datastore.create_table_mut_tx(&mut tx, schema)?;
        commit(&datastore, tx)?;

        // TX2: insert duplicate rows and commit.
        let mut tx = begin_mut_tx(&datastore);
        insert(&datastore, &mut tx, table_id, &u32_str_u32(1, "Alice", 30))?;
        insert(&datastore, &mut tx, table_id, &u32_str_u32(1, "Bob", 25))?; // duplicate id=1
        commit(&datastore, tx)?;

        // TX3: try to add unique constraint — should fail.
        let mut tx = begin_mut_tx(&datastore);
        let mut constraint = ConstraintSchema::unique_for_test("Foo_id_unique", 0u16);
        constraint.table_id = table_id;
        let result = datastore.create_constraint_mut_tx(&mut tx, constraint);
        assert!(result.is_err(), "create_constraint should fail when duplicates exist");

        Ok(())
    }

    #[test]
    fn test_create_constraint_multi_col() -> ResultTest<()> {
        let datastore = get_datastore()?;

        // TX1: create table with non-unique multi-column index on (col 0, col 2).
        let mut tx = begin_mut_tx(&datastore);
        let schema = table_with_non_unique_index(col_list![0, 2]);
        let table_id = datastore.create_table_mut_tx(&mut tx, schema)?;
        commit(&datastore, tx)?;

        // TX2: insert rows unique on (id, age) and commit.
        let mut tx = begin_mut_tx(&datastore);
        insert(&datastore, &mut tx, table_id, &u32_str_u32(1, "Alice", 30))?;
        insert(&datastore, &mut tx, table_id, &u32_str_u32(1, "Bob", 25))?; // same id, different age
        commit(&datastore, tx)?;

        // TX3: add unique constraint on (col 0, col 2) — should succeed.
        let mut tx = begin_mut_tx(&datastore);
        let mut constraint = ConstraintSchema::unique_for_test("Foo_id_age_unique", ColSet::from(col_list![0, 2]));
        constraint.table_id = table_id;
        datastore.create_constraint_mut_tx(&mut tx, constraint)?;
        commit(&datastore, tx)?;

        Ok(())
    }

    #[test]
    fn test_drop_constraint_makes_index_non_unique() -> ResultTest<()> {
        let datastore = get_datastore()?;

        // TX1: create table with unique constraint.
        let mut tx = begin_mut_tx(&datastore);
        let schema = basic_table_schema_with_indices(basic_indices(), basic_constraints());
        let table_id = datastore.create_table_mut_tx(&mut tx, schema)?;
        commit(&datastore, tx)?;

        // TX2: insert a row.
        let mut tx = begin_mut_tx(&datastore);
        insert(&datastore, &mut tx, table_id, &u32_str_u32(1, "Alice", 30))?;
        commit(&datastore, tx)?;

        // TX3: drop the unique constraint on col 0.
        let mut tx = begin_mut_tx(&datastore);
        let constraint_id = tx
            .constraint_id_from_name("Foo_id_key")?
            .expect("constraint should exist");
        datastore.drop_constraint_mut_tx(&mut tx, constraint_id)?;

        // Inserting a duplicate on col 0 should now succeed.
        let result = insert(&datastore, &mut tx, table_id, &u32_str_u32(1, "Bob", 25));
        assert!(
            result.is_ok(),
            "duplicate insert should succeed after dropping unique constraint"
        );
        commit(&datastore, tx)?;

        Ok(())
    }

    #[test]
    fn test_drop_constraint_blob_fault_restores_indices_and_schema() -> ResultTest<()> {
        // Bootstrap and commit with enough memory for all data. We only apply
        // memory pressure later, so setup cannot accidentally trigger the error.
        const HARD_LIMIT_BYTES: u64 = 16 * 1024 * 1024;
        let budget = ByteBudget::new(ByteBudgetConfig {
            tier: CacheTier::Memory,
            low_water_bytes: 0,
            soft_limit_bytes: HARD_LIMIT_BYTES,
            hard_limit_bytes: HARD_LIMIT_BYTES,
        })?;
        let mut config = TieredStorageConfig::new_for_test();
        config.resident_budget = budget.clone();
        let datastore = Locking::bootstrap(Identity::ZERO, config)?;

        // Two backing indices exercise undo of an earlier successful pair as
        // well as the pair whose committed-table pointer-map rebuild fails.
        let mut tx = begin_mut_tx(&datastore);

        let indices = vec![
            IndexSchema::for_test("Foo_id_first", BTreeAlgorithm::from(0)),
            IndexSchema::for_test("Foo_id_second", BTreeAlgorithm::from(0)),
        ];
        let constraints = vec![ConstraintSchema::unique_for_test("Foo_id_key", 0u16)];
        let schema = basic_table_schema_with_indices(indices, constraints);
        let table_id = datastore.create_table_mut_tx(&mut tx, schema)?;

        let large = "x".repeat(1024 * 1024);
        insert(&datastore, &mut tx, table_id, &u32_str_u32(1, &large, 30))?;
        commit(&datastore, tx)?;

        let mut tx = begin_mut_tx(&datastore);
        insert(&datastore, &mut tx, table_id, &u32_str_u32(2, "Bob", 25))?;
        let constraint_id = tx.constraint_id_from_name("Foo_id_key")?.unwrap();
        let schema_before = tx.committed_state_write_lock.tables[&table_id].get_schema().clone();

        // Keep room for system-table pages, but not for the evicted 1 MiB blob.
        // The tx table can build its pointer map; the committed table cannot.
        tx.committed_state_write_lock.storage.blobs().evict(0)?;
        assert_eq!(tx.committed_state_write_lock.storage.resident_bytes_used_by_blobs(), 0);
        let reservation = budget.acquire(HARD_LIMIT_BYTES - budget.usage().accounted_bytes - 256 * 1024)?;
        // The first index becomes non-unique on both tables without a scan:
        // another unique index remains. For the second index, the tx rebuild
        // succeeds, then the committed rebuild tries to fault the large blob.
        let error = datastore.drop_constraint_mut_tx(&mut tx, constraint_id).unwrap_err();
        assert!(matches!(
            error,
            crate::error::DatastoreError::TableStorage(spacetimedb_table::table::TableError::Blob(error))
                if matches!(*error, BlobError::MemoryLimitExceeded(_))
        ));

        // Even before transaction rollback, every changed index and the shared
        // schema must be restored. No ConstraintRemoved was recorded on failure.
        for table in [
            &tx.committed_state_write_lock.tables[&table_id],
            &tx.tx_state.insert_tables[&table_id],
        ] {
            assert_eq!(table.get_indexes_by_cols(&col(0)).len(), 2);
            assert!(table
                .get_indexes_by_cols(&col(0))
                .iter()
                .all(|(_, index)| index.is_unique()));
            assert!(!table.has_pointer_map());
            assert_eq!(table.get_schema(), &schema_before);
        }
        drop(reservation);
        let _ = datastore.rollback_mut_tx(tx);

        // Rollback must also restore the system-table constraint row deleted
        // before the failed index changes. Check both metadata and enforcement
        // from a fresh transaction, after the memory pressure has been removed.
        let mut tx = begin_mut_tx(&datastore);
        assert_eq!(
            tx.committed_state_write_lock.tables[&table_id].get_schema(),
            &schema_before
        );
        assert_eq!(tx.constraint_id_from_name("Foo_id_key")?, Some(constraint_id));
        assert!(insert(&datastore, &mut tx, table_id, &u32_str_u32(1, "Duplicate", 20)).is_err());
        let _ = datastore.rollback_mut_tx(tx);
        Ok(())
    }

    #[test]
    fn test_create_constraint_blob_fault_reverts_uniqueness_before_reporting_conflict() -> ResultTest<()> {
        // Bootstrap and commit with enough memory for all data. We only apply
        // memory pressure later, so setup cannot accidentally trigger the error.
        const HARD_LIMIT_BYTES: u64 = 16 * 1024 * 1024;
        let budget = ByteBudget::new(ByteBudgetConfig {
            tier: CacheTier::Memory,
            low_water_bytes: 0,
            soft_limit_bytes: HARD_LIMIT_BYTES,
            hard_limit_bytes: HARD_LIMIT_BYTES,
        })?;
        let mut config = TieredStorageConfig::new_for_test();
        config.resident_budget = budget.clone();
        let datastore = Locking::bootstrap(Identity::ZERO, config)?;

        let mut tx = begin_mut_tx(&datastore);
        let schema = table_with_non_unique_index(0u16);
        let table_id = datastore.create_table_mut_tx(&mut tx, schema)?;
        let large = "x".repeat(1024 * 1024);
        insert(&datastore, &mut tx, table_id, &u32_str_u32(1, &large, 30))?;
        commit(&datastore, tx)?;

        let mut tx = begin_mut_tx(&datastore);
        // Insert a conflicting row, so making the index unique on each of the
        // tx and committed state tables succeeds individually without reading
        // the blob. The conflict is found only by `Index::can_merge`.
        insert(&datastore, &mut tx, table_id, &u32_str_u32(1, "Bob", 25))?;
        // Leave enough room to insert constraint metadata into system tables,
        // but too little to fault the committed row's 1MiB string back in.
        tx.committed_state_write_lock.storage.blobs().evict(0)?;
        assert_eq!(tx.committed_state_write_lock.storage.resident_bytes_used_by_blobs(), 0);
        let reservation = budget.acquire(HARD_LIMIT_BYTES - budget.usage().accounted_bytes - 256 * 1024)?;

        let mut constraint = ConstraintSchema::unique_for_test("Foo_id_unique", 0u16);
        constraint.table_id = table_id;
        let error = datastore.create_constraint_mut_tx(&mut tx, constraint).unwrap_err();
        // Formatting the merge-conflict error obtains a `RowRef`, which faults
        // all of the row's blobs. Assert that we hit exactly this case.
        // TODO(disk-tables): Don't display the entire column list?
        assert!(matches!(
            error,
            DatastoreError::TableStorage(spacetimedb_table::table::TableError::Blob(error))
                if matches!(*error, BlobError::MemoryLimitExceeded(_))
        ));

        // The fallible diagnostic must not bypass undo on either table.
        // This must happen before transaction rollback!
        for table in [
            &tx.committed_state_write_lock.tables[&table_id],
            &tx.tx_state.insert_tables[&table_id],
        ] {
            assert!(!table.has_unique_index());
            assert!(table.has_pointer_map());
        }
        drop(reservation);
        let _ = datastore.rollback_mut_tx(tx);

        // Rollback must discard the newly inserted constraint metadata too.
        // A fresh transaction must still permit different rows with the same key.
        let mut tx = begin_mut_tx(&datastore);
        assert!(tx.constraint_id_from_name("Foo_id_unique")?.is_none());
        insert(&datastore, &mut tx, table_id, &u32_str_u32(1, "Duplicate", 20))?;
        let _ = datastore.rollback_mut_tx(tx);
        Ok(())
    }

    #[test]
    fn test_drop_constraint_rollback_keeps_unique() -> ResultTest<()> {
        let datastore = get_datastore()?;

        // TX1: create table with unique constraint.
        let mut tx = begin_mut_tx(&datastore);
        let schema = basic_table_schema_with_indices(basic_indices(), basic_constraints());
        let table_id = datastore.create_table_mut_tx(&mut tx, schema)?;
        commit(&datastore, tx)?;

        // TX2: insert a row.
        let mut tx = begin_mut_tx(&datastore);
        insert(&datastore, &mut tx, table_id, &u32_str_u32(1, "Alice", 30))?;
        commit(&datastore, tx)?;

        // TX3: drop constraint, then rollback.
        let mut tx = begin_mut_tx(&datastore);
        let constraint_id = tx
            .constraint_id_from_name("Foo_id_key")?
            .expect("constraint should exist");
        datastore.drop_constraint_mut_tx(&mut tx, constraint_id)?;
        let _ = datastore.rollback_mut_tx(tx);

        // TX4: after rollback, constraint should be back — duplicates should fail.
        let mut tx = begin_mut_tx(&datastore);
        let dup_result = insert(&datastore, &mut tx, table_id, &u32_str_u32(1, "Bob", 25));
        assert!(
            dup_result.is_err(),
            "duplicate insert should fail after rollback of drop constraint"
        );
        Ok(())
    }

    #[test]
    fn test_create_constraint_merge_error_reverts_uniqueness() -> ResultTest<()> {
        let datastore = get_datastore()?;

        // TX1: create table with non-unique index on col 0.
        let mut tx = begin_mut_tx(&datastore);
        let schema = table_with_non_unique_index(0u16);
        let table_id = datastore.create_table_mut_tx(&mut tx, schema)?;
        commit(&datastore, tx)?;

        // TX2: insert a row into committed state.
        let mut tx = begin_mut_tx(&datastore);
        insert(&datastore, &mut tx, table_id, &u32_str_u32(1, "Alice", 30))?;
        commit(&datastore, tx)?;

        // TX3: insert a conflicting row in the tx state, then try adding a unique constraint.
        // The committed table has id=1 and the tx state also has id=1.
        // The committed index check passes (no duplicates within committed data alone),
        // but `can_merge` should fail because tx + committed have the same key.
        let mut tx = begin_mut_tx(&datastore);
        insert(&datastore, &mut tx, table_id, &u32_str_u32(1, "Bob", 25))?;
        let mut constraint = ConstraintSchema::unique_for_test("Foo_id_unique", 0u16);
        constraint.table_id = table_id;
        let result = datastore.create_constraint_mut_tx(&mut tx, constraint);
        assert!(
            result.is_err(),
            "create_constraint should fail when tx state conflicts with committed state"
        );

        // Before rolling back, verify the merge-error revert path already restored the
        // index to non-unique within the still-open failing tx: a further duplicate
        // insert on the same key must succeed.
        let pre_rollback_dup = insert(&datastore, &mut tx, table_id, &u32_str_u32(1, "Dave", 19));
        assert!(
            pre_rollback_dup.is_ok(),
            "index must be non-unique inside the failing tx: the merge-error path should revert `make_unique` before returning",
        );

        // Rollback and verify the index is still non-unique.
        let _ = datastore.rollback_mut_tx(tx);
        let mut tx = begin_mut_tx(&datastore);
        let dup_result = insert(&datastore, &mut tx, table_id, &u32_str_u32(1, "Charlie", 20));
        assert!(
            dup_result.is_ok(),
            "index should be non-unique after merge-error rollback: duplicates must be allowed"
        );
        Ok(())
    }

    #[test]
    fn test_drop_constraint_rollback_restores_pointer_map_invariant() -> ResultTest<()> {
        // Invariant (table.rs): a table holds a pointer map iff it has no unique index.
        //
        // Forward `drop_constraint` on a table with EXACTLY ONE unique constraint makes
        // the backing index non-unique and rebuilds the pointer map (because no unique
        // index remains to enforce set semantics). On rollback we must (a) restore the
        // index to unique AND (b) drop the rebuilt pointer map — otherwise the table
        // ends up with BOTH a unique index AND a pointer map, breaking the invariant.
        //
        // The schema must have exactly one unique constraint, otherwise the forward
        // path's `!has_unique_index()` check short-circuits the rebuild and the test
        // would pass trivially on broken code.
        let datastore = get_datastore()?;

        // TX1: create table with a single unique constraint on col 0.
        let mut tx = begin_mut_tx(&datastore);
        let indices = vec![IndexSchema::for_test("Foo_id_idx_btree", BTreeAlgorithm::from(0))];
        let constraints = vec![ConstraintSchema::unique_for_test("Foo_id_key", 0u16)];
        let schema = basic_table_schema_with_indices(indices, constraints);
        let table_id = datastore.create_table_mut_tx(&mut tx, schema)?;
        commit(&datastore, tx)?;

        // Baseline: with a unique index in place there should be no pointer map.
        {
            let committed = datastore.committed_state.read();
            let table = committed.tables.get(&table_id).expect("table should exist");
            assert!(table.has_unique_index(), "baseline: table should have a unique index");
            assert!(
                !table.has_pointer_map(),
                "baseline: a unique index subsumes the pointer map",
            );
        }

        // TX2: drop the only unique constraint, then rollback. Forward drop rebuilds the
        // pointer map; rollback must drop it.
        let mut tx = begin_mut_tx(&datastore);
        let constraint_id = tx
            .constraint_id_from_name("Foo_id_key")?
            .expect("constraint should exist");
        datastore.drop_constraint_mut_tx(&mut tx, constraint_id)?;
        let _ = datastore.rollback_mut_tx(tx);

        // After rollback: the unique index must be restored AND the pointer map that the
        // forward path rebuilt must be discarded.
        let committed = datastore.committed_state.read();
        let table = committed.tables.get(&table_id).expect("table should exist");
        assert!(
            table.has_unique_index(),
            "rollback of drop_constraint must restore the unique index",
        );
        assert!(
            !table.has_pointer_map(),
            "rollback must discard the pointer map rebuilt by forward drop_constraint — having both a unique index and a pointer map breaks the table invariant",
        );
        Ok(())
    }

    #[test]
    fn test_create_constraint_is_idempotent_and_does_not_clobber_pending_changes() -> ResultTest<()> {
        // `create_st_constraint` short-circuits when the exact `st_constraint` row already
        // exists in the tx insert table (`RowRefInsertion::Existed`), and in that case does
        // NOT push a `PendingSchemaChange`. Previously `create_constraint` would then
        // blindly overwrite `pending_schema_changes.last_mut()`, clobbering whichever
        // unrelated change happened to be at the end of the list.
        //
        // This test drives that exact scenario: run `create_constraint` once on a fresh
        // schema, inject an unrelated marker `PendingSchemaChange` at the end of the tx
        // pending list, then call `create_constraint` again with a byte-identical
        // `ConstraintSchema` (same constraint_id). The second call must hit the Existed
        // path and leave the marker untouched.
        use super::super::tx_state::PendingSchemaChange;

        let datastore = get_datastore()?;

        // TX1: create table with a non-unique index on col 0.
        let mut tx = begin_mut_tx(&datastore);
        let schema = table_with_non_unique_index(0u16);
        let table_id = datastore.create_table_mut_tx(&mut tx, schema)?;
        commit(&datastore, tx)?;

        // TX2: first call — adds the constraint, makes the index unique.
        let mut tx = begin_mut_tx(&datastore);
        let mut constraint_a = ConstraintSchema::unique_for_test("Foo_id_unique", 0u16);
        constraint_a.table_id = table_id;
        let constraint_id = datastore.create_constraint_mut_tx(&mut tx, constraint_a)?;

        // Inject an unrelated marker at the end of the pending-changes list.
        // If `create_constraint` clobbers `last_mut()` on the Existed path, this marker
        // gets overwritten with a ConstraintAdded; otherwise it stays a TableAdded.
        tx.tx_state
            .pending_schema_changes
            .push(PendingSchemaChange::TableAdded(TableId::SENTINEL));
        let expected_len = tx.tx_state.pending_schema_changes.len();

        // Second call — identical ConstraintSchema with the now-known constraint_id.
        // The row bytes match the one just inserted, so `create_st_constraint` takes the
        // `RowRefInsertion::Existed` short-circuit and pushes nothing.
        let mut constraint_b = ConstraintSchema::unique_for_test("Foo_id_unique", 0u16);
        constraint_b.table_id = table_id;
        constraint_b.constraint_id = constraint_id;
        let returned_id = datastore.create_constraint_mut_tx(&mut tx, constraint_b)?;
        assert_eq!(
            returned_id, constraint_id,
            "idempotent re-add must return the existing constraint id",
        );

        // Length unchanged (no new push), and — critically — the marker is still the last
        // element (not clobbered into a ConstraintAdded).
        assert_eq!(
            tx.tx_state.pending_schema_changes.len(),
            expected_len,
            "Existed path must not push a new pending schema change",
        );
        assert_matches!(
            tx.tx_state.pending_schema_changes.last(),
            Some(PendingSchemaChange::TableAdded(id)) if *id == TableId::SENTINEL,
            "Existed path must not overwrite an unrelated trailing pending schema change",
        );
        Ok(())
    }

    #[test]
    fn test_create_constraint_fails_without_backing_index() -> ResultTest<()> {
        let datastore = get_datastore()?;

        // TX1: create table with ZERO indices.
        let mut tx = begin_mut_tx(&datastore);
        let schema = basic_table_schema_with_indices(Vec::<IndexSchema>::new(), Vec::<ConstraintSchema>::new());
        let table_id = datastore.create_table_mut_tx(&mut tx, schema)?;
        commit(&datastore, tx)?;

        // TX2: try to add a unique constraint on col 0 — no backing index exists.
        let mut tx = begin_mut_tx(&datastore);
        let mut constraint = ConstraintSchema::unique_for_test("Foo_id_unique", 0u16);
        constraint.table_id = table_id;
        let result = datastore.create_constraint_mut_tx(&mut tx, constraint);
        assert!(
            result.is_err(),
            "create_constraint must fail when no backing index covers the constrained columns"
        );
        let err_msg = format!("{:#}", result.unwrap_err());
        assert!(
            err_msg.contains("requires at least one backing index"),
            "error message should mention the missing backing index, got: {err_msg}",
        );

        // Verify no orphan st_constraint row was persisted: `constraint_id_from_name`
        // must return `None` because pre-validation fired before `create_st_constraint`.
        let orphan = tx.constraint_id_from_name("Foo_id_unique")?;
        assert!(
            orphan.is_none(),
            "pre-validation must run before create_st_constraint; no st_constraint row may be written on failure",
        );
        Ok(())
    }

    #[test]
    fn test_drop_index_blob_fault_restores_transaction_index() -> ResultTest<()> {
        use spacetimedb_table::tiered::{BlobError, ByteBudget, ByteBudgetConfig};

        // drop_index updates two Table instances for the same logical table.
        // Force the first removal (tx state) to succeed and the second removal
        // (committed state) to fail; the first removal must then be undone.
        // Bootstrap with ample memory and introduce pressure only after setup.
        const HARD_LIMIT_BYTES: u64 = 16 * 1024 * 1024;
        let budget = ByteBudget::new(ByteBudgetConfig {
            tier: CacheTier::Memory,
            low_water_bytes: 0,
            soft_limit_bytes: HARD_LIMIT_BYTES,
            hard_limit_bytes: HARD_LIMIT_BYTES,
        })?;
        let mut config = TieredStorageConfig::new_for_test();
        config.resident_budget = budget.clone();
        let datastore = Locking::bootstrap(Identity::ZERO, config)?;
        let mut tx = begin_mut_tx(&datastore);

        let schema = basic_table_schema_with_indices(
            vec![IndexSchema::for_test("Foo_id_idx", BTreeAlgorithm::from(0))],
            vec![ConstraintSchema::unique_for_test("Foo_id_key", 0u16)],
        );

        let table_id = datastore.create_table_mut_tx(&mut tx, schema)?;
        // This is the only unique index. Removing it requires a pointer map,
        // which hashes whole rows and therefore reads this large string even
        // though the index itself only covers the integer ID column.
        insert(
            &datastore,
            &mut tx,
            table_id,
            &u32_str_u32(1, &"x".repeat(1024 * 1024), 30),
        )?;
        commit(&datastore, tx)?;

        let mut tx = begin_mut_tx(&datastore);
        // The tx table's row has no external blob, so its pointer-map rebuild
        // can finish under the budget that will block the committed rebuild.
        insert(&datastore, &mut tx, table_id, &u32_str_u32(2, "Bob", 25))?;
        let index_id = tx.index_id_from_name("Foo_id_idx")?.unwrap();
        let schema_before = tx.committed_state_write_lock.tables[&table_id].get_schema().clone();
        // Removing the last unique index builds a pointer map. This succeeds
        // for the small tx row, but faults the committed row's evicted blob.
        tx.committed_state_write_lock.storage.blobs().evict(0)?;
        assert_eq!(tx.committed_state_write_lock.storage.resident_bytes_used_by_blobs(), 0);
        // Leave 256 KiB for page work, but not enough for the evicted 1 MiB
        // blob. Match that specific error to rule out an earlier failure.
        let reservation = budget.acquire(HARD_LIMIT_BYTES - budget.usage().accounted_bytes - 256 * 1024)?;
        let error = tx.drop_index(index_id).unwrap_err();
        assert!(matches!(error,
            crate::error::DatastoreError::TableStorage(spacetimedb_table::table::TableError::Blob(error))
            if matches!(*error, BlobError::MemoryLimitExceeded(_))));

        // Check before rollback: it discards the tx table and would conceal an
        // index left missing there after committed-table removal failed.
        // Both schemas still describe the index, so both physical indices must
        // exist too, with no replacement pointer map alongside a unique index.
        for table in [
            &tx.committed_state_write_lock.tables[&table_id],
            &tx.tx_state.insert_tables[&table_id],
        ] {
            assert!(table.get_index_by_id(index_id).unwrap().is_unique());
            assert!(!table.has_pointer_map());
            assert_eq!(table.get_schema(), &schema_before);
        }
        drop(reservation);
        // The failed drop must not disable uniqueness for subsequent tx inserts.
        assert!(insert(&datastore, &mut tx, table_id, &u32_str_u32(2, "Duplicate", 20)).is_err());
        let _ = datastore.rollback_mut_tx(tx);
        // Rollback must also undo the earlier st_index metadata deletion.
        let tx = begin_mut_tx(&datastore);
        assert_eq!(tx.index_id_from_name("Foo_id_idx")?, Some(index_id));
        let _ = datastore.rollback_mut_tx(tx);
        Ok(())
    }

    #[test]
    fn test_update_blob_fault_removes_unconfirmed_row() -> ResultTest<()> {
        // Create an empty committed table, then keep the old row tx-local.
        // A failed update must preserve that row without leaving an uncounted
        // replacement that could later be scanned and committed.
        const HARD_LIMIT_BYTES: u64 = 16 * 1024 * 1024;
        let budget = ByteBudget::new(ByteBudgetConfig {
            tier: CacheTier::Memory,
            low_water_bytes: 0,
            soft_limit_bytes: HARD_LIMIT_BYTES,
            hard_limit_bytes: HARD_LIMIT_BYTES,
        })?;
        let mut config = TieredStorageConfig::new_for_test();
        config.resident_budget = budget.clone();
        let datastore = Locking::bootstrap(Identity::ZERO, config)?;
        let mut tx = begin_mut_tx(&datastore);
        let schema = basic_table_schema_with_indices(
            vec![IndexSchema::for_test("Foo_id_idx", BTreeAlgorithm::from(0))],
            vec![ConstraintSchema::unique_for_test("Foo_id_key", 0u16)],
        );
        let table_id = datastore.create_table_mut_tx(&mut tx, schema)?;
        commit(&datastore, tx)?;
        let mut tx = begin_mut_tx(&datastore);
        let old = u32_str_u32(1, &"x".repeat(1024 * 1024), 30);
        let old_pointer = insert(&datastore, &mut tx, table_id, &old)?.1.pointer();
        let index_id = tx.index_id_from_name("Foo_id_idx")?.unwrap();

        // The replacement is entirely inline, so serialization and looking up
        // its integer key succeed. Confirming the update must read the old
        // row's blob to remove its index entry, which cannot fit in this budget.
        tx.tx_state.blob_store.evict(0)?;
        assert_eq!(tx.tx_state.blob_store.resident_bytes_used_by_blobs(), 0);
        let reservation = budget.acquire(HARD_LIMIT_BYTES - budget.usage().accounted_bytes - 256 * 1024)?;
        let error = update(&datastore, &mut tx, table_id, index_id, &u32_str_u32(1, "new", 31)).unwrap_err();
        assert!(matches!(error,
            crate::error::DatastoreError::TableStorage(spacetimedb_table::table::TableError::Blob(error))
            if matches!(*error, BlobError::MemoryLimitExceeded(_))));
        drop(reservation);

        // Do not roll back the tx before checking: that would discard the
        // table and hide an unindexed replacement left by the failed update.
        let table = &tx.tx_state.insert_tables[&table_id];
        assert_eq!(table.num_rows(), 1);
        let index = table.get_index_by_id(index_id).unwrap();
        let key = index.key_from_algebraic_value(&AlgebraicValue::U32(1));
        assert_eq!(index.seek_point(&key).collect::<Vec<_>>(), vec![old_pointer]);
        assert_eq!(table.scan_all_row_ptrs()?.len(), 1);
        assert_eq!(all_rows(&datastore, &tx, table_id), vec![old]);
        let _ = datastore.rollback_mut_tx(tx);
        Ok(())
    }

    #[test]
    fn view_refresh_reads_new_blobs_from_transaction_storage() -> ResultTest<()> {
        let datastore = get_datastore()?;
        let mut tx = begin_mut_tx(&datastore);
        let schema = basic_table_schema_with_indices(basic_indices(), basic_constraints());
        let table_id = datastore.create_table_mut_tx(&mut tx, schema)?;
        let view = ViewCallInfo::anonymous(ViewId(10_000));
        tx.read_sets.insert_full_table_scan(table_id, view.clone());
        commit(&datastore, tx)?;

        let mut tx = begin_mut_tx(&datastore);
        // The new string exists only in the transaction's blob set.
        insert(&datastore, &mut tx, table_id, &u32_str_u32(1, &"x".repeat(4096), 30))?;
        assert!(tx.tx_state.blob_store.num_blobs() > 0);
        let refreshed = tx.views_for_refresh()?.cloned().collect::<Vec<_>>();
        assert_eq!(refreshed, vec![view]);

        Ok(())
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(32))]

        #[test]
        fn policy_blob_refs_follow_commit_row_changes(
            old in 0usize..3,
            step in 1usize..3,
            removed in proptest::collection::vec(proptest::prelude::any::<bool>(), 1..6),
            inserted_count in 0u64..6,
            revert_policy in proptest::prelude::any::<bool>(),
        ) {
            let policies = [
                TableCachePolicy::RequiredInMemory,
                TableCachePolicy::RequiredOnDisk,
                TableCachePolicy::NoRequirement,
            ];
            let config = TieredStorageConfig::new_for_test();
            let local_budget = config.local_store.budget.clone();
            let datastore = Locking::bootstrap(Identity::ZERO, config).unwrap();
            let mut tx = begin_mut_tx(&datastore);
            let mut schema = TableSchema::from_product_type([
                AlgebraicType::U64, AlgebraicType::String, AlgebraicType::String,
            ].into());
            schema.cache_policy = policies[old];
            let id = datastore.create_table_mut_tx(&mut tx, schema).unwrap();
            let value = "shared".repeat(512);
            let hash = BlobHash::hash_from_bytes(value.as_bytes());
            let inserted_value = "inserted".repeat(512);
            let inserted_hash = BlobHash::hash_from_bytes(inserted_value.as_bytes());
            let rows: Vec<_> = removed.iter().enumerate()
                .map(|(n, _)| product![n as u64, value.clone(), value.clone()]).collect();
            for row in &rows {
                insert(&datastore, &mut tx, id, row).unwrap();
            }
            commit(&datastore, tx).unwrap();

            // Policy and row changes share one transaction; source hashes are already stored.
            let mut tx = begin_mut_tx(&datastore);
            tx.alter_table_cache_policy(id, policies[(old + step) % policies.len()]).unwrap();
            if revert_policy {
                tx.alter_table_cache_policy(id, policies[old]).unwrap();
            }
            let mut expected: Vec<_> = rows.iter().zip(&removed)
                .filter_map(|(row, remove)| (!remove).then_some(row.clone())).collect();
            for (row, remove) in rows.iter().zip(&removed) {
                if *remove {
                    assert!(tx.delete_by_row_value(id, row).unwrap());
                }
            }
            for n in 0..inserted_count {
                let row = product![n + removed.len() as u64, inserted_value.clone(), value.clone()];
                insert(&datastore, &mut tx, id, &row).unwrap();
                expected.push(row);
            }
            commit(&datastore, tx).unwrap();

            // Every surviving field contributes a reference, even when content is shared.
            let mut tx = begin_mut_tx(&datastore);
            let mut actual = all_rows(&datastore, &tx, id);
            actual.sort();
            expected.sort();
            proptest::prop_assert_eq!(&actual, &expected);
            let blobs = tx.committed_state_write_lock.storage.blobs();
            let surviving_refs = removed.iter().filter(|remove| !**remove).count() * 2;
            proptest::prop_assert_eq!(blobs.uses(hash.into()).unwrap_or_default(), surviving_refs + inserted_count as usize);
            proptest::prop_assert_eq!(blobs.uses(inserted_hash.into()).unwrap_or_default(), inserted_count as usize);

            // Dropping the last table must release every permanent pin and backing owner.
            tx.drop_table(id).unwrap();
            commit(&datastore, tx).unwrap();
            proptest::prop_assert_eq!(local_budget.usage().accounted_bytes, 0);
        }
    }

    #[test]
    fn policy_blob_refs_exclude_event_inserts() -> ResultTest<()> {
        let datastore = get_datastore()?;
        let mut tx = begin_mut_tx(&datastore);
        let mut schema = TableSchema::from_product_type([AlgebraicType::String].into());
        schema.is_event = true;
        schema.cache_policy = TableCachePolicy::NoRequirement;
        let id = datastore.create_table_mut_tx(&mut tx, schema)?;
        commit(&datastore, tx)?;

        // Event rows are emitted in transaction data but never stored in the table.
        let mut tx = begin_mut_tx(&datastore);
        tx.alter_table_cache_policy(id, TableCachePolicy::RequiredOnDisk)?;
        let value = "event".repeat(512);
        let hash = BlobHash::hash_from_bytes(value.as_bytes());
        insert(&datastore, &mut tx, id, &product![value])?;
        commit(&datastore, tx)?;

        let tx = begin_mut_tx(&datastore);
        assert!(all_rows(&datastore, &tx, id).is_empty());
        assert_eq!(tx.committed_state_write_lock.storage.blobs().uses(hash.into()), None);

        Ok(())
    }

    #[test]
    fn memory_disk_migrations_preserve_repeated_blob_requirements() -> ResultTest<()> {
        // Observe disk reservations independently of the table's current residency.
        let config = TieredStorageConfig::new_for_test();
        let local_budget = config.local_store.budget.clone();
        let datastore = Locking::bootstrap(Identity::ZERO, config)?;

        // Two references to the same content must keep two policy requirements.
        let mut tx = begin_mut_tx(&datastore);
        let schema = TableSchema::from_product_type([AlgebraicType::String, AlgebraicType::String].into());
        let id = datastore.create_table_mut_tx(&mut tx, schema)?;
        let value = "shared".repeat(1024);
        insert(&datastore, &mut tx, id, &product![value.clone(), value.clone()])?;
        commit(&datastore, tx)?;

        // Exercise both directions and repeat the disk policy to expose leaked pins.
        for policy in [
            TableCachePolicy::RequiredOnDisk,
            TableCachePolicy::RequiredInMemory,
            TableCachePolicy::RequiredOnDisk,
        ] {
            let mut tx = begin_mut_tx(&datastore);
            tx.alter_table_cache_policy(id, policy)?;
            commit(&datastore, tx)?;

            // Inspect residency only after the policy change has been applied.
            let tx = begin_mut_tx(&datastore);
            let blobs = tx.committed_state_write_lock.storage.blobs();
            blobs.evict(0)?;
            // RequiredInMemory protects resident bytes; RequiredOnDisk protects the disk copy
            // while allowing the shared blob's memory frame to be evicted.
            if policy == TableCachePolicy::RequiredInMemory {
                assert!(blobs.resident_bytes_used_by_blobs() >= value.len() as u64);
            } else {
                assert!(local_budget.usage().accounted_bytes >= value.len() as u64);
            }

            commit(&datastore, tx)?;
        }

        // Releasing every row must also release all restored local requirements.
        let mut tx = begin_mut_tx(&datastore);
        tx.drop_table(id)?;
        commit(&datastore, tx)?;
        assert_eq!(local_budget.usage().accounted_bytes, 0);

        Ok(())
    }

    #[test]
    fn committed_deletion_reclaims_local_blob_capacity() -> ResultTest<()> {
        for drop_table in [false, true] {
            // Keep the baseline so reclamation cannot silently leak disk capacity.
            let config = TieredStorageConfig::new_for_test();
            let local_budget = config.local_store.budget.clone();
            let datastore = Locking::bootstrap(Identity::ZERO, config)?;
            let baseline_bytes = local_budget.usage().accounted_bytes;

            // Persist a large blob under the local-disk policy.
            let mut tx = begin_mut_tx(&datastore);
            let mut schema = TableSchema::from_product_type([AlgebraicType::String].into());
            schema.cache_policy = TableCachePolicy::RequiredOnDisk;
            let id = datastore.create_table_mut_tx(&mut tx, schema)?;
            let row = product!["x".repeat(2048)];
            insert(&datastore, &mut tx, id, &row)?;
            commit(&datastore, tx)?;

            // Force a backing copy before removing its final logical reference.
            let mut tx = begin_mut_tx(&datastore);
            tx.committed_state_write_lock.storage.blobs().evict(0)?;
            assert!(local_budget.usage().accounted_bytes >= baseline_bytes + 2048);

            // Both table removal and truncation reclaim capacity at commit.
            if drop_table {
                tx.drop_table(id)?;
            } else {
                tx.clear_table(id)?;
            }

            commit(&datastore, tx)?;
            assert_eq!(local_budget.usage().accounted_bytes, baseline_bytes);
        }

        Ok(())
    }

    #[test]
    fn table_id_from_name_tx_resolves_canonical_alias_and_renamed_tables() -> ResultTest<()> {
        let datastore = get_datastore()?;
        let assert_lookup = |cases: &[(&str, Option<TableId>)]| -> ResultTest<()> {
            let read_tx = begin_tx(&datastore);
            for &(name, expected) in cases {
                assert_eq!(datastore.table_id_from_name_tx(&read_tx, name)?, expected);
            }
            let _ = datastore.release_tx(read_tx);

            let mut_tx = begin_mut_tx(&datastore);
            for &(name, expected) in cases {
                assert_eq!(datastore.table_id_from_name_mut_tx(&mut_tx, name)?, expected);
            }
            commit(&datastore, mut_tx)?;
            Ok(())
        };

        let mut tx = begin_mut_tx(&datastore);
        let mut aliased = TableSchema::from_product_type([AlgebraicType::U64].into());
        aliased.table_name = TableName::for_test("score_2");
        aliased.alias = Some(NamespacedIdentifier::new(&RawNamespacedIdentifier::from("score2"))?);
        let aliased_id = datastore.create_table_mut_tx(&mut tx, aliased)?;

        let mut plain = TableSchema::from_product_type([AlgebraicType::U64].into());
        plain.table_name = TableName::for_test("plain");
        plain.alias = Some(NamespacedIdentifier::new(&RawNamespacedIdentifier::from("plain"))?);
        let plain_id = datastore.create_table_mut_tx(&mut tx, plain)?;
        commit(&datastore, tx)?;

        assert_lookup(&[
            ("score_2", Some(aliased_id)),
            ("score2", Some(aliased_id)),
            ("plain", Some(plain_id)),
            ("missing", None),
        ])?;

        let mut tx = begin_mut_tx(&datastore);
        datastore.alter_table_accessor_name_mut_tx(
            &mut tx,
            aliased_id,
            NamespacedIdentifier::new(&RawNamespacedIdentifier::from("score2_new"))?,
        )?;
        commit(&datastore, tx)?;
        assert_lookup(&[
            ("score2", None),
            ("score2_new", Some(aliased_id)),
            ("score_2", Some(aliased_id)),
        ])?;

        let mut tx = begin_mut_tx(&datastore);
        let dropped = NamespacePath::root().child(Identifier::new("dropped".into())?);
        datastore.move_table_aside_mut_tx(&mut tx, aliased_id, &dropped)?;
        commit(&datastore, tx)?;
        assert_lookup(&[
            ("dropped.score_2", Some(aliased_id)),
            ("dropped.score2_new", Some(aliased_id)),
            ("score_2", None),
            ("score2_new", None),
        ])?;

        Ok(())
    }

    mod read_sets {
        use super::*;
        use crate::locking_tx_datastore::mut_tx::{ViewDependency, ViewReadSets, MAX_VIEW_POINTS_PER_TABLE};
        use crate::locking_tx_datastore::{FuncCallType, ViewCallInfo, ViewReadRecorder};
        use pretty_assertions::assert_eq;
        use spacetimedb_lib::error::TestError;
        use spacetimedb_sats::memory_usage::MemoryUsage;
        use std::collections::HashSet;

        const VIEW: ViewId = ViewId(1);
        const OTHER_VIEW: ViewId = ViewId(2);

        struct Fixture {
            datastore: Locking,
            table_id: TableId,
            id_idx: IndexId,
            age_idx: IndexId,
            name_age_idx: IndexId,
            other_table_id: TableId,
        }

        /// `Foo(id, name, age)` indexed on `id` (unique), `age` and `(name, age)`,
        /// with rows `(1, "a", 10)` and `(2, "b", 20)`, plus an unindexed `Bar`.
        fn setup() -> ResultTest<Fixture> {
            let indices = [
                IndexSchema::for_test("Foo_id_idx_btree", BTreeAlgorithm::from(0)),
                IndexSchema::for_test("Foo_age_idx_btree", BTreeAlgorithm::from(2)),
                IndexSchema::for_test(
                    "Foo_name_age_idx_btree",
                    BTreeAlgorithm {
                        columns: col_list![1, 2],
                    },
                ),
            ];
            let constraints = [ConstraintSchema::unique_for_test("Foo_id_key", 0)];
            let (datastore, mut tx, table_id) = setup_table_with_indices(indices.clone(), constraints)?;
            let id_idx = extract_index_id(&datastore, &tx, &indices[0])?;
            let age_idx = extract_index_id(&datastore, &tx, &indices[1])?;
            let name_age_idx = extract_index_id(&datastore, &tx, &indices[2])?;

            let mut other = user_public_table(map_array(basic_table_schema_cols()), [], [], [], None, None);
            other.table_name = TableName::for_test("Bar");
            let other_table_id = datastore.create_table_mut_tx(&mut tx, other)?;

            insert(&datastore, &mut tx, table_id, &u32_str_u32(1, "a", 10))?;
            insert(&datastore, &mut tx, table_id, &u32_str_u32(2, "b", 20))?;
            commit(&datastore, tx)?;

            Ok(Fixture {
                datastore,
                table_id,
                id_idx,
                age_idx,
                name_age_idx,
                other_table_id,
            })
        }

        fn sender_call(view_id: ViewId, sender: Identity) -> ViewCallInfo {
            ViewCallInfo::sender(view_id, sender)
        }

        /// Records a point read the way the point scan syscall does.
        fn record_point_in(tx: &mut MutTxId, call: &ViewCallInfo, index_id: IndexId, key: u32) -> ResultTest<()> {
            let bytes = to_vec(&key).unwrap();
            let (table_id, point, rows) = tx.index_scan_point(index_id, &bytes)?;
            drop(rows);
            tx.record_index_scan_point(&FuncCallType::View(call.clone()), table_id, index_id, point);
            Ok(())
        }

        /// Commits `call`'s read set as a single point read, replacing any previous one.
        fn record_point(f: &Fixture, call: &ViewCallInfo, index_id: IndexId, key: u32) -> ResultTest<()> {
            let mut tx = begin_mut_tx(&f.datastore);
            record_point_in(&mut tx, call, index_id, key)?;
            tx.replace_view_read_set(call.clone());
            commit(&f.datastore, tx)?;
            Ok(())
        }

        fn record_table_scan(f: &Fixture, call: &ViewCallInfo, table_id: TableId) -> ResultTest<()> {
            let mut tx = begin_mut_tx(&f.datastore);
            tx.record_table_scan(&FuncCallType::View(call.clone()), table_id);
            tx.replace_view_read_set(call.clone());
            commit(&f.datastore, tx)?;
            Ok(())
        }

        /// Returns the view calls `write` makes stale, then rolls it back.
        fn stale_after(
            f: &Fixture,
            write: impl FnOnce(&Fixture, &mut MutTxId) -> ResultTest<()>,
        ) -> ResultTest<HashSet<ViewCallInfo>> {
            let mut tx = begin_mut_tx(&f.datastore);
            write(f, &mut tx)?;
            let stale = tx.views_for_refresh()?.cloned().collect();
            let _ = f.datastore.rollback_mut_tx(tx);
            Ok(stale)
        }

        fn insert_row(f: &Fixture, tx: &mut MutTxId, id: u32, age: u32) -> ResultTest<()> {
            insert(&f.datastore, tx, f.table_id, &u32_str_u32(id, "new", age))?;
            Ok(())
        }

        fn stale_after_insert(f: &Fixture, age: u32) -> ResultTest<HashSet<ViewCallInfo>> {
            stale_after(f, |f, tx| insert_row(f, tx, 3, age))
        }

        #[test]
        fn point_is_invalidated_by_insert_with_its_key() -> ResultTest<()> {
            let f = setup()?;
            let a = sender_call(VIEW, Identity::ZERO);
            record_point(&f, &a, f.age_idx, 10)?;
            assert_eq!(stale_after_insert(&f, 10)?, HashSet::from([a]));
            Ok(())
        }

        #[test]
        fn point_is_not_invalidated_by_insert_with_another_key() -> ResultTest<()> {
            let f = setup()?;
            let a = sender_call(VIEW, Identity::ZERO);
            record_point(&f, &a, f.age_idx, 10)?;
            assert_eq!(stale_after_insert(&f, 30)?, HashSet::new());
            Ok(())
        }

        #[test]
        fn point_is_invalidated_by_delete_with_its_key() -> ResultTest<()> {
            let f = setup()?;
            let a = sender_call(VIEW, Identity::ZERO);
            record_point(&f, &a, f.age_idx, 10)?;
            let stale = stale_after(&f, |f, tx| {
                let deleted = f
                    .datastore
                    .delete_by_rel_mut_tx(tx, f.table_id, [u32_str_u32(1, "a", 10)]);
                assert_eq!(deleted, 1);
                Ok(())
            })?;
            assert_eq!(stale, HashSet::from([a]));
            Ok(())
        }

        #[test]
        fn point_is_invalidated_by_update_into_and_out_of_its_key() -> ResultTest<()> {
            let f = setup()?;
            let into = sender_call(VIEW, Identity::ZERO);
            let out_of = sender_call(VIEW, Identity::ONE);
            record_point(&f, &into, f.age_idx, 30)?;
            record_point(&f, &out_of, f.age_idx, 10)?;

            let stale = stale_after(&f, |f, tx| {
                update(&f.datastore, tx, f.table_id, f.id_idx, &u32_str_u32(1, "a", 30))?;
                Ok(())
            })?;
            assert_eq!(stale, HashSet::from([into, out_of]));
            Ok(())
        }

        #[test]
        fn point_is_invalidated_by_update_of_a_non_indexed_column() -> ResultTest<()> {
            let f = setup()?;
            let a = sender_call(VIEW, Identity::ZERO);
            record_point(&f, &a, f.age_idx, 10)?;

            let stale = stale_after(&f, |f, tx| {
                update(&f.datastore, tx, f.table_id, f.id_idx, &u32_str_u32(1, "renamed", 10))?;
                Ok(())
            })?;
            assert_eq!(stale, HashSet::from([a]));
            Ok(())
        }

        #[test]
        fn table_scan_is_invalidated_only_by_writes_to_its_table() -> ResultTest<()> {
            let f = setup()?;
            let a = sender_call(VIEW, Identity::ZERO);
            record_table_scan(&f, &a, f.table_id)?;

            assert_eq!(stale_after_insert(&f, 30)?, HashSet::from([a]));

            let stale = stale_after(&f, |f, tx| {
                insert(&f.datastore, tx, f.other_table_id, &u32_str_u32(1, "a", 10))?;
                Ok(())
            })?;
            assert_eq!(stale, HashSet::new());
            Ok(())
        }

        #[test]
        fn replacing_a_read_set_drops_the_old_keys() -> ResultTest<()> {
            let f = setup()?;
            let a = sender_call(VIEW, Identity::ZERO);
            record_point(&f, &a, f.age_idx, 10)?;
            record_point(&f, &a, f.age_idx, 20)?;

            assert_eq!(stale_after_insert(&f, 10)?, HashSet::new());
            assert_eq!(stale_after_insert(&f, 20)?, HashSet::from([a]));
            Ok(())
        }

        #[test]
        fn rolled_back_read_set_leaves_the_committed_one_unchanged() -> ResultTest<()> {
            let f = setup()?;
            let a = sender_call(VIEW, Identity::ZERO);
            record_point(&f, &a, f.age_idx, 10)?;

            let mut tx = begin_mut_tx(&f.datastore);
            record_point_in(&mut tx, &a, f.age_idx, 20)?;
            tx.replace_view_read_set(a.clone());
            let _ = f.datastore.rollback_mut_tx(tx);

            assert_eq!(stale_after_insert(&f, 10)?, HashSet::from([a]));
            assert_eq!(stale_after_insert(&f, 20)?, HashSet::new());
            Ok(())
        }

        #[test]
        fn calls_of_the_same_view_keep_separate_read_sets() -> ResultTest<()> {
            let f = setup()?;
            let a = sender_call(VIEW, Identity::ZERO);
            let b = sender_call(VIEW, Identity::ONE);
            record_point(&f, &a, f.age_idx, 10)?;
            record_point(&f, &b, f.age_idx, 20)?;

            assert_eq!(stale_after_insert(&f, 10)?, HashSet::from([a]));
            assert_eq!(stale_after_insert(&f, 20)?, HashSet::from([b]));
            Ok(())
        }

        #[test]
        fn dropping_a_view_call_removes_only_that_call() -> ResultTest<()> {
            let f = setup()?;
            let a = sender_call(VIEW, Identity::ZERO);
            let b = sender_call(VIEW, Identity::ONE);
            record_point(&f, &a, f.age_idx, 10)?;
            record_point(&f, &b, f.age_idx, 10)?;

            let mut tx = begin_mut_tx(&f.datastore);
            tx.drop_view_call_from_committed_read_set(a);
            commit(&f.datastore, tx)?;

            assert_eq!(stale_after_insert(&f, 10)?, HashSet::from([b]));
            Ok(())
        }

        #[test]
        fn dropping_a_view_removes_all_its_calls_only() -> ResultTest<()> {
            let f = setup()?;
            let a = sender_call(VIEW, Identity::ZERO);
            let b = sender_call(VIEW, Identity::ONE);
            let c = ViewCallInfo::anonymous(OTHER_VIEW);
            record_point(&f, &a, f.age_idx, 10)?;
            record_point(&f, &b, f.age_idx, 10)?;
            record_point(&f, &c, f.age_idx, 10)?;

            let mut tx = begin_mut_tx(&f.datastore);
            tx.drop_view_from_committed_read_set(VIEW);
            commit(&f.datastore, tx)?;

            assert_eq!(stale_after_insert(&f, 10)?, HashSet::from([c]));
            Ok(())
        }

        /// Commits `call`'s read set as the reads `read` makes through a [`ViewReadRecorder`].
        fn record_reads(
            f: &Fixture,
            call: &ViewCallInfo,
            max_points_per_table: usize,
            read: impl FnOnce(&ViewReadRecorder<'_>) -> anyhow::Result<()>,
        ) -> ResultTest<()> {
            let mut tx = begin_mut_tx(&f.datastore);
            tx.with_view_reads_capped(call, max_points_per_table, read)
                .map_err(|e| TestError { error: e.into() })?;
            tx.replace_view_read_set(call.clone());
            commit(&f.datastore, tx)?;
            Ok(())
        }

        fn read_ages(f: &Fixture, rtx: &ViewReadRecorder<'_>, ages: u32) -> anyhow::Result<()> {
            for age in 0..ages {
                rtx.index_scan_point(f.table_id, f.age_idx, &AlgebraicValue::U32(age))?;
            }
            Ok(())
        }

        #[test]
        fn recorded_point_is_invalidated_by_its_key_even_with_no_rows() -> ResultTest<()> {
            let f = setup()?;
            let a = sender_call(VIEW, Identity::ZERO);
            record_reads(&f, &a, MAX_VIEW_POINTS_PER_TABLE, |rtx| {
                let rows = rtx.index_scan_point(f.table_id, f.age_idx, &AlgebraicValue::U32(30))?;
                assert_eq!(rows.count(), 0);
                Ok(())
            })?;

            assert_eq!(stale_after_insert(&f, 30)?, HashSet::from([a]));
            assert_eq!(stale_after_insert(&f, 31)?, HashSet::new());
            Ok(())
        }

        /// The executor probes multi-column indexes with a product key,
        /// which must match the key `views_for_refresh` projects from written rows.
        #[test]
        fn recorded_multi_column_point_matches_written_rows() -> ResultTest<()> {
            let f = setup()?;
            let a = sender_call(VIEW, Identity::ZERO);
            let key = |name: &str, age: u32| AlgebraicValue::product([AlgebraicValue::String(name.into()), age.into()]);
            record_reads(&f, &a, MAX_VIEW_POINTS_PER_TABLE, |rtx| {
                assert_eq!(
                    rtx.index_scan_point(f.table_id, f.name_age_idx, &key("a", 10))?.count(),
                    1
                );
                rtx.index_scan_point(f.table_id, f.name_age_idx, &key("new", 30))?;
                Ok(())
            })?;

            assert_eq!(stale_after_insert(&f, 30)?, HashSet::from([a]));
            assert_eq!(stale_after_insert(&f, 31)?, HashSet::new());
            Ok(())
        }

        #[test]
        fn scans_counts_and_ranges_are_recorded_as_table_scans() -> ResultTest<()> {
            let f = setup()?;
            let scan = sender_call(VIEW, Identity::ZERO);
            let count = sender_call(VIEW, Identity::ONE);
            let range = ViewCallInfo::anonymous(OTHER_VIEW);
            record_reads(&f, &scan, MAX_VIEW_POINTS_PER_TABLE, |rtx| {
                rtx.table_scan(f.table_id)?;
                Ok(())
            })?;
            record_reads(&f, &count, MAX_VIEW_POINTS_PER_TABLE, |rtx| {
                rtx.row_count(f.table_id);
                Ok(())
            })?;
            record_reads(&f, &range, MAX_VIEW_POINTS_PER_TABLE, |rtx| {
                let bounds = AlgebraicValue::U32(0)..AlgebraicValue::U32(5);
                rtx.index_scan_range(f.table_id, f.age_idx, &bounds)?;
                Ok(())
            })?;

            assert_eq!(stale_after_insert(&f, 999)?, HashSet::from([scan, count, range]));
            Ok(())
        }

        #[test]
        fn points_over_the_cap_are_recorded_as_a_table_scan() -> ResultTest<()> {
            let f = setup()?;
            let under = sender_call(VIEW, Identity::ZERO);
            let over = sender_call(VIEW, Identity::ONE);
            record_reads(&f, &under, 2, |rtx| read_ages(&f, rtx, 2))?;
            record_reads(&f, &over, 2, |rtx| read_ages(&f, rtx, 3))?;

            assert_eq!(stale_after_insert(&f, 999)?, HashSet::from([over]));
            Ok(())
        }

        fn read_set_for(call: &ViewCallInfo, keys: impl IntoIterator<Item = u32>) -> ViewReadSets {
            let mut read_sets = ViewReadSets::default();
            read_sets.insert_full_table_scan(TableId(1), call.clone());
            for key in keys {
                read_sets.insert_index_scan(TableId(1), col_list![1], AlgebraicValue::U32(key), call.clone());
            }
            read_sets
        }

        fn dependencies_for(call: &ViewCallInfo, keys: impl IntoIterator<Item = u32>) -> Vec<ViewDependency> {
            let points = keys
                .into_iter()
                .map(|key| (call.clone(), TableId(1), Some((col_list![1], AlgebraicValue::U32(key)))));
            [(call.clone(), TableId(1), None)].into_iter().chain(points).collect()
        }

        /// Asserts that `tables` and `by_call` each hold exactly `expected`, with no duplicates.
        fn assert_dependencies(read_sets: &ViewReadSets, expected: impl IntoIterator<Item = ViewDependency>) {
            let expected = expected.into_iter().collect::<HashSet<_>>();
            let (in_tables, in_by_call) = read_sets.dependencies();
            for found in [in_tables, in_by_call] {
                assert_eq!(found.len(), expected.len());
                assert_eq!(found.into_iter().collect::<HashSet<_>>(), expected);
            }
        }

        #[test]
        fn repeated_reads_and_merges_store_each_dependency_once() {
            let a = sender_call(VIEW, Identity::ZERO);
            let mut committed = ViewReadSets::default();
            for _ in 0..3 {
                committed.merge(read_set_for(&a, [7, 7, 8]));
            }
            assert_dependencies(&committed, dependencies_for(&a, [7, 8]));
        }

        #[test]
        fn replacing_read_sets_keeps_only_the_latest_dependencies() {
            let calls = (0..5u8)
                .map(|n| sender_call(VIEW, Identity::from_byte_array([n; 32])))
                .collect::<Vec<_>>();
            let mut committed = ViewReadSets::default();
            for round in 0..3 {
                for call in &calls {
                    let mut tx = read_set_for(call, round * 10..round * 10 + 4);
                    tx.replace_view_read_set(call.clone());
                    committed.merge(tx);
                }
            }
            // Each call keeps its table scan and exactly the 4 keys from the last round.
            assert_dependencies(&committed, calls.iter().flat_map(|call| dependencies_for(call, 20..24)));
        }

        #[test]
        fn heap_usage_grows_with_distinct_keys() {
            let read_set_with = |keys: u32| {
                let call = sender_call(VIEW, Identity::ZERO);
                let mut read_sets = ViewReadSets::default();
                for key in 0..keys {
                    read_sets.insert_index_scan(TableId(1), col_list![1], AlgebraicValue::U32(key), call.clone());
                }
                read_sets.heap_usage()
            };
            let (one, many) = (read_set_with(1), read_set_with(100));
            assert!(many > one, "100 keys ({many}) should use more than 1 key ({one})");
        }
    }
}
