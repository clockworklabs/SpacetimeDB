use super::{
    datastore::Result,
    state_view::{StateView, TableScanIter},
    tx_state::{IndexIdMap, PendingSchemaChange, TxState},
    IterByColEqTx,
};
#[cfg(feature = "metrics")]
use crate::db_metrics::DB_METRICS;
#[cfg(feature = "metrics")]
use crate::system_tables::{ST_COLUMN_NAME, ST_CONSTRAINT_NAME, ST_INDEX_NAME, ST_SEQUENCE_NAME};
use crate::system_tables::{ST_TABLE_CACHE_POLICY_ID, ST_TABLE_CACHE_POLICY_IDX, ST_VIEW_EVENT_ID, ST_VIEW_EVENT_IDX};
use crate::traits::TxOffset;
use crate::{
    error::TableError,
    execution_context::ExecutionContext,
    locking_tx_datastore::{
        mut_tx::{ViewInstanceChange, ViewInstanceState, ViewInstanceTxState, ViewReadSets},
        state_view::{ErrIntoExt, ScanOrIndex},
        tx_state::TxTable,
        IterByColRangeTx,
    },
    system_tables::{
        system_tables, StColumnRow, StConstraintRow, StIndexRow, StSequenceRow, StTableRow, SystemTable, ST_CLIENT_ID,
        ST_CLIENT_IDX, ST_COLUMN_ID, ST_COLUMN_IDX, ST_CONSTRAINT_ID, ST_CONSTRAINT_IDX, ST_INDEX_ID, ST_INDEX_IDX,
        ST_MODULE_ID, ST_MODULE_IDX, ST_ROW_LEVEL_SECURITY_ID, ST_ROW_LEVEL_SECURITY_IDX, ST_SCHEDULED_ID,
        ST_SCHEDULED_IDX, ST_SEQUENCE_ID, ST_SEQUENCE_IDX, ST_TABLE_ID, ST_TABLE_IDX, ST_VAR_ID, ST_VAR_IDX,
        ST_VIEW_ARG_ID, ST_VIEW_ARG_IDX,
    },
    traits::{EphemeralTables, TxData},
};
use crate::{
    locking_tx_datastore::ViewCallInfo,
    system_tables::{
        ST_COLUMN_ACCESSOR_ID, ST_COLUMN_ACCESSOR_IDX, ST_CONNECTION_CREDENTIALS_ID, ST_CONNECTION_CREDENTIALS_IDX,
        ST_ENV_ID, ST_ENV_IDX, ST_EVENT_TABLE_ID, ST_EVENT_TABLE_IDX, ST_FILE_DELETED_ID, ST_FILE_DELETED_IDX,
        ST_FILE_ID, ST_FILE_IDX, ST_FILE_STAGED_ID, ST_FILE_STAGED_IDX, ST_FILE_STORAGE_ID, ST_FILE_STORAGE_IDX,
        ST_INBOUND_MSG_ID, ST_INBOUND_MSG_IDX, ST_INBOUND_STREAM_ID, ST_INBOUND_STREAM_IDX, ST_INDEX_ACCESSOR_ID,
        ST_INDEX_ACCESSOR_IDX, ST_OUTBOUND_MSG_ID, ST_OUTBOUND_MSG_IDX, ST_OUTBOUND_STREAM_ID, ST_OUTBOUND_STREAM_IDX,
        ST_OUTBOX_ID, ST_OUTBOX_IDX, ST_TABLE_ACCESSOR_ID, ST_TABLE_ACCESSOR_IDX, ST_UPLOAD_ID, ST_UPLOAD_IDX,
        ST_VIEW_COLUMN_ID, ST_VIEW_COLUMN_IDX, ST_VIEW_ID, ST_VIEW_IDX, ST_VIEW_PARAM_ID, ST_VIEW_PARAM_IDX,
        ST_VIEW_SUB_ID, ST_VIEW_SUB_IDX,
    },
};
use anyhow::anyhow;
use core::{convert::Infallible, ops::RangeBounds};
use itertools::Either;
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro128PlusPlus;
use spacetimedb_data_structures::map::{HashMap, HashSet, IntMap, IntSet};
use spacetimedb_lib::{db::auth::StTableType, Identity};
use spacetimedb_primitives::{ColList, IndexId, TableId};
use spacetimedb_sats::memory_usage::MemoryUsage;
use spacetimedb_sats::{AlgebraicValue, ProductValue};
use spacetimedb_schema::schema::TableCachePolicy;
use spacetimedb_schema::{
    schema::{SequenceSchema, TableSchema},
    table_name::TableName,
};
use spacetimedb_table::{
    blob_store::BlobHash,
    indexes::{RowPointer, SquashedOffset},
    table::{PreparedBlobRelease, PreparedEvictionPolicy, RowRef, Table, TableAndIndex},
    tiered::{BlobHandle, BlobSet, EvictionPolicy, PreparedCommit, TieredDatabaseStorage},
};
use std::{collections::BTreeMap, iter};
use std::{mem, sync::Arc};

/// Contains the live, in-memory snapshot of a database. This structure
/// is exposed in order to support tools wanting to process the commit
/// logs directly. For normal usage, see the RelationalDB struct instead.
///
/// NOTE: unstable API, this may change at any point in the future.
///
/// Fields whose names are prefixed with `replay_` are used only while replaying a commitlog,
/// and are unused during live transaction processing.
/// TODO(centril): Only used during bootstrap and is otherwise unused.
/// We should split `CommittedState` into two types
/// where one, e.g., `ReplayCommittedState`, has this field.
pub struct CommittedState {
    pub(crate) next_tx_offset: u64,
    pub(crate) tables: IntMap<TableId, Table>,
    pub(crate) storage: TieredDatabaseStorage,
    /// Provides fast lookup for index id -> an index.
    pub(super) index_id_map: IndexIdMap,
    /// Total bytes occupied by physical pages in committed tables.
    datastore_page_bytes: u64,
    /// We track the read sets for each view in the committed state.
    /// We check each reducer's write set against these read sets.
    /// Any overlap will trigger a re-evaluation of the affected view,
    /// and its read set will be updated accordingly.
    read_sets: ViewReadSets,

    /// Ephemeral materialized view lifecycle state keyed by `(view_id, arg_hash)`.
    view_instances: HashMap<ViewCallInfo, ViewInstanceState>,

    /// Tables which do not need to be made persistent.
    /// These include:
    ///     - system tables: `st_view_sub`, `st_view_arg`
    ///     - Tables which back views.
    pub(super) ephemeral_tables: EphemeralTables,

    /// RNG source for deciding when advancing a sequence should simulate a reallocation.
    ///
    /// We don't want users to depend on sequence values being strictly sequential,
    /// as we have in the past and may in the future used optimizations that would cause values to be skipped.
    /// To prevent this, [`get_next_sequence_value`](super::mut_tx::get_next_sequence_value) occasionally simulates a skip ahead.
    ///
    /// We use an explicit PRNG here rather than reading from the thread RNG because we'd like our tests to be deterministic.
    ///
    /// We chose Xoshiro128++ because it is fast and small, and we do not need a cryptographically secure PRNG for this purpose.
    pub(super) sequence_advance_simulate_reallocation_rng: Xoshiro128PlusPlus,
}

impl CommittedState {
    /// Returns whether there are no views.
    pub(super) fn has_no_views_for_table_scans(&self) -> bool {
        self.read_sets.is_empty()
    }

    /// Returns the views that perform a full scan of this table
    pub(super) fn views_for_table_scan(&self, table_id: &TableId) -> impl Iterator<Item = &ViewCallInfo> + use<'_> {
        self.read_sets.views_for_table_scan(table_id)
    }

    /// Returns the views that perform an precise index seek on given `row_ref` of `table_id`
    pub fn views_for_index_seek<'a>(
        &'a self,
        table_id: &TableId,
        row_ref: RowRef<'a>,
    ) -> impl Iterator<Item = &'a ViewCallInfo> + use<'a> {
        self.read_sets.views_for_index_seek(table_id, row_ref)
    }
}

impl MemoryUsage for CommittedState {
    fn heap_usage(&self) -> usize {
        let Self {
            next_tx_offset,
            tables,
            storage,
            index_id_map,
            datastore_page_bytes,
            read_sets,
            view_instances,
            ephemeral_tables,
            // Don't include the PRNG; it doesn't live on or use the heap,
            // and it's easier to just ignore it here than to write a trait impl that returns zero.
            sequence_advance_simulate_reallocation_rng: _,
        } = self;
        // NOTE(centril): We do not want to include the heap usage of `page_pool` as it's a shared resource.
        next_tx_offset.heap_usage()
            + tables.heap_usage()
            + storage.heap_usage()
            + index_id_map.heap_usage()
            + datastore_page_bytes.heap_usage()
            + read_sets.heap_usage()
            + view_instances.heap_usage()
            + ephemeral_tables.heap_usage()
    }
}

impl StateView for CommittedState {
    type Iter<'a> = TableScanIter<'a>;
    type IterByColRange<'a, R: RangeBounds<AlgebraicValue>> = IterByColRangeTx<'a, R>;
    type IterByColEq<'a, 'r>
        = IterByColEqTx<'a, 'r>
    where
        Self: 'a;

    fn get_schema(&self, table_id: TableId) -> Option<&Arc<TableSchema>> {
        self.tables.get(&table_id).map(|table| table.get_schema())
    }

    fn table_row_count(&self, table_id: TableId) -> Option<u64> {
        self.get_table(table_id).map(|table| table.row_count)
    }

    fn iter(&self, table_id: TableId) -> Result<Self::Iter<'_>> {
        self.table_scan(table_id)
            .ok_or_else(|| TableError::IdNotFound(SystemTable::st_table, table_id.0).into())
    }

    /// Returns an iterator,
    /// yielding every row in the table identified by `table_id`,
    /// where the values of `cols` are contained in `range`.
    fn iter_by_col_range<R: RangeBounds<AlgebraicValue>>(
        &self,
        table_id: TableId,
        cols: ColList,
        range: R,
    ) -> Result<Self::IterByColRange<'_, R>> {
        let iter = self
            .get_index_by_cols(table_id, &cols)
            .map(|i| i.seek_range_via_algebraic_value(&range));
        match iter {
            Some(Ok(iter)) => Ok(ScanOrIndex::Index(iter.err_into())),
            None | Some(Err(_)) => Ok(ScanOrIndex::scan_range(cols, range, self.iter(table_id)?)),
        }
    }

    fn iter_by_col_eq<'a, 'r>(
        &'a self,
        table_id: TableId,
        cols: impl Into<ColList>,
        val: &'r AlgebraicValue,
    ) -> Result<Self::IterByColEq<'a, 'r>> {
        let cols = cols.into();
        let iter = self
            .get_index_by_cols(table_id, &cols)
            .map(|i| i.seek_point_via_algebraic_value(val));
        match iter {
            Some(iter) => Ok(ScanOrIndex::Index(iter.err_into())),
            None => Ok(ScanOrIndex::scan_eq(cols, val, self.iter(table_id)?)),
        }
    }
}

impl CommittedState {
    /// Copy the committed rows and database state into fresh in-memory storage.
    #[cfg(any(test, feature = "test"))]
    pub(super) fn fork_for_test(&self, storage: TieredDatabaseStorage) -> Result<Self> {
        let Self {
            next_tx_offset,
            tables,
            storage: source_storage,
            index_id_map,
            datastore_page_bytes: _,
            read_sets,
            view_instances,
            ephemeral_tables,
            sequence_advance_simulate_reallocation_rng,
        } = self;
        let mut copied_tables = IntMap::with_capacity_and_hasher(tables.len(), Default::default());
        for (&table_id, table) in tables {
            let mut copy = table.clone_structure_in(SquashedOffset::COMMITTED_STATE, storage.pages().clone());
            // Insert below the transaction layer to retain every system row and sequence value.
            for row in table.scan_rows(source_storage.blobs()) {
                copy.insert(storage.blobs(), &row?.to_product_value())?;
            }
            assert_eq!(copy.row_count, table.row_count);
            copied_tables.insert(table_id, copy);
        }

        let mut copy = Self {
            next_tx_offset: *next_tx_offset,
            tables: copied_tables,
            storage,
            index_id_map: index_id_map.clone(),
            datastore_page_bytes: 0,
            read_sets: read_sets.clone(),
            view_instances: view_instances.clone(),
            ephemeral_tables: ephemeral_tables.clone(),
            sequence_advance_simulate_reallocation_rng: sequence_advance_simulate_reallocation_rng.clone(),
        };
        copy.rebuild_datastore_page_bytes();
        Ok(copy)
    }

    pub(super) fn new(storage: TieredDatabaseStorage) -> Self {
        Self {
            next_tx_offset: <_>::default(),
            tables: <_>::default(),
            storage,
            index_id_map: <_>::default(),
            read_sets: <_>::default(),
            view_instances: <_>::default(),
            datastore_page_bytes: 0,
            ephemeral_tables: <_>::default(),
            sequence_advance_simulate_reallocation_rng: {
                #[cfg(any(test, feature = "portable"))]
                {
                    Xoshiro128PlusPlus::seed_from_u64(0)
                }
                #[cfg(not(any(test, feature = "portable")))]
                {
                    Xoshiro128PlusPlus::from_rng(&mut rand::rng())
                }
            },
        }
    }

    /// Returns committed datastore table page bytes.
    pub fn datastore_page_bytes(&self) -> u64 {
        self.datastore_page_bytes
    }

    /// Returns committed datastore bytes.
    ///
    /// This currently includes the pages allocated by the datastore
    /// and the objects stored in the [`BlobSet`].
    ///
    /// TODO: Eventually this should also include index bytes
    /// once indexes are managed by the page cache.
    pub fn datastore_memory_bytes(&self) -> u64 {
        self.datastore_page_bytes + self.storage.resident_bytes_used_by_blobs()
    }

    /// Recomputes `datastore_page_bytes` from committed tables.
    ///
    /// This is only used for bootstrap, snapshot restore, and replay paths.
    pub(super) fn rebuild_datastore_page_bytes(&mut self) {
        self.datastore_page_bytes = self.tables.values().map(Table::page_bytes).sum();
    }

    /// Called when a new page is added to committed state.
    fn add_datastore_page_bytes(&mut self, bytes: u64) {
        self.datastore_page_bytes += bytes;
    }

    /// Called when a page is removed from committed state.
    pub(super) fn sub_datastore_page_bytes(&mut self, bytes: u64) {
        self.datastore_page_bytes -= bytes;
    }

    /// Extremely delicate function to bootstrap the system tables.
    /// Don't update this unless you know what you're doing.
    pub(super) fn bootstrap_system_tables(&mut self, database_identity: Identity) -> Result<()> {
        #[cfg(not(feature = "metrics"))]
        let _ = database_identity;

        // NOTE: the `rdb_num_table_rows` metric is used by the query optimizer,
        // and therefore has performance implications and must not be disabled.
        #[cfg(feature = "metrics")]
        let with_label_values = |table_id: TableId, table_name: &str| {
            DB_METRICS
                .rdb_num_table_rows
                .with_label_values(&database_identity, &table_id.0, table_name)
        };

        let schemas = system_tables().map(Arc::new);
        let ref_schemas = schemas.each_ref().map(|s| &**s);

        // Insert the table row into st_tables, creating st_tables if it's missing.
        let (st_tables, blob_store) = self.get_table_and_blob_store_or_create(ST_TABLE_ID, &schemas[ST_TABLE_IDX]);
        // Insert the table row into `st_tables` for all system tables
        for schema in ref_schemas {
            let table_id = schema.table_id;
            // Metric for this system table.
            #[cfg(feature = "metrics")]
            with_label_values(table_id, &schema.table_name).set(0);

            let row = StTableRow {
                table_id,
                table_name: schema.table_name.clone(),
                table_type: StTableType::System,
                table_access: schema.table_access,
                table_primary_key: schema.primary_key.map(Into::into),
            };
            let row = ProductValue::from(row);
            // Insert the meta-row into the in-memory ST_TABLES.
            st_tables.insert(blob_store, &row)?;
        }

        // Insert the columns into `st_columns`
        let (st_columns, blob_store) = self.get_table_and_blob_store_or_create(ST_COLUMN_ID, &schemas[ST_COLUMN_IDX]);
        for col in ref_schemas.iter().flat_map(|x| x.columns()).cloned() {
            let row = StColumnRow {
                table_id: col.table_id,
                col_pos: col.col_pos,
                col_name: col.col_name,
                col_type: col.col_type.into(),
            };
            let row = ProductValue::from(row);
            // Insert the meta-row into the in-memory ST_COLUMNS.
            st_columns.insert(blob_store, &row)?;
            // Increment row count for st_columns.
            #[cfg(feature = "metrics")]
            with_label_values(ST_COLUMN_ID, ST_COLUMN_NAME).inc();
        }

        // Insert the FK sorted by table/column so it show together when queried.

        // Insert constraints into `st_constraints`
        let (st_constraints, blob_store) =
            self.get_table_and_blob_store_or_create(ST_CONSTRAINT_ID, &schemas[ST_CONSTRAINT_IDX]);
        for constraint in ref_schemas.iter().flat_map(|x| &x.constraints) {
            let row = StConstraintRow {
                constraint_id: constraint.constraint_id,
                constraint_name: constraint.constraint_name.clone(),
                table_id: constraint.table_id,
                constraint_data: constraint.data.clone().into(),
            };
            let row = ProductValue::from(row);
            // Insert the meta-row into the in-memory ST_CONSTRAINTS.
            st_constraints.insert(blob_store, &row)?;
            // Increment row count for st_constraints.
            #[cfg(feature = "metrics")]
            with_label_values(ST_CONSTRAINT_ID, ST_CONSTRAINT_NAME).inc();
        }

        // Insert the indexes into `st_indexes`
        let (st_indexes, blob_store) = self.get_table_and_blob_store_or_create(ST_INDEX_ID, &schemas[ST_INDEX_IDX]);

        for index in ref_schemas.iter().flat_map(|x| &x.indexes) {
            let row: StIndexRow = index.clone().into();
            let row = ProductValue::from(row);
            // Insert the meta-row into the in-memory ST_INDEXES.
            st_indexes.insert(blob_store, &row)?;
            // Increment row count for st_indexes.
            #[cfg(feature = "metrics")]
            with_label_values(ST_INDEX_ID, ST_INDEX_NAME).inc();
        }

        // We don't add the row here but with `MutProgrammable::set_program_hash`, but we need to register the table
        // in the internal state.
        self.create_table(ST_MODULE_ID, schemas[ST_MODULE_IDX].clone());

        self.create_table(ST_CLIENT_ID, schemas[ST_CLIENT_IDX].clone());

        self.create_table(ST_VAR_ID, schemas[ST_VAR_IDX].clone());

        self.create_table(ST_SCHEDULED_ID, schemas[ST_SCHEDULED_IDX].clone());

        self.create_table(ST_ROW_LEVEL_SECURITY_ID, schemas[ST_ROW_LEVEL_SECURITY_IDX].clone());
        self.create_table(
            ST_CONNECTION_CREDENTIALS_ID,
            schemas[ST_CONNECTION_CREDENTIALS_IDX].clone(),
        );

        self.create_table(ST_VIEW_ID, schemas[ST_VIEW_IDX].clone());
        self.create_table(ST_VIEW_PARAM_ID, schemas[ST_VIEW_PARAM_IDX].clone());
        self.create_table(ST_VIEW_COLUMN_ID, schemas[ST_VIEW_COLUMN_IDX].clone());
        self.create_table(ST_VIEW_SUB_ID, schemas[ST_VIEW_SUB_IDX].clone());
        self.create_table(ST_VIEW_ARG_ID, schemas[ST_VIEW_ARG_IDX].clone());

        self.create_table(ST_EVENT_TABLE_ID, schemas[ST_EVENT_TABLE_IDX].clone());
        self.create_table(ST_TABLE_ACCESSOR_ID, schemas[ST_TABLE_ACCESSOR_IDX].clone());
        self.create_table(ST_INDEX_ACCESSOR_ID, schemas[ST_INDEX_ACCESSOR_IDX].clone());
        self.create_table(ST_COLUMN_ACCESSOR_ID, schemas[ST_COLUMN_ACCESSOR_IDX].clone());
        self.create_table(ST_ENV_ID, schemas[ST_ENV_IDX].clone());
        self.create_table(ST_OUTBOUND_STREAM_ID, schemas[ST_OUTBOUND_STREAM_IDX].clone());
        self.create_table(ST_OUTBOUND_MSG_ID, schemas[ST_OUTBOUND_MSG_IDX].clone());
        self.create_table(ST_INBOUND_STREAM_ID, schemas[ST_INBOUND_STREAM_IDX].clone());
        self.create_table(ST_INBOUND_MSG_ID, schemas[ST_INBOUND_MSG_IDX].clone());
        self.create_table(ST_OUTBOX_ID, schemas[ST_OUTBOX_IDX].clone());
        self.create_table(ST_TABLE_CACHE_POLICY_ID, schemas[ST_TABLE_CACHE_POLICY_IDX].clone());
        self.create_table(ST_FILE_ID, schemas[ST_FILE_IDX].clone());
        self.create_table(ST_FILE_STAGED_ID, schemas[ST_FILE_STAGED_IDX].clone());
        self.create_table(ST_UPLOAD_ID, schemas[ST_UPLOAD_IDX].clone());
        self.create_table(ST_FILE_DELETED_ID, schemas[ST_FILE_DELETED_IDX].clone());
        self.create_table(ST_FILE_STORAGE_ID, schemas[ST_FILE_STORAGE_IDX].clone());
        self.create_table(ST_VIEW_EVENT_ID, schemas[ST_VIEW_EVENT_IDX].clone());

        // Insert the sequences into `st_sequences`
        let (st_sequences, blob_store) =
            self.get_table_and_blob_store_or_create(ST_SEQUENCE_ID, &schemas[ST_SEQUENCE_IDX]);
        for seq in ref_schemas.iter().flat_map(|x| &x.sequences) {
            let row = StSequenceRow {
                sequence_id: seq.sequence_id,
                sequence_name: seq.sequence_name.clone(),
                table_id: seq.table_id,
                col_pos: seq.col_pos,
                increment: SequenceSchema::INCREMENT,
                min_value: SequenceSchema::MIN_VALUE,
                max_value: SequenceSchema::MAX_VALUE,
                start: seq.start,
                // In practice, this means we will actually start at start - 1, since `allocated`
                // overrides start, but we keep these fields set this way to match databases
                // that were bootstrapped before 1.4 and don't have a snapshot.
                // This is covered with the test:
                //   db::relational_db::tests::load_1_2_quickstart_without_snapshot_test
                allocated: seq.start - 1,
            };
            let row = ProductValue::from(row);
            // Insert the meta-row into the in-memory ST_SEQUENCES.
            st_sequences.insert(blob_store, &row)?;
            // Increment row count for st_sequences
            #[cfg(feature = "metrics")]
            with_label_values(ST_SEQUENCE_ID, ST_SEQUENCE_NAME).inc();
        }

        // This is purely a sanity check to ensure that we are setting the ids correctly.
        self.assert_system_table_schemas_match()?;
        self.rebuild_datastore_page_bytes();
        Ok(())
    }

    pub(super) fn assert_system_table_schemas_match(&self) -> Result<()> {
        for schema in system_tables() {
            let table_id = schema.table_id;
            let in_memory = self
                .tables
                .get(&table_id)
                .ok_or(TableError::IdNotFoundState(table_id))?
                .schema
                .clone();
            let mut in_st_tables = self.schema_for_table_raw(table_id)?;
            // We normalize so that the orders will match when checking for equality.
            in_st_tables.normalize();
            let in_memory = {
                let mut s = in_memory.as_ref().clone();
                s.normalize();
                s
            };

            if in_memory != in_st_tables {
                return Err(anyhow!(
                    "System table schema mismatch for table id {table_id}. Expected: {schema:?}, found: {in_memory:?}"
                )
                .into());
            }
        }

        Ok(())
    }

    /// Returns an iterator doing a full table scan on `table_id`.
    pub(super) fn table_scan<'a>(&'a self, table_id: TableId) -> Option<TableScanIter<'a>> {
        Some(self.get_table(table_id)?.scan_rows(self.storage.blobs()).err_into())
    }

    /// Returns an index for `table_id` on `cols`, if any.
    pub(super) fn get_index_by_cols(&self, table_id: TableId, cols: &ColList) -> Option<TableAndIndex<'_>> {
        self.tables
            .get(&table_id)?
            .get_index_by_cols_with_table(self.storage.blobs(), cols)
    }

    /// Returns the table associated with the given `index_id`, if any.
    pub(super) fn get_table_for_index(&self, index_id: IndexId) -> Option<TableId> {
        self.index_id_map.get(&index_id).copied()
    }

    /// Returns the table for `table_id` combined with the index for `index_id`, if both exist.
    pub(super) fn get_index_by_id_with_table(&self, table_id: TableId, index_id: IndexId) -> Option<TableAndIndex<'_>> {
        self.tables
            .get(&table_id)?
            .get_index_by_id_with_table(self.storage.blobs(), index_id)
    }

    // TODO(perf, deep-integration): Make this method `unsafe`. Add the following to the docs:
    //
    // # Safety
    //
    // `pointer` must refer to a row within the table at `table_id`
    // which was previously inserted and has not been deleted since.
    //
    // See [`RowRef::new`] for more detailed requirements.
    //
    // Showing that `pointer` was the result of a call to `self.insert`
    // with `table_id`
    // within the current transaction (i.e. without an intervening call to self.merge)
    // is sufficient to demonstrate that a call to `self.get` is safe.
    pub(super) fn get(&self, table_id: TableId, row_ptr: RowPointer) -> Result<RowRef<'_>> {
        debug_assert!(
            row_ptr.squashed_offset().is_committed_state(),
            "Cannot get TX_STATE RowPointer from CommittedState.",
        );
        let table = self
            .get_table(table_id)
            .expect("Attempt to get COMMITTED_STATE row from table not present in tables.");
        // TODO(perf, deep-integration): Use `get_row_ref_unchecked`.
        Ok(table
            .get_row_ref(self.storage.blobs(), row_ptr)?
            .expect("row pointer to be present"))
    }

    /// True if the transaction `(tx_data, ctx)` will be written to the commitlog,
    /// and therefore consumes a value from `self.next_tx_offset`.
    ///
    /// A TX is written to the logs if any of the following holds:
    /// - The TX inserted at least one row.
    /// - The TX deleted at least one row.
    /// - The TX was the result of the reducers `__identity_connected__` or `__identity_disconnected__`.
    fn tx_consumes_offset(&self, tx_data: &TxData, ctx: &ExecutionContext) -> bool {
        // Avoid appending transactions to the commitlog which don't modify
        // any tables.
        //
        // An exception are connect / disconnect calls, which we always want
        // paired in the log, so as to be able to disconnect clients
        // automatically after a server crash. See:
        // [`crate::host::ModuleHost::call_identity_connected_disconnected`]
        //
        // Note that this may change in the future: some analytics and/or
        // timetravel queries may benefit from seeing all inputs, even if
        // the database state did not change.
        tx_data.has_rows_or_connect_disconnect(ctx.reducer_context().map(|rcx| &rcx.name))
    }

    pub(super) fn view_instance(&self, call: &ViewCallInfo) -> Option<&ViewInstanceState> {
        self.view_instances.get(call)
    }

    pub(super) fn active_view_calls_for_subscriber(&self, subscriber: Identity) -> HashSet<ViewCallInfo> {
        self.view_instances
            .iter()
            .filter(|(_, state)| {
                state
                    .active_subscribers
                    .get(&subscriber)
                    .is_some_and(|count| *count > 0)
            })
            .map(|(call, _)| call.clone())
            .collect()
    }

    pub(super) fn view_instances(&self) -> impl Iterator<Item = (&ViewCallInfo, &ViewInstanceState)> {
        self.view_instances.iter()
    }

    fn merge_view_instances(&mut self, view_instances: ViewInstanceTxState) {
        for (call, change) in view_instances.into_changes() {
            match change {
                ViewInstanceChange::Created(state) => {
                    self.view_instances.insert(call, state);
                }
                ViewInstanceChange::Updated(delta) => {
                    let state = self
                        .view_instances
                        .get_mut(&call)
                        .expect("updated view instance must have committed state");
                    for (subscriber, count) in delta.subscriber_counts {
                        if count == 0 {
                            state.active_subscribers.remove(&subscriber);
                        } else {
                            state.active_subscribers.insert(subscriber, count);
                        }
                    }
                    if let Some(last_used) = delta.last_used {
                        state.last_used = last_used;
                    }
                }
                ViewInstanceChange::Deleted => {
                    self.view_instances.remove(&call);
                }
            }
        }
    }

    fn prepare_merge(&mut self, tx_state: &TxState) -> Result<PreparedMerge> {
        // Prepare transaction-local blobs before planning page mutations. This
        // installs and pins their frames without publishing logical references.
        let blobs: Box<[BlobHandle]> = tx_state.blob_store.fault_all()?;
        let mut prepared = PreparedMerge::with_pinned_blobs(blobs);
        // Skip row planning only if every modified table can be applied without
        // faults or memory-limit errors. Otherwise prepare the whole transaction
        // before mutating rows, so a later failure cannot leave a partial commit.
        prepared.resident = tx_state.tx_tables().all(|tx| {
            let count = tx.inserts.map_or(0, Table::num_rows);
            self.get_table(tx.id)
                .is_some_and(|table| table.can_commit_resident(count))
                && tx.inserts.is_none_or(|table| table.can_commit_resident(0))
        });

        // If a table was dropped, collect its rows.
        // Subscription updates contain all the deleted rows, instead of a drop
        // table opcode.
        // Do this before the table mutations, which will pin all affected
        // pages.
        for change in &tx_state.pending_schema_changes {
            if let PendingSchemaChange::TableRemoved(table_id, table) = change {
                assert!(!prepared.mutated_tables.contains_key(table_id));
                // Dropped tables bypass normal row deletion. Prepare their
                // reference releases, but keep counts intact until every
                // fallible commit step has succeeded so rollback can restore them.
                let blob_release = table.prepare_blob_release()?;
                let rows = table
                    .scan_rows(self.storage.blobs())
                    .map(|row| Ok(row?.to_product_value()))
                    .collect::<Result<_>>()?;
                prepared.removed_tables.push(PreparedRemovedTable {
                    id: *table_id,
                    name: table.get_schema().table_name.clone(),
                    rows,
                    blob_release,
                });
            }
        }

        // Collect tables for which the cache policy is about to be changed.
        // For those, we'll need to collect blob references.
        let policy_tables: IntSet<TableId> = tx_state
            .pending_schema_changes
            .iter()
            .filter_map(|change| match change {
                PendingSchemaChange::TableAlterCachePolicy(id, _) => Some(*id),
                _ => None,
            })
            .collect();
        let mut blob_ref_changes = BTreeMap::new();

        // Prepare per-table deletions and insertions.
        for TxTable {
            id: table_id,
            deletes: maybe_deletes,
            inserts: maybe_inserts,
        } in tx_state.tx_tables()
        {
            if prepared.resident {
                break;
            }
            // The table in the committed state. This is what we're modifying.
            let (commit_table, _, _) = self
                .get_table_and_blob_store(table_id)
                .expect("commit table must already exist");

            // Collect deletes and inserts from the tx table.
            // NOTE: This intentionally avoids `.flat_map()`, which showed up in
            // profiling.
            let deletes = match maybe_deletes {
                Some(tx_delete_table) => Either::Left(tx_delete_table.iter()),
                None => Either::Right(iter::empty()),
            };
            let should_collect_blob_refs = policy_tables.contains(&table_id)
                // Interestingly, we allow cache policy changes on event tables,
                // even though they have no effect because we only emit the
                // changes. We don't need to collect blob refs, though.
                && !commit_table.get_schema().is_event;
            let mut inserted_refs = Vec::new();
            let inserts = match maybe_inserts {
                Some(tx_insert_table) => Either::Left(tx_insert_table.scan_rows(&tx_state.blob_store).map(|row| {
                    row.map(|row| {
                        if should_collect_blob_refs {
                            row.for_each_blob_ref(|hash| inserted_refs.push(hash));
                        }
                        commit_table.prepare_insert(row)
                    })
                })),
                None => Either::Right(iter::empty()),
            };

            let commit = if should_collect_blob_refs {
                let mut deleted_refs = Vec::new();
                let commit = commit_table.prepare_commit_with_blob_refs(
                    self.storage.blobs(),
                    deletes,
                    inserts,
                    Some(&mut deleted_refs),
                )?;
                blob_ref_changes.insert(
                    table_id,
                    BlobRefChanges {
                        deleted: deleted_refs,
                        inserted: inserted_refs,
                    },
                );
                commit
            } else {
                commit_table.prepare_commit(self.storage.blobs(), deletes, inserts)?
            };
            prepared.insert(table_id, commit);
        }

        prepared.policy_changes = self.prepare_cache_policy_changes(tx_state, &blob_ref_changes)?;

        Ok(prepared)
    }

    /// During commit, load and pin the pages and blobs needed for each cache-policy change.
    /// Page loads and memory reservations can still fail here, before committed
    /// rows have changed. Preparation leaves page ownership and blob pin counts
    /// unchanged, so failure needs no reverse conversion: dropping the plans
    /// releases their temporary pins, and rollback restores the policy metadata.
    fn prepare_cache_policy_changes(
        &self,
        tx_state: &TxState,
        blob_ref_changes: &BTreeMap<TableId, BlobRefChanges>,
    ) -> Result<BTreeMap<TableId, PreparedEvictionPolicy>> {
        let mut changes = BTreeMap::new();
        for change in &tx_state.pending_schema_changes {
            let PendingSchemaChange::TableAlterCachePolicy(table_id, _) = change else {
                continue;
            };
            // A table may have several schema changes. Its cached schema holds
            // the final requested policy, so only prepare one conversion.
            let std::collections::btree_map::Entry::Vacant(entry) = changes.entry(*table_id) else {
                continue;
            };
            let Some(table) = self.get_table(*table_id) else {
                // The transaction dropped this table; there is nothing to convert.
                continue;
            };
            let policy = self.page_eviction_policy(table.get_schema());
            let delta = blob_ref_changes.get(table_id);
            let deleted = delta.map(|delta| delta.deleted.as_slice()).unwrap_or_default();
            let inserted = delta.map(|delta| delta.inserted.as_slice()).unwrap_or_default();
            entry.insert(table.prepare_eviction_policy_with_blob_refs(
                self.storage.blobs(),
                policy,
                deleted,
                inserted,
            )?);
        }
        Ok(changes)
    }

    pub(super) fn merge(
        &mut self,
        tx_state: TxState,
        read_sets: ViewReadSets,
        view_instances: ViewInstanceTxState,
        ctx: &ExecutionContext,
    ) -> Result<TxData> {
        let prepared = match self.prepare_merge(&tx_state) {
            Ok(prepared) => prepared,
            Err(error) => {
                self.rollback(tx_state);
                return Err(error);
            }
        };
        let mut tx_data = TxData::default();
        let mut truncates = IntSet::default();

        // The direct path borrows source rows, so keep tx_state and its pages alive
        // until all changes have been applied to the committed tables.
        let commits = if prepared.resident {
            Either::Left(
                tx_state
                    .tx_tables()
                    .map(|tx| (tx.id, Either::Left((tx.deletes, tx.inserts)))),
            )
        } else {
            Either::Right(
                prepared
                    .mutated_tables
                    .into_iter()
                    .map(|(id, commit)| (id, Either::Right(commit))),
            )
        };
        for (table_id, commit) in commits {
            let (table, blob_store, _) = self
                .get_table_and_blob_store_mut(table_id)
                .expect("table must have been created during prepare phase");
            let page_bytes_before = table.page_bytes();

            let applied = match commit {
                Either::Left((deletes, source)) => {
                    let count = deletes.map_or(0, |deletes| deletes.len() as u64);
                    let deletes = deletes.map(|deletes| deletes.iter());
                    PreparedCommit::apply_resident(table, blob_store, count, deletes, source, &tx_state.blob_store)
                }
                Either::Right(commit) => commit.apply(table, blob_store),
            };
            let (deletes, inserts) = applied.into_parts();
            let table_name = &table.get_schema().table_name;

            if !deletes.is_empty() {
                tx_data.set_deletes_for_table(table_id, table_name, deletes);
                let truncated = table.row_count == 0;
                if truncated {
                    truncates.insert(table_id);
                }
            }

            if !inserts.is_empty() {
                tx_data.set_inserts_for_table(table_id, table_name, inserts);
                // If the table has inserted rows, it cannot be truncated.
                // TODO(kim): This should not be possible anymore, because all
                // deletes and inserts are already applied.
                if truncates.contains(&table_id) {
                    truncates.remove(&table_id);
                }
            }

            let page_bytes_after = table.page_bytes();
            if page_bytes_after > page_bytes_before {
                self.add_datastore_page_bytes(page_bytes_after - page_bytes_before);
            } else {
                self.sub_datastore_page_bytes(page_bytes_before - page_bytes_after);
            }
        }

        // Finish cache-policy migrations during commit. The inserts and deletes
        // above have already been applied using each table's old storage policy.
        //
        // Converting a disk table to memory requires direct ownership of its pages.
        // The completed row plans have released their page handles, so conversion
        // can take that ownership after releasing its own preparation pins.
        for (table_id, change) in prepared.policy_changes {
            let (table, blobs, _) = self
                .get_table_and_blob_store_mut(table_id)
                .expect("prepared table exists");
            change.apply(table, blobs);
        }

        // All page mutations have finished, so pinned blob frames no longer
        // need to be pinned by the commit guard.
        drop(prepared.pinned_blobs);

        for PreparedRemovedTable {
            id,
            name,
            rows,
            blob_release,
        } in prepared.removed_tables
        {
            blob_release.apply(self.storage.blobs());
            truncates.insert(id);
            tx_data.set_deletes_for_table(id, &name, rows);
        }

        // Record any truncated tables in the `TxData`.
        tx_data.set_truncates(truncates);

        // Merge read sets from the `MutTxId` into the `CommittedState`.
        // It's important that this happens after applying the changes to `tx_data`,
        // which implies `tx_data` already contains inserts and deletes for view tables
        // so that we can pass updated set of table ids.
        self.merge_read_sets(read_sets);
        self.merge_view_instances(view_instances);

        // Store in `tx_data` which of the updated tables are ephemeral.
        // NOTE: This must be called before `tx_consumes_offset`, so that
        // all-ephemeral transactions do not consume a tx offset.
        tx_data.set_ephemeral_tables(&self.ephemeral_tables);

        // If the TX will be logged, record its projected tx offset,
        // then increment the counter.
        if self.tx_consumes_offset(&tx_data, ctx) {
            tx_data.set_tx_offset(self.next_tx_offset);
            self.next_tx_offset += 1;
        }

        drop(tx_state);
        // Reclaim space used by objects that got orphaned by this transaction.
        self.reclaim_disk_storage();

        Ok(tx_data)
    }

    fn merge_read_sets(&mut self, read_sets: ViewReadSets) {
        self.read_sets.merge(read_sets)
    }

    /// Rolls back the changes immediately made to the committed state during a transaction.
    pub(super) fn rollback(&mut self, mut tx_state: TxState) -> TxOffset {
        // Roll back the changes in the reverse order in which they were made
        // so that the last change is undone first.
        for change in mem::take(&mut tx_state.pending_schema_changes).into_iter().rev() {
            self.rollback_pending_schema_change(change);
        }
        drop(tx_state);
        // Reclaim space used by objects that where spilled to disk during the
        // transaction, but became orphaned due to the transaction being
        // aborted.
        self.reclaim_disk_storage();
        // Reset the tx offset.
        self.next_tx_offset.saturating_sub(1)
    }

    fn rollback_pending_schema_change(&mut self, change: PendingSchemaChange) -> Option<()> {
        use PendingSchemaChange::*;
        match change {
            // An index was removed. Add it back.
            IndexRemoved(table_id, index_id, table_index, index_schema) => {
                let table = self.tables.get_mut(&table_id)?;
                // SAFETY: `table_index` was derived from `table`.
                unsafe { table.add_index(index_id, table_index) };
                table.with_mut_schema(|s| s.update_index(index_schema));
                self.index_id_map.insert(index_id, table_id);
            }
            // An index was added. Remove it.
            IndexAdded(table_id, index_id, pointer_map) => {
                let table = self.tables.get_mut(&table_id)?;
                table.rollback_add_index(index_id, pointer_map);
                table.with_mut_schema(|s| s.remove_index(index_id));
                self.index_id_map.remove(&index_id);
            }
            // An index alias/source-name changed. Change it back.
            IndexAlterSourceName(table_id, index_id, old_alias) => {
                let table = self.tables.get_mut(&table_id)?;
                let mut index_schema = table
                    .get_schema()
                    .indexes
                    .iter()
                    .find(|x| x.index_id == index_id)?
                    .clone();
                index_schema.alias = old_alias;
                table.with_mut_schema(|s| s.update_index(index_schema));
            }
            // A table was renamed. Change its name back.
            TableRename(table_id, old_name) => {
                let table = self.tables.get_mut(&table_id)?;
                table.with_mut_schema(|s| s.table_name = old_name);
            }
            // An index was renamed. Change its name back.
            IndexRename(table_id, index_id, old_name) => {
                let table = self.tables.get_mut(&table_id)?;
                let mut index_schema = table
                    .get_schema()
                    .indexes
                    .iter()
                    .find(|x| x.index_id == index_id)?
                    .clone();
                index_schema.index_name = old_name;
                table.with_mut_schema(|s| s.update_index(index_schema));
            }
            // A table accessor name alias changed. Change it back.
            TableAlterAccessorName(table_id, old_alias) => {
                let table = self.tables.get_mut(&table_id)?;
                table.with_mut_schema(|s| s.alias = old_alias);
            }
            // A column accessor name alias changed. Change it back.
            ColumnAlterAccessorName(table_id, col_id, old_alias) => {
                let table = self.tables.get_mut(&table_id)?;
                table.with_mut_schema(|s| {
                    if let Some(col) = s.columns.iter_mut().find(|x| x.col_pos == col_id) {
                        col.alias = old_alias;
                    }
                });
            }
            // A table was removed. Add it back.
            TableRemoved(table_id, table) => {
                let is_view_table = table.schema.is_view();
                // We don't need to deal with sub-components.
                // That is, we don't need to add back indices and such.
                // Instead, there will be separate pending schema changes like `IndexRemoved`.
                self.add_datastore_page_bytes(table.page_bytes());
                self.tables.insert(table_id, table);

                // Incase, the table was ephemeral, add it back to that set as well.
                if is_view_table {
                    self.ephemeral_tables.insert(table_id);
                }
            }
            // A table was added. Remove it.
            TableAdded(table_id) => {
                // We don't need to deal with sub-components.
                // That is, we don't need to remove indices and such.
                // Instead, there will be separate pending schema changes like `IndexAdded`.
                if let Some(table) = self.tables.remove(&table_id) {
                    self.sub_datastore_page_bytes(table.page_bytes());
                }
                // Incase, the table was ephemeral, remove it from that set as well.
                self.ephemeral_tables.remove(&table_id);
            }
            // A table's access was changed. Change back to the old one.
            TableAlterAccess(table_id, access) => {
                let table = self.tables.get_mut(&table_id)?;
                table.with_mut_schema(|s| s.table_access = access);
            }
            TableAlterCachePolicy(table_id, policy) => {
                let table = self.tables.get_mut(&table_id)?;
                table.with_mut_schema(|schema| schema.cache_policy = policy);
            }
            // A table's primary key was changed. Change back to the old one.
            TableAlterPrimaryKey(table_id, old_pk) => {
                let table = self.tables.get_mut(&table_id)?;
                table.with_mut_schema(|s| s.primary_key = old_pk.and_then(|cl| cl.as_singleton()));
            }
            // A table's outbox metadata changed. Change back to the old one.
            TableAlterOutbox(table_id, old_outbox) => {
                let table = self.tables.get_mut(&table_id)?;
                table.set_outbox(old_outbox);
            }
            // A table's row type was changed. Change back to the old one.
            // The row representation of old rows hasn't changed,
            // so it's safe to not rewrite the rows and merely change the type back.
            TableAlterRowType(table_id, column_schemas) => {
                let table = self.tables.get_mut(&table_id)?;
                // SAFETY:
                // Let the "old" type/schema be the one in `column_schemas`.
                // Let the "new" type/schema be the one used by the table which we are rolling back.
                // There's no need to validate "old",
                // as it was the row type prior to the change which we're rolling back.
                // We can use "old", as this is the commit table,
                // which is immutable to row addition during a transaction,
                // and thus will only have rows compatible with it.
                // The rows in the tx state might not be, as they may use e.g., a new variant.
                // However, we don't care about that, as the tx state is being discarded.
                unsafe { table.change_columns_to_unchecked(column_schemas, |_, _, _| Ok::<_, Infallible>(())) }
                    .unwrap_or_else(|e| match e {});
            }
            ReschemaEventTable(table_id, column_schemas) => {
                let table = self.tables.get_mut(&table_id)?;
                // SAFETY:
                // Same argument as in `TableAlterRowType` applies,
                // except that rather than knowing the types to be compatible, we know the commit table to be empty,
                // so there are no rows or pages to have a conflicting type.
                unsafe { table.change_columns_to_unchecked(column_schemas, |_, _, _| Ok::<_, Infallible>(())) }
                    .unwrap_or_else(|e| match e {});
            }
            // A constraint was removed. Add it back.
            ConstraintRemoved(table_id, constraint_schema, index_ids) => {
                let table = self.tables.get_mut(&table_id)?;
                table.with_mut_schema(|s| s.update_constraint(constraint_schema));
                // If the constraint had unique indices, make them unique again.
                for index_id in index_ids {
                    if let Some(idx) = table.indexes.get_mut(&index_id) {
                        idx.make_unique().expect("rollback: index should have no duplicates");
                    }
                }
                // Forward `drop_constraint` calls `Table::make_index_non_unique`, which
                // rebuilds the pointer map when no unique index remained. Whatever the
                // forward path did, the table invariant "pointer map is present iff no
                // unique index exists" (see `table.rs`) is about to be re-established
                // by the `make_unique` calls above — drop any rebuilt map now.
                // `take_pointer_map` is idempotent: it returns `None` when the map is
                // already absent, so it is safe to call unconditionally.
                table.take_pointer_map();
            }
            // A constraint was added. Remove it.
            ConstraintAdded(table_id, constraint_id, index_ids, pointer_map) => {
                let table = self.tables.get_mut(&table_id)?;
                table.with_mut_schema(|s| s.remove_constraint(constraint_id));
                // If the constraint made indices unique, revert them to non-unique.
                for index_id in index_ids {
                    if let Some(idx) = table.indexes.get_mut(&index_id) {
                        idx.make_non_unique();
                    }
                }
                // Restore the pointer map if it was taken.
                if let Some(pm) = pointer_map {
                    table.restore_pointer_map(pm);
                }
            }
            // A sequence was removed. Add it back.
            SequenceRemoved(table_id, schema) => {
                let table = self.tables.get_mut(&table_id)?;
                table.with_mut_schema(|s| s.update_sequence(schema));
            }
            // A sequence was added. Remove it.
            SequenceAdded(table_id, sequence_id) => {
                let table = self.tables.get_mut(&table_id)?;
                table.with_mut_schema(|s| s.remove_sequence(sequence_id));
            }
        }

        Some(())
    }

    pub(super) fn get_table(&self, table_id: TableId) -> Option<&Table> {
        self.tables.get(&table_id)
    }

    #[allow(clippy::unnecessary_lazy_evaluations)]
    pub fn get_table_and_blob_store(&self, table_id: TableId) -> Result<CommitTableForInsertion<'_>> {
        let table = self
            .get_table(table_id)
            .ok_or_else(|| TableError::IdNotFoundState(table_id))?;
        Ok((table, self.storage.blobs(), &self.index_id_map))
    }

    pub(super) fn get_table_and_blob_store_mut(
        &mut self,
        table_id: TableId,
    ) -> Result<(&mut Table, &BlobSet, &mut IndexIdMap)> {
        // NOTE(centril): `TableError` is a fairly large type.
        // Not making this lazy made `TableError::drop` show up in perf.
        // TODO(centril): Box all the errors.
        #[allow(clippy::unnecessary_lazy_evaluations)]
        let table = self
            .tables
            .get_mut(&table_id)
            .ok_or_else(|| TableError::IdNotFoundState(table_id))?;
        Ok((table, self.storage.blobs(), &mut self.index_id_map))
    }

    pub(super) fn page_eviction_policy(&self, schema: &TableSchema) -> EvictionPolicy {
        // Schema recovery needs system tables to stay in memory.
        if schema.table_type == StTableType::System || schema.cache_policy == TableCachePolicy::RequiredInMemory {
            EvictionPolicy::Never
        } else if schema.cache_policy == TableCachePolicy::RequiredOnDisk {
            EvictionPolicy::Memory
        } else {
            EvictionPolicy::Disk
        }
    }

    pub(super) fn make_table(&self, schema: Arc<TableSchema>) -> Table {
        let policy = self.page_eviction_policy(&schema);
        Self::configure_memory_limit(Table::new(
            schema,
            SquashedOffset::COMMITTED_STATE,
            self.storage.pages().clone(),
            policy,
        ))
    }

    fn configure_memory_limit(table: Table) -> Table {
        // Allow connection and cache-policy bookkeeping to exceed the memory limit.
        // These allocations still contribute to budget usage.
        //
        // Why do we have exemptions for these tables specifically?
        //
        // Hitting the memory limit shouldn't block client connections,
        // so we exempt `st_client` and `st_connection_credentials`.
        //
        // Once a module has reached or exceeded the memory limit,
        // you should also be able to update your module to use more disk or object tables
        // as a way to evict pages from memory and get memory back inside the budget.
        // That's why we exempt `st_module` and `st_table_cache_policy`.
        if matches!(
            table.schema.table_id,
            ST_CLIENT_ID | ST_CONNECTION_CREDENTIALS_ID | ST_MODULE_ID | ST_TABLE_CACHE_POLICY_ID
        ) {
            table.with_memory_limit_exemption()
        } else {
            table
        }
    }

    pub(super) fn create_table(&mut self, table_id: TableId, schema: Arc<TableSchema>) {
        self.tables.insert(table_id, self.make_table(schema));
    }

    pub(super) fn get_table_and_blob_store_or_create<'this>(
        &'this mut self,
        table_id: TableId,
        schema: &Arc<TableSchema>,
    ) -> (&'this mut Table, &'this BlobSet) {
        let page_manager = self.storage.pages().clone();
        let policy = self.page_eviction_policy(schema);
        let table = self.tables.entry(table_id).or_insert_with(|| {
            Self::configure_memory_limit(Table::new(
                schema.clone(),
                SquashedOffset::COMMITTED_STATE,
                page_manager,
                policy,
            ))
        });
        (table, self.storage.blobs())
    }

    /// Returns an iterator over all persistent tables (i.e., non-ephemeral tables)
    #[cfg(feature = "durability")]
    pub(super) fn persistent_tables_and_blob_store(&mut self) -> (impl Iterator<Item = &mut Table>, &BlobSet) {
        (
            self.tables
                .iter_mut()
                .filter(|(table_id, _)| !self.ephemeral_tables.contains(*table_id))
                .map(|(_, table)| table),
            self.storage.blobs(),
        )
    }

    #[cfg(feature = "metrics")]
    pub fn report_data_size(&self, database_identity: Identity) {
        use crate::db_metrics::data_size::DATA_SIZE_METRICS;

        for (_, table) in &self.tables {
            let table_name = &table.schema.table_name;
            DATA_SIZE_METRICS
                .data_size_table_num_rows
                .with_label_values(&database_identity, table_name)
                .set(table.num_rows() as _);
            DATA_SIZE_METRICS
                .data_size_table_bytes_used_by_rows
                .with_label_values(&database_identity, table_name)
                .set(table.bytes_used_by_rows() as _);
            DATA_SIZE_METRICS
                .data_size_table_num_rows_in_indexes
                .with_label_values(&database_identity, table_name)
                .set(table.num_rows_in_indexes() as _);
            DATA_SIZE_METRICS
                .data_size_table_bytes_used_by_index_keys
                .with_label_values(&database_identity, table_name)
                .set(table.bytes_used_by_index_keys() as _);
        }

        DATA_SIZE_METRICS
            .data_size_blob_store_num_blobs
            .with_label_values(&database_identity)
            .set(self.storage.blobs().num_blobs() as _);
        DATA_SIZE_METRICS
            .data_size_blob_store_bytes_used_by_blobs
            .with_label_values(&database_identity)
            .set(self.storage.blobs().bytes_used_by_blobs() as _);

        // Billing meters these, so they follow `st_file` rather than the object store: a file is
        // counted at its full size even when another file shares its content.
        // If the totals can't be read, the gauges keep their last value rather than under-billing.
        match self.file_storage() {
            Ok(totals) => {
                DATA_SIZE_METRICS
                    .data_size_file_storage_num_files
                    .with_label_values(&database_identity)
                    .set(i64::try_from(totals.num_files).unwrap_or(i64::MAX));
                DATA_SIZE_METRICS
                    .data_size_file_storage_bytes_used_by_files
                    .with_label_values(&database_identity)
                    .set(i64::try_from(totals.bytes_used_by_files).unwrap_or(i64::MAX));
            }
            Err(error) => log::warn!("could not read File Storage totals: {error}"),
        }
    }

    /// The committed `st_file_storage` totals: zeros if there's no row, or no table yet in a database
    /// restored from a snapshot taken before it existed.
    #[cfg(feature = "metrics")]
    fn file_storage(&self) -> Result<crate::system_tables::StFileStorageRow> {
        let Some(mut rows) = self.table_scan(ST_FILE_STORAGE_ID) else {
            return Ok(Default::default());
        };
        let Some(row) = rows.next().transpose()? else {
            return Ok(Default::default());
        };
        let totals = crate::system_tables::StFileStorageRow::try_from(row)?;
        assert!(rows.next().is_none(), "`st_file_storage` holds a single row");
        Ok(totals)
    }

    /// Evict live objects when under budget pressure, and reclaim space used by
    /// orphaned objects.
    #[cfg(feature = "durability")]
    pub(super) fn trim(&self) -> std::result::Result<(), crate::error::TrimTableError> {
        self.storage.trim().map(drop).map_err(Into::into)
    }

    /// Reclaim space used by orphaned objects.
    pub(super) fn reclaim_disk_storage(&self) {
        if let Err(e) = self.storage.reclaim_local() {
            log::warn!("failed to reclaim unreferenced object from disk storage: {e}")
        };
    }
}

pub(super) type CommitTableForInsertion<'a> = (&'a Table, &'a BlobSet, &'a IndexIdMap);

/// Blob reference changes collected while preparing a policy change migration.
struct BlobRefChanges {
    deleted: Vec<BlobHash>,
    inserted: Vec<BlobHash>,
}

pub(super) struct PreparedMerge {
    resident: bool,
    mutated_tables: BTreeMap<TableId, PreparedCommit>,
    removed_tables: Vec<PreparedRemovedTable>,
    pinned_blobs: Box<[BlobHandle]>,
    policy_changes: BTreeMap<TableId, PreparedEvictionPolicy>,
}

struct PreparedRemovedTable {
    id: TableId,
    name: TableName,
    rows: Arc<[ProductValue]>,
    blob_release: PreparedBlobRelease,
}

impl PreparedMerge {
    fn with_pinned_blobs(pinned_blobs: Box<[BlobHandle]>) -> Self {
        Self {
            mutated_tables: <_>::default(),
            removed_tables: <_>::default(),
            policy_changes: <_>::default(),
            pinned_blobs,
            resident: false,
        }
    }

    fn insert(&mut self, table: TableId, commit: PreparedCommit) -> bool {
        self.mutated_tables.insert(table, commit).is_none()
    }
}
