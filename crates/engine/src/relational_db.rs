use crate::durability::{request_durability, spawn_close as spawn_durability_close};
use crate::error::{DBError, RestoreSnapshotError};
use crate::files::{DatabaseFiles, FilePersistingDurability};
use crate::metrics::ExecutionCounters;
use crate::metrics::ENGINE_METRICS;
use crate::persistence::Persistent;
use crate::resource::{DatabaseMemoryType, MemoryObservation, MemoryObserver};
use crate::util::asyncify;
use crate::MetricsRecorderQueue;
use anyhow::{anyhow, Context};
use core::fmt;
use enum_map::EnumMap;
use spacetimedb_commitlog::payload::txdata::{Mutations, Ops};
use spacetimedb_commitlog::repo::OnNewSegmentFn;
use spacetimedb_commitlog::{self as commitlog, SizeOnDisk};
use spacetimedb_data_structures::map::HashSet;
use spacetimedb_datastore::db_metrics::DB_METRICS;
use spacetimedb_datastore::error::{DatastoreError, TableError, ViewError};
use spacetimedb_datastore::execution_context::{ReducerContext, Workload, WorkloadType};
use spacetimedb_datastore::locking_tx_datastore::datastore::TxMetrics;
use spacetimedb_datastore::locking_tx_datastore::state_view::{
    IterByColEqMutTx, IterByColRangeMutTx, IterMutTx, StateView, TableScanIter,
};
use spacetimedb_datastore::locking_tx_datastore::{
    ApplyHistoryCounters, IndexScanPointOrRange, MutTxId, TxId, ViewCallInfo,
};
use spacetimedb_datastore::system_tables::{
    system_tables, StModuleRow, StOutboundStreamRow, ST_CLIENT_ID, ST_CONNECTION_CREDENTIALS_ID, ST_OUTBOUND_STREAM_ID,
    ST_VIEW_SUB_ID,
};
use spacetimedb_datastore::system_tables::{StFields, StVarFields, StVarName, StVarRow, ST_MODULE_ID, ST_VAR_ID};
use spacetimedb_datastore::traits::{
    InsertFlags, IsolationLevel, Metadata, MutTx as _, MutTxDatastore, Program, RowTypeForTable, Tx as _, TxDatastore,
    UpdateFlags,
};
use spacetimedb_datastore::{
    locking_tx_datastore::{
        datastore::Locking,
        state_view::{IterByColEqTx, IterByColRangeTx},
    },
    traits::TxData,
};
use spacetimedb_durability::local::LocalHistory;
use spacetimedb_durability::{self as durability, History, Transaction};
use spacetimedb_lib::bsatn::ToBsatn;
use spacetimedb_lib::db::auth::StAccess;
use spacetimedb_lib::db::raw_def::v9::{btree, RawModuleDefV9Builder, RawSql};
use spacetimedb_lib::st_var::StVarValue;
use spacetimedb_lib::ConnectionId;
use spacetimedb_lib::Identity;
use spacetimedb_paths::server::{ReplicaDir, SnapshotsPath};
use spacetimedb_primitives::*;
use spacetimedb_runtime::sync::watch;
use spacetimedb_runtime::Handle;
use spacetimedb_sats::memory_usage::MemoryUsage;
use spacetimedb_sats::raw_identifier::RawIdentifier;
use spacetimedb_sats::{AlgebraicType, AlgebraicValue, ProductType, ProductValue};
use spacetimedb_schema::def::{ModuleDef, TableDef, ViewDef};
use spacetimedb_schema::identifier::NamespacePath;
use spacetimedb_schema::reducer_name::ReducerName;
use spacetimedb_schema::schema::{
    ColumnSchema, ConstraintSchema, IndexSchema, RowLevelSecuritySchema, Schema, SequenceSchema, TableCachePolicy,
    TableSchema, VIEW_ARG_HASH_COL,
};
use spacetimedb_schema::table_name::TableName;
use spacetimedb_snapshot::{DynSnapshotRepo, ReconstructedSnapshot, SnapshotError, SnapshotRepository};
use spacetimedb_table::indexes::RowPointer;
use spacetimedb_table::page_pool::PagePool;
use spacetimedb_table::table::RowRef;
use spacetimedb_table::table_index::IndexKey;
use spacetimedb_table::tiered::TieredStorageConfig;
use std::borrow::Cow;
use std::io;
use std::ops::RangeBounds;
use std::sync::Arc;

pub use super::persistence::{DiskSizeFn, Durability, Persistence};
pub use super::snapshot::SnapshotWorker;
pub use durability::{DurableOffset, TxOffset};

// NOTE(cloutiertyler): We should be using the associated types, but there is
// a bug in the Rust compiler that prevents us from doing so.
pub type MutTx = MutTxId; //<Locking as spacetimedb_datastore::traits::MutTx>::MutTx;
pub type Tx = TxId; //<Locking as spacetimedb_datastore::traits::Tx>::Tx;

type RowCountFn = Arc<dyn Fn(TableId, &str) -> i64 + Send + Sync>;

/// The type of transactions committed by [RelationalDB].
pub type Txdata = commitlog::payload::Txdata<ProductValue>;

/// We've added a module version field to the system tables, but we don't yet
/// have the infrastructure to support multiple versions.
/// All modules are currently locked to this version, but this will be
/// relaxed post 1.0.
pub const ONLY_MODULE_VERSION: &str = "0.0.1";

/// The set of clients considered connected to the database.
///
/// A client is considered connected if there exists a corresponding row in the
/// `st_clients` system table.
///
/// If rows exist in `st_clients` upon [`RelationalDB::open`], the database was
/// not shut down gracefully. Such "dangling" clients should be removed by
/// calling [`crate::host::ModuleHost::call_identity_connected_disconnected`]
/// for each entry in [`ConnectedClients`].
pub type ConnectedClients = HashSet<(Identity, ConnectionId)>;

/// The database owner supplied by the host at startup.
#[derive(Clone, Copy)]
pub struct OwnerIdentity {
    pub identity: Identity,
    must_match_publisher: bool,
}

impl OwnerIdentity {
    /// Create a new owner identity from the given `identity`.
    ///
    /// By default, the identity must be the same as the original publisher of
    /// the database. This is checked at startup.
    pub fn new(identity: Identity) -> Self {
        Self {
            identity,
            must_match_publisher: true,
        }
    }

    /// Configure whether this owner identity must match the persistent original
    /// publisher of the database.
    pub fn with_publisher_check(self, must_match: bool) -> Self {
        Self {
            must_match_publisher: must_match,
            ..self
        }
    }
}

impl From<Identity> for OwnerIdentity {
    fn from(identity: Identity) -> Self {
        Self::new(identity)
    }
}

impl fmt::Display for OwnerIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.identity.fmt(f)
    }
}

pub struct RelationalDB {
    database_identity: Identity,
    owner_identity: Identity,

    inner: Locking,
    durability: Option<Arc<Durability>>,
    durability_runtime: Option<Handle>,
    snapshot_worker: Option<SnapshotWorker>,
    /// File Storage, if this database supports it.
    files: Option<Arc<DatabaseFiles>>,

    row_count_fn: RowCountFn,
    /// Function to determine the durable size on disk.
    /// `Some` if `durability` is `Some`, `None` otherwise.
    disk_size_fn: Option<DiskSizeFn>,

    /// A map from workload types to their cached prometheus counters.
    workload_type_to_exec_counters: Arc<EnumMap<WorkloadType, ExecutionCounters>>,

    /// An async queue for recording transaction metrics off the main thread
    metrics_recorder_queue: Option<MetricsRecorderQueue>,

    /// An observer for memory usage changes in this database.
    memory_observer: Arc<dyn MemoryObserver>,
}

/// Perform a snapshot every `SNAPSHOT_FREQUENCY` transactions.
// TODO(config): Allow DBs to specify how frequently to snapshot.
// TODO(bikeshedding): Snapshot based on number of bytes written to commitlog, not tx offsets.
//
// NOTE: Replicas must agree on the snapshot frequency. By making them consult
// this value, later introduction of dynamic configuration will allow the
// compiler to find external dependencies.
pub const SNAPSHOT_FREQUENCY: u64 = 1_000_000;

impl std::fmt::Debug for RelationalDB {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RelationalDB")
            .field("identity", &self.database_identity)
            .finish()
    }
}

impl Drop for RelationalDB {
    fn drop(&mut self) {
        // Stop background file uploads; whatever is still staged is persisted when the database next opens.
        if let Some(files) = &self.files {
            files.shut_down();
        }
        // Attempt to flush the outstanding transactions.
        if let (Some(durability), Some(runtime)) = (self.durability.take(), self.durability_runtime.take()) {
            spawn_durability_close(durability, &runtime, self.database_identity);
        }
    }
}

impl RelationalDB {
    fn new(
        database_identity: Identity,
        owner_identity: Identity,
        inner: Locking,
        persistence: Option<Persistent>,
        metrics_recorder_queue: Option<MetricsRecorderQueue>,
    ) -> Self {
        let workload_type_to_exec_counters =
            Arc::new(EnumMap::from_fn(|ty| ExecutionCounters::new(&ty, &database_identity)));
        let (durability, disk_size_fn, snapshot_worker, durability_runtime, files) = Persistent::unzip(persistence);
        // Files need durability: a reducer's files are staged in the commitlog until persisted.
        let files = files.filter(|_| durability.is_some());
        let durability = match (durability, &files, &durability_runtime) {
            (Some(durability), Some(files), Some(runtime)) => Some(Arc::new(FilePersistingDurability::new(
                durability,
                files.clone(),
                runtime.clone(),
            )) as Arc<Durability>),
            (durability, ..) => durability,
        };

        Self {
            inner,
            durability,
            durability_runtime,
            snapshot_worker,
            files,

            database_identity,
            owner_identity,

            row_count_fn: default_row_count_fn(database_identity),
            disk_size_fn,

            workload_type_to_exec_counters,
            metrics_recorder_queue,
            memory_observer: Arc::new(()),
        }
    }

    pub fn with_memory_observer(mut self, memory_observer: Arc<dyn MemoryObserver>) -> Self {
        self.memory_observer = memory_observer;
        self.observe_datastore_memory(self.inner.datastore_memory_bytes());
        self
    }

    fn observe_datastore_memory(&self, bytes: u64) {
        self.memory_observer.memory_observed(MemoryObservation {
            database_identity: self.database_identity,
            kind: DatabaseMemoryType::Datastore,
            bytes,
        });
    }

    /// Open a database, which may or may not already exist.
    ///
    /// # Initialization
    ///
    /// When this method returns, the internal state of the database has been
    /// initialized with nothing written to disk (regardless of the `durability`
    /// setting).
    ///
    /// This allows to hand over a pointer to the database to a [`ModuleHost`][ModuleHost]
    /// for initialization, which will call [`Self::set_initialized`],
    /// initializing the database's [`Metadata`] transactionally.
    ///
    /// If, however, a non-empty `history` was supplied, [`Metadata`] will
    /// already be be set. In this case, i.e. if either [`Self::metadata`] or
    /// [`Self::program_bytes`] return a `Some` value, [`Self::set_initialized`]
    /// should _not_ be called.
    ///
    /// Sometimes, one may want to obtain a database without a module (e.g. for
    /// testing). In this case, **always** call [`Self::set_initialized`],
    /// supplying a zero `program_hash` and empty `program_bytes`.
    ///
    /// # Parameters
    ///
    /// - `root`
    ///
    ///   The database directory. Does not need to exist.
    ///
    ///   Note that, even if no `durability` is supplied, the directory will be
    ///   created and equipped with an advisory lock file.
    ///
    /// - `database_identity`
    ///
    ///   The [`Identity`] of the database.
    ///
    ///   An error is returned if the database already exists, but has a
    ///   different identity.
    ///   If it is a new database, the identity is stored in the database's
    ///   system tables upon calling [`Self::set_initialized`].
    ///
    /// - `owner_identity`
    ///
    ///   The [`OwnerIdentity`] of the database's owner.
    ///
    ///   If it is a new database, the identity is stored in the database's
    ///   system tables as the original publisher upon calling
    ///   [`Self::set_initialized`]. It is not updated when the owner changes.
    ///
    ///   Note that [`OwnerIdentity`] enforces that the owner equals the
    ///   publisher, unless configured not to.
    ///
    /// - `history`
    ///
    ///   The [`durability::History`] to restore the database from.
    ///
    ///   If using local durability, this must be a pointer to the same object.
    ///   [`durability::EmptyHistory`] can be used to start from an empty history.
    ///
    /// - `durability`
    ///
    ///   The [`Durability`] implementation to use, along with a [`DiskSizeFn`]
    ///   reporting its size on disk. The [`DiskSizeFn`] must report zero if
    ///   this database is a follower instance.
    ///
    ///   `None` may be passed to obtain an in-memory only database.
    ///
    /// - `snapshot_repo`
    ///
    ///   The [`SnapshotRepo`] which stores snapshots of this database.
    ///   This is only meaningful if `history` and `durability` are also supplied.
    ///   If restoring from an existing database, the `snapshot_repo` must
    ///   store views of the same sequence of TXes as the `history`.
    ///
    /// - `metrics_recorder_queue`
    ///
    ///   The send side of a queue for recording transaction metrics.
    ///
    /// # Return values
    ///
    /// Alongside `Self`, [`ConnectedClients`] is returned, which is the set of
    /// clients considered connected at the given snapshot and `history`.
    ///
    /// If [`ConnectedClients`] is non-empty, the database did not shut down
    /// gracefully. The caller is responsible for disconnecting the clients.
    ///
    /// [ModuleHost]: crate::host::module_host::ModuleHost
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        database_identity: Identity,
        owner_identity: OwnerIdentity,
        history: impl durability::History<TxData = Txdata>,
        persistence: Persistence,
        metrics_recorder_queue: Option<MetricsRecorderQueue>,
    ) -> Result<(Self, ConnectedClients), DBError> {
        // Persisted transactions must be recoverable even if the memory limit
        // was lowered below the size of required-in-memory data. Keep startup
        // migrations and reads in the same scope so they cannot block recovery.
        let budget = persistence.table_storage.resident_budget.clone();
        let (db, connected_clients) = budget.with_hard_limit_suspended(|| {
            Self::open_recovering(
                database_identity,
                owner_identity,
                history,
                persistence,
                metrics_recorder_queue,
            )
        })?;
        db.trim_after_recovery();
        Ok((db, connected_clients))
    }

    fn open_recovering(
        database_identity: Identity,
        owner_identity: OwnerIdentity,
        history: impl durability::History<TxData = Txdata>,
        persistence: Persistence,
        metrics_recorder_queue: Option<MetricsRecorderQueue>,
    ) -> Result<(Self, ConnectedClients), DBError> {
        log::trace!("[{database_identity}] DATABASE: OPEN");

        let Persistence {
            persistent,
            table_storage,
        } = persistence;

        // Check the latest durable TX and restore from a snapshot no newer than it,
        // so that you drop TXes which were committed but not durable before the restart.
        // TODO: delete or mark as invalid snapshots newer than this.
        let durable_tx_offset = persistent
            .as_ref()
            .map(|p| p.durability.durable_tx_offset().get())
            .transpose()?
            .flatten();
        let (min_commitlog_offset, max_commitlog_offset) = history.tx_range_hint();

        log::info!("[{database_identity}] DATABASE: durable_tx_offset is {durable_tx_offset:?}");

        let start_time = std::time::Instant::now();

        let snapshot_repo = Persistent::snapshots(&persistent).map(|worker| worker.snapshot_repo());
        let inner = Self::restore_from_snapshot_or_bootstrap(
            database_identity,
            snapshot_repo.as_deref(),
            durable_tx_offset,
            min_commitlog_offset,
            table_storage,
        )?;
        // Sanity check because the snapshot worker could've been used before.
        if let Some(snapshot_worker) = Persistent::snapshots(&persistent) {
            debug_assert!(
                snapshot_worker.snapshot_repo().database_identity() == database_identity,
                "snapshot repo does not match database identity",
            );
            snapshot_worker.set_state(inner.committed_state.clone());
        }

        apply_history(&inner, database_identity, history)?;

        let elapsed_time = start_time.elapsed();
        ENGINE_METRICS
            .replay_total_time_seconds
            .with_label_values(&database_identity)
            .set(elapsed_time.as_secs_f64());

        let db = Self::new(
            database_identity,
            owner_identity.identity,
            inner,
            persistent,
            metrics_recorder_queue,
        );
        if max_commitlog_offset.is_none() {
            db.persist_system_table_schemas_to_empty_commitlog()?;
        }
        db.migrate_system_tables()?;

        if let Some(meta) = db.metadata()? {
            if meta.database_identity != database_identity {
                return Err(anyhow!(
                    "mismatched database identity: {} != {}",
                    meta.database_identity,
                    database_identity
                )
                .into());
            }
            if owner_identity.must_match_publisher && meta.owner_identity != owner_identity.identity {
                return Err(anyhow!(
                    "mismatched owner identity: {} != {}",
                    meta.owner_identity,
                    owner_identity.identity
                )
                .into());
            }
        }
        let connected_clients = db.connected_clients()?;

        Ok((db, connected_clients))
    }

    fn trim_after_recovery(&self) {
        // Recovery is complete and the allocation limit is enforced again.
        // Failed eviction must leave the reconstructed database available.
        if let Err(error) = self.inner.trim() {
            log::warn!(
                "[{}] cache eviction after recovery failed: {error:#}",
                self.database_identity
            );
        }
    }

    /// Shut down the database, without dropping it.
    ///
    /// If the database is in-memory only, this does nothing.
    /// Otherwise, it instructs the durability layer to shut down
    /// and waits until all outstanding transactions are reported as durable.
    ///
    /// After calling this method, calling [Self::commit_tx_downgrade] or
    /// [Self::commit_tx] will panic.
    ///
    /// Returns `None` if the database is in-memory only,
    /// or nothing has been durably persisted yet.
    ///
    /// Returns the durable [TxOffset] in a `Some` otherwise.
    pub async fn shutdown(&self) -> Option<TxOffset> {
        // File maintenance commits, which panics once the durability is closed.
        if let Some(files) = &self.files {
            files.shut_down();
        }
        if let Some(durability) = &self.durability {
            return durability.close().await;
        }

        None
    }

    /// Create any system tables that are missing from the datastore.
    ///
    /// This runs during database startup, *after* `restore_from_snapshot` and `apply_history`
    /// have reconstructed the committed state from persisted data. Older snapshots may predate
    /// the introduction of newer system tables (e.g. `st_event_table`, `st_view`), so those
    /// tables won't exist in the restored state. This method fills them in.
    ///
    /// Because of this ordering, code that runs during snapshot restoration
    /// (such as `schema_for_table_raw`) must tolerate missing system tables gracefully
    /// — they will be created here shortly after.
    fn migrate_system_tables(&self) -> Result<(), DBError> {
        let mut tx = self.begin_mut_tx(IsolationLevel::Serializable, Workload::Internal);
        for schema in system_tables() {
            if !self.table_id_exists_mut(&tx, &schema.table_id) {
                log::info!(
                    "[{}] DATABASE: adding missing system table {}",
                    self.database_identity,
                    schema.table_name
                );
                // `create_sequence` matches the initial allocation in `bootstrap_system_tables`.
                // Replay still repairs duplicate sequence rows written by older migrations.
                let _ = self.create_table(&mut tx, schema.clone())?;
            }
        }
        let _ = self.commit_tx(tx)?;
        self.inner.assert_system_tables_match()?;
        Ok(())
    }

    /// If we have a durability layer, and we have no commits yet, persist the
    /// system table schemas to the commitlog, so that replay will be aware of them.
    /// This ensures that we can add new system tables while being able to roll back
    /// to previous code versions before the new system tables were added.
    ///
    /// Persist the built-in system table schema rows before the first ordinary
    /// transaction in a new durable database.
    ///
    /// [`Locking::bootstrap`] has already installed these rows in memory
    /// outside a transaction. This method writes a synthetic durable
    /// transaction for that already-applied state, so replay from offset 0 can
    /// learn the schemas of system tables which are newer than the replaying
    /// binary. Existing databases are left alone because offset 0 has already
    /// been consumed.
    fn persist_system_table_schemas_to_empty_commitlog(&self) -> Result<(), DBError> {
        let Some(durability) = &self.durability else {
            return Ok(());
        };
        let system_schema_rows = self.inner.committed_system_table_schema_rows()?;
        let Some(tx_offset) = self.inner.reserve_system_schema_bootstrap_tx_offset() else {
            return Ok(());
        };

        let mut rows_by_table = std::collections::BTreeMap::<_, Vec<_>>::new();
        for (table_id, row) in system_schema_rows {
            rows_by_table.entry(table_id).or_default().push(row);
        }
        let inserts: Box<[_]> = rows_by_table
            .into_iter()
            .map(|(table_id, rows)| Ops {
                table_id,
                rowdata: rows.into(),
            })
            .collect();

        let txdata = Txdata {
            inputs: None,
            outputs: None,
            mutations: Some(Mutations {
                inserts,
                deletes: Box::new([]),
                truncates: Box::new([]),
            }),
        };

        durability.append_tx(Box::new(move || Transaction {
            offset: tx_offset,
            txdata,
        }));
        Ok(())
    }

    /// Mark the database as initialized with the given module parameters.
    ///
    /// Records the database's identity, owner and module parameters in the
    /// system tables. The transactional context is supplied by the caller.
    ///
    /// It is an error to call this method on an already-initialized database.
    ///
    /// See [`Self::open`] for further information.
    pub fn set_initialized(&self, tx: &mut MutTx, program: Program) -> Result<(), DBError> {
        log::trace!(
            "[{}] DATABASE: set initialized owner={} program_hash={}",
            self.database_identity,
            self.owner_identity,
            program.hash
        );

        // Probably a bug: the database is already initialized.
        // Ignore if it would be a no-op.
        if let Some(meta) = self.inner.metadata_mut_tx(tx)? {
            if program.hash == meta.program_hash && self.database_identity == meta.database_identity {
                return Ok(());
            }
            return Err(anyhow!("database {} already initialized", self.database_identity).into());
        }
        let row = StModuleRow {
            database_identity: self.database_identity.into(),
            owner_identity: self.owner_identity.into(),

            program_kind: program.kind,
            program_hash: program.hash,
            program_bytes: program.bytes,
            module_version: ONLY_MODULE_VERSION.into(),
        };
        Ok(tx.insert_via_serialize_bsatn(ST_MODULE_ID, &row).map(drop)?)
    }

    /// Obtain the [`Metadata`] of this database.
    ///
    /// `None` if the database is not yet fully initialized.
    pub fn metadata(&self) -> Result<Option<Metadata>, DBError> {
        Ok(self.with_read_only(Workload::Internal, |tx| self.inner.metadata(tx))?)
    }

    /// Obtain the module associated with this database.
    ///
    /// `None` if the database is not yet fully initialized.
    /// Note that a `Some` result may yield an empty slice.
    pub fn program(&self) -> Result<Option<Program>, DBError> {
        Ok(self.with_read_only(Workload::Internal, |tx| self.inner.program(tx))?)
    }

    /// Obtain the module associated with this database and the transaction
    /// offset visible to the read.
    ///
    /// Waiting for the returned offset to become durable proves that the
    /// `st_module` row observed by this read is durable.
    pub fn program_with_tx_offset(&self) -> Result<(Option<Program>, TxOffset), DBError> {
        self.with_read_only(Workload::Internal, |tx| {
            let program = self.inner.program(tx)?;
            let tx_offset = tx.tx_offset().into_inner().saturating_sub(1);
            Ok((program, tx_offset))
        })
    }

    /// Read the set of clients currently connected to the database.
    pub fn connected_clients(&self) -> Result<ConnectedClients, DBError> {
        self.with_read_only(Workload::Internal, |tx| {
            self.inner
                .connected_clients(tx)?
                .collect::<Result<ConnectedClients, _>>()
        })
        .map_err(DBError::from)
    }

    /// Update the module associated with this database.
    ///
    /// The caller must ensure that:
    ///
    /// - `program.hash` is the [`Hash`] over `program.bytes`.
    /// - `program.bytes` is a valid module acc. to `program.host_type`.
    /// - the schema updates contained in the module have been applied within
    ///   the transactional context `tx`.
    /// - the `__init__` reducer contained in the module has been executed
    ///   within the transactional context `tx`.
    pub fn update_program(&self, tx: &mut MutTx, program: Program) -> Result<(), DBError> {
        Ok(self.inner.update_program(tx, program)?)
    }

    fn restore_from_snapshot_or_bootstrap(
        database_identity: Identity,
        snapshot_repo: Option<&DynSnapshotRepo>,
        durable_tx_offset: Option<TxOffset>,
        min_commitlog_offset: TxOffset,
        storage_config: TieredStorageConfig,
    ) -> Result<Locking, RestoreSnapshotError> {
        // Try to load the `ReconstructedSnapshot` at `snapshot_offset`.
        fn try_load_snapshot(
            database_identity: &Identity,
            snapshot_repo: &DynSnapshotRepo,
            snapshot_offset: TxOffset,
            page_pool: &PagePool,
        ) -> Result<ReconstructedSnapshot, Box<SnapshotError>> {
            fn u64_to_i64(value: u64) -> i64 {
                value.min(i64::MAX as u64) as i64
            }

            log::info!("[{database_identity}] DATABASE: restoring snapshot of tx_offset {snapshot_offset}");
            let start = std::time::Instant::now();

            let snapshot = snapshot_repo
                .read_snapshot(snapshot_offset, page_pool)
                .map_err(Box::new)?;

            let elapsed_time = start.elapsed();

            ENGINE_METRICS
                .replay_snapshot_num_absent_pages
                .with_label_values(database_identity)
                .set(u64_to_i64(snapshot.read_metrics.absent_pages));

            for (kind, metrics) in snapshot.read_metrics.iter() {
                ENGINE_METRICS
                    .replay_snapshot_read_time_seconds
                    .with_label_values(database_identity, kind)
                    .set(metrics.read_time.as_secs_f64());
                ENGINE_METRICS
                    .replay_snapshot_num_objects_read
                    .with_label_values(database_identity, kind)
                    .set(u64_to_i64(metrics.files));
                ENGINE_METRICS
                    .replay_snapshot_bytes_read_from_disk
                    .with_label_values(database_identity, kind)
                    .set(u64_to_i64(metrics.disk_bytes));
                ENGINE_METRICS
                    .replay_snapshot_read_hash_seconds
                    .with_label_values(database_identity, kind)
                    .set(metrics.hash_time.as_secs_f64());
            }

            log::info!(
                "[{database_identity}] DATABASE: read snapshot of tx_offset {snapshot_offset} in {elapsed_time:?}",
            );

            Ok(snapshot)
        }

        // Do restore a `Locking` from the `ReconstructedSnapshot`.
        fn restore_from_snapshot(
            database_identity: &Identity,
            snapshot: ReconstructedSnapshot,
            config: TieredStorageConfig,
        ) -> Result<Locking, Box<DBError>> {
            let start = std::time::Instant::now();
            let snapshot_offset = snapshot.tx_offset;
            Locking::restore_from_snapshot(snapshot, config)
                .inspect(|_| {
                    let elapsed_time = start.elapsed();

                    ENGINE_METRICS.replay_snapshot_restore_time_seconds.with_label_values(database_identity).set(elapsed_time.as_secs_f64());

                    log::info!(
                        "[{database_identity}] DATABASE: restored from snapshot of tx_offset {snapshot_offset} in {elapsed_time:?}",
                    )
                })
                .inspect_err(|e| {
                    log::warn!(
                        "[{database_identity}] DATABASE: failed to restore snapshot of tx_offset {snapshot_offset}: {e}"
                    )
                })
                .map_err(DBError::from)
                .map_err(Box::new)
        }

        // `true` if the `SnapshotError` can be considered transient.
        // It is not transient if it has to do with hash verification,
        // deserialization or the snapshot format itself.
        fn is_transient_error(e: &SnapshotError) -> bool {
            match e {
                SnapshotError::Open(_)
                | SnapshotError::WriteObject { .. }
                | SnapshotError::ReadObject { .. }
                | SnapshotError::Serialize { .. }
                | SnapshotError::Incomplete { .. }
                | SnapshotError::NotDirectory { .. }
                | SnapshotError::Lockfile(_)
                | SnapshotError::Io(_) => true,

                SnapshotError::HashMismatch { .. }
                | SnapshotError::Deserialize { .. }
                | SnapshotError::BadMagic { .. }
                | SnapshotError::BadVersion { .. } => false,

                SnapshotError::Page(inner) => inner.is_transient(),
                SnapshotError::Blob(inner) => inner.is_transient(),
                SnapshotError::ObjectStore(inner) => inner.is_transient(),
            }
        }

        if let Some((snapshot_repo, durable_tx_offset)) = snapshot_repo.zip(durable_tx_offset) {
            // Mark any newer snapshots as invalid, as the history past
            // `durable_tx_offset` may have been reset and thus diverge from
            // any snapshots taken earlier.
            snapshot_repo
                .invalidate_newer_snapshots(durable_tx_offset)
                .map_err(|e| RestoreSnapshotError::Invalidate {
                    offset: durable_tx_offset,
                    source: Box::new(e),
                })?;

            // Try to restore from any snapshot that was taken within the
            // range `(min_commitlog_offset + 1)..=durable_tx_offset`.
            let mut upper_bound = durable_tx_offset;
            while let Some(snapshot_offset) = snapshot_repo
                .latest_snapshot_older_than(upper_bound)
                .map_err(Box::new)?
            {
                if min_commitlog_offset > 0 && min_commitlog_offset > snapshot_offset + 1 {
                    log::debug!("snapshot_offset={snapshot_offset} min_commitlog_offset={min_commitlog_offset}");
                    break;
                }
                match try_load_snapshot(
                    &database_identity,
                    snapshot_repo,
                    snapshot_offset,
                    &storage_config.page_pool,
                ) {
                    Ok(snapshot) if snapshot.database_identity != database_identity => {
                        return Err(RestoreSnapshotError::IdentityMismatch {
                            expected: database_identity,
                            actual: snapshot.database_identity,
                        });
                    }
                    Ok(snapshot) => {
                        return restore_from_snapshot(&database_identity, snapshot, storage_config)
                            .map_err(RestoreSnapshotError::Datastore);
                    }
                    Err(e) => {
                        // Invalidate the snapshot if the error is permanent.
                        // Newly created snapshots should not depend on it.
                        if !is_transient_error(&e) {
                            log::info!("invalidating bad snapshot at {snapshot_offset}");
                            snapshot_repo.invalidate_snapshot(snapshot_offset).map_err(|e| {
                                RestoreSnapshotError::Invalidate {
                                    offset: snapshot_offset,
                                    source: Box::new(e),
                                }
                            })?;
                        }
                        // Try the next older one if the error was transient.
                        //
                        // `latest_snapshot_older_than` is inclusive of the
                        // upper bound, so subtract one and give up if there
                        // are no more offsets to try.
                        match snapshot_offset.checked_sub(1) {
                            None => break,
                            Some(older_than) => upper_bound = older_than,
                        }
                    }
                }
            }
        }
        log::info!("[{database_identity}] DATABASE: no usable snapshot in snapshot repo");

        // If we didn't find a snapshot and the commitlog doesn't start at the
        // zero-th commit (e.g. due to archiving), there is no way to restore
        // the database.
        if min_commitlog_offset > 0 {
            return Err(RestoreSnapshotError::NoConnectedSnapshot { min_commitlog_offset });
        }

        Locking::bootstrap(database_identity, storage_config)
            .map_err(DBError::from)
            .map_err(Box::new)
            .map_err(RestoreSnapshotError::Bootstrap)
    }

    /// Apply the provided [`spacetimedb_durability::History`] onto the database
    /// state.
    ///
    /// Consumes `self` in order to ensure exclusive access, and to prevent use
    /// of the database in case of an incomplete replay.
    /// This restriction may be lifted in the future to allow for "live" followers.
    pub fn apply<T>(self, history: T) -> Result<Self, DBError>
    where
        T: durability::History<TxData = Txdata>,
    {
        self.inner
            .with_resident_hard_limit_suspended(|| apply_history(&self.inner, self.database_identity, history))?;
        self.trim_after_recovery();
        Ok(self)
    }

    /// Returns an approximate row count for a particular table.
    /// TODO: Unify this with `Relation::row_count` when more statistics are added.
    pub fn row_count(&self, table_id: TableId, table_name: &str) -> i64 {
        (self.row_count_fn)(table_id, table_name)
    }

    /// Update this `RelationalDB` with an approximate row count function.
    pub fn with_row_count(mut self, row_count: RowCountFn) -> Self {
        self.row_count_fn = row_count;
        self
    }

    /// Returns the identity for this database
    pub fn database_identity(&self) -> Identity {
        self.database_identity
    }

    pub fn owner_identity(&self) -> Identity {
        self.owner_identity
    }

    /// The number of bytes on disk occupied by the durability layer.
    ///
    /// If this is an in-memory instance, `Ok(0)` is returned.
    pub fn size_on_disk(&self) -> io::Result<SizeOnDisk> {
        self.disk_size_fn.as_ref().map_or(Ok(<_>::default()), |f| f())
    }

    /// The size in bytes of all of the in-memory data in this database.
    pub fn size_in_memory(&self) -> usize {
        self.inner.heap_usage()
    }

    /// Update data size metrics.
    pub fn update_data_size_metrics(&self) {
        self.inner.update_data_size_metrics();
    }

    pub fn encode_row(row: &ProductValue, bytes: &mut Vec<u8>) {
        // TODO: large file storage of the row elements
        row.encode(bytes);
    }

    pub fn schema_for_table_mut(&self, tx: &MutTx, table_id: TableId) -> Result<Arc<TableSchema>, DBError> {
        Ok(self.inner.schema_for_table_mut_tx(tx, table_id)?)
    }

    pub fn schema_for_table(&self, tx: &Tx, table_id: TableId) -> Result<Arc<TableSchema>, DBError> {
        Ok(self.inner.schema_for_table_tx(tx, table_id)?)
    }

    pub fn row_schema_for_table<'tx>(
        &self,
        tx: &'tx MutTx,
        table_id: TableId,
    ) -> Result<RowTypeForTable<'tx>, DBError> {
        Ok(self.inner.row_type_for_table_mut_tx(tx, table_id)?)
    }

    pub fn get_all_tables_mut(&self, tx: &MutTx) -> Result<Vec<Arc<TableSchema>>, DBError> {
        Ok(self.inner.get_all_tables_mut_tx(tx)?)
    }

    pub fn get_all_tables(&self, tx: &Tx) -> Result<Vec<Arc<TableSchema>>, DBError> {
        Ok(self.inner.get_all_tables_tx(tx)?)
    }

    pub fn table_scheduled_id_and_at(
        &self,
        tx: &impl StateView,
        table_id: TableId,
    ) -> Result<Option<(ColId, ColId)>, DBError> {
        let schema = tx.schema_for_table(table_id)?;
        let Some(sched) = &schema.schedule else { return Ok(None) };
        let primary_key = schema
            .primary_key
            .context("scheduled table doesn't have a primary key?")?;
        Ok(Some((primary_key, sched.at_column)))
    }

    pub fn decode_column(
        &self,
        tx: &MutTx,
        table_id: TableId,
        col_id: ColId,
        bytes: &[u8],
    ) -> Result<AlgebraicValue, DBError> {
        // We need to do a manual bounds check here
        // since we want to do `swap_remove` to get an owned value
        // in the case of `Cow::Owned` and avoid a `clone`.
        let check_bounds = |schema: &ProductType| -> Result<_, DBError> {
            let col_idx = col_id.idx();
            if col_idx >= schema.elements.len() {
                return Err(DatastoreError::Table(TableError::ColumnNotFound(col_id)).into());
            }
            Ok(col_idx)
        };
        let row_ty = &*self.row_schema_for_table(tx, table_id)?;
        let col_idx = check_bounds(row_ty)?;
        let col_ty = &row_ty.elements[col_idx].algebraic_type;
        Ok(AlgebraicValue::decode(col_ty, &mut &*bytes)?)
    }

    /// Returns the execution counters for this database.
    pub fn exec_counter_map(&self) -> Arc<EnumMap<WorkloadType, ExecutionCounters>> {
        self.workload_type_to_exec_counters.clone()
    }

    /// Returns the execution counters for `workload_type` for this database.
    pub fn exec_counters_for(&self, workload_type: WorkloadType) -> &ExecutionCounters {
        &self.workload_type_to_exec_counters[workload_type]
    }

    /// Begin a transaction.
    ///
    /// **Note**: this call **must** be paired with [`Self::rollback_mut_tx`] or
    /// [`Self::commit_tx`], otherwise the database will be left in an invalid
    /// state. See also [`Self::with_auto_commit`].
    #[tracing::instrument(level = "trace", skip_all)]
    pub fn begin_mut_tx(&self, isolation_level: IsolationLevel, workload: Workload) -> MutTx {
        log::trace!("BEGIN MUT TX");
        let r = self.inner.begin_mut_tx(isolation_level, workload);
        log::trace!("ACQUIRED MUT TX");
        r
    }

    #[cfg(any(feature = "test", test))]
    #[tracing::instrument(level = "trace", skip_all)]
    pub fn try_begin_mut_tx(&self, isolation_level: IsolationLevel, workload: Workload) -> Option<MutTx> {
        log::trace!("TRY BEGIN MUT TX");
        let r = self.inner.try_begin_mut_tx(isolation_level, workload);
        if r.is_some() {
            log::trace!("ACQUIRED MUT TX");
        } else {
            log::trace!("MUT TX CONTENDED");
        }
        r
    }

    #[tracing::instrument(level = "trace", skip_all)]
    pub fn begin_tx(&self, workload: Workload) -> Tx {
        log::trace!("BEGIN TX");
        let r = self.inner.begin_tx(workload);
        log::trace!("ACQUIRED TX");
        r
    }

    #[tracing::instrument(level = "trace", skip_all)]
    pub fn rollback_mut_tx(&self, tx: MutTx) -> (TxOffset, TxMetrics, Option<ReducerName>) {
        log::trace!("ROLLBACK MUT TX");
        self.inner.rollback_mut_tx(tx)
    }

    #[tracing::instrument(level = "trace", skip_all)]
    pub fn rollback_mut_tx_downgrade(&self, tx: MutTx, workload: Workload) -> (TxMetrics, Tx) {
        log::trace!("ROLLBACK MUT TX");
        self.inner.rollback_mut_tx_downgrade(tx, workload)
    }

    #[tracing::instrument(level = "trace", skip_all)]
    pub fn release_tx(&self, tx: Tx) -> (TxOffset, TxMetrics, Option<ReducerName>) {
        log::trace!("RELEASE TX");
        self.inner.release_tx(tx)
    }

    #[tracing::instrument(level = "trace", skip_all)]
    #[allow(clippy::type_complexity)]
    pub fn commit_tx(
        &self,
        tx: MutTx,
    ) -> Result<Option<(TxOffset, Arc<TxData>, TxMetrics, Option<ReducerName>)>, DBError> {
        log::trace!("COMMIT MUT TX");

        let reducer_context = tx.ctx.reducer_context().cloned();
        // TODO: Never returns `None` -- should it?
        let Some((tx_offset, tx_data, tx_metrics, reducer, datastore_memory_bytes)) =
            self.inner.commit_mut_tx_and_then(tx, |tx_data| {
                self.request_durability(reducer_context, tx_data);
            })?
        else {
            return Ok(None);
        };

        self.maybe_do_snapshot(&tx_data);
        self.observe_datastore_memory(datastore_memory_bytes);

        Ok(Some((tx_offset, tx_data, tx_metrics, reducer)))
    }

    #[tracing::instrument(level = "trace", skip_all)]
    pub fn commit_tx_downgrade(&self, tx: MutTx, workload: Workload) -> Result<(Arc<TxData>, TxMetrics, Tx), DBError> {
        log::trace!("COMMIT MUT TX");

        let reducer_context = tx.ctx.reducer_context().cloned();
        let (tx_data, tx_metrics, tx, datastore_memory_bytes) =
            self.inner.commit_mut_tx_downgrade_and_then(tx, workload, |tx_data| {
                self.request_durability(reducer_context, tx_data);
            })?;

        self.maybe_do_snapshot(&tx_data);
        self.observe_datastore_memory(datastore_memory_bytes);

        Ok((tx_data, tx_metrics, tx))
    }

    /// File Storage for this database, or `None` if it doesn't support files.
    pub fn files(&self) -> Option<&Arc<DatabaseFiles>> {
        self.files.as_ref()
    }

    /// Lets this database, which has no durability, create files that are never persisted, so that
    /// a module whose `init` creates files can be checked against it.
    ///
    /// It has no limits on files, since the server may configure higher ones for real databases.
    pub fn enable_unpersisted_files(&mut self, runtime: Handle) {
        let unlimited = crate::files::FileLimits {
            max_upload_bytes: u64::MAX,
            max_tx_created_bytes: u64::MAX,
            max_staged_bytes: u64::MAX,
        };
        let files = DatabaseFiles::new(Arc::new(crate::files::NullFileStore), runtime, unlimited);
        self.files = Some(files);
    }

    /// Get the [`DurableOffset`] of this database, or `None` if this is an
    /// in-memory instance.
    pub fn durable_tx_offset(&self) -> Option<DurableOffset> {
        self.durability
            .as_ref()
            .map(|durability| durability.durable_tx_offset())
    }

    fn request_durability(&self, reducer_context: Option<ReducerContext>, tx_data: &Arc<TxData>) {
        // Count staged bytes from the moment they commit, since they start persisting only once the
        // durability reaches the transaction.
        if let Some(files) = &self.files
            && let Some(staged) = tx_data.inserts_for_table(spacetimedb_datastore::system_tables::ST_FILE_STAGED_ID)
        {
            files.note_committed_staged(staged);
        }
        if let Some(durability) = &self.durability {
            request_durability(durability.as_ref(), reducer_context, tx_data);
        }
    }

    /// Decide based on the `committed_state.next_tx_offset`
    /// whether to request that the [`SnapshotWorker`] in `self` capture a snapshot of the database.
    ///
    /// Actual snapshotting happens asynchronously in a Tokio worker.
    ///
    /// Snapshotting must happen independent of the durable TX offset known by the [`Durability`]
    /// because capturing a snapshot requires access to the committed state,
    /// which in the general case may advance beyond the durable TX offset,
    /// as our durability is an asynchronous write-behind log.
    /// An alternate implementation might keep a second materialized [`CommittedState`]
    /// which followed the durable TX offset rather than the committed-not-yet-durable state,
    /// in which case we would be able to snapshot only TXes known to be durable.
    /// In this implementation, we snapshot the existing [`CommittedState`]
    /// which stores the committed-not-yet-durable state.
    /// This requires a small amount of additional logic when restoring from a snapshot
    /// to ensure we don't restore a snapshot more recent than the durable TX offset.
    fn maybe_do_snapshot(&self, tx_data: &TxData) {
        if let Some(snapshot_worker) = &self.snapshot_worker
            && let Some(tx_offset) = tx_data.tx_offset()
            // We shift by 1 because the 0th tx has the system table info, and the next one has the module info.
            && tx_offset % SNAPSHOT_FREQUENCY == 1
        {
            snapshot_worker.request_snapshot();
        }
    }

    /// Subscribe to a channel of snapshot candidate offsets.
    ///
    /// If a `snapshot_repo` was provided when this database was opened, this method
    /// returns a `watch::Receiver` that updates with the latest [`TxOffset`] a snapshot
    /// was taken at, if one is known.
    pub fn subscribe_to_snapshots(&self) -> Option<watch::Receiver<Option<TxOffset>>> {
        self.snapshot_worker.as_ref().map(|snap| snap.subscribe())
    }

    /// Run a fallible function in a transaction.
    ///
    /// If the supplied function returns `Ok`, the transaction is automatically
    /// committed. Otherwise, the transaction is rolled back.
    ///
    /// This method is provided for convenience, as it allows to safely use the
    /// `?` operator in code running within a transaction context. Recall that a
    /// [`MutTx`] does not follow the RAII pattern, so the following code is
    /// wrong:
    ///
    /// ```ignore
    /// let tx = db.begin_mut_tx(IsolationLevel::Serializable);
    /// let _ = db.schema_for_table(tx, 42)?;
    /// // ...
    /// let _ = db.commit_tx(tx)?;
    /// ```
    ///
    /// If `schema_for_table` returns an error, the transaction is not properly
    /// cleaned up, as the `?` short-circuits. To avoid this, but still be able
    /// to use `?`, you can write:
    ///
    /// ```ignore
    /// db.with_auto_commit(|tx| {
    ///     let _ = db.schema_for_table(tx, 42)?;
    ///     // ...
    ///     Ok(())
    /// })?;
    /// ```
    pub fn with_auto_commit<F, A, E>(&self, workload: Workload, f: F) -> Result<A, E>
    where
        F: FnOnce(&mut MutTx) -> Result<A, E>,
        E: From<DBError>,
    {
        let mut tx = self.begin_mut_tx(IsolationLevel::Serializable, workload);
        let res = f(&mut tx);
        self.finish_tx(tx, res)
    }

    /// Run a fallible function in a transaction, rolling it back if the
    /// function returns `Err`.
    ///
    /// Similar in purpose to [`Self::with_auto_commit`], but returns the
    /// [`MutTx`] alongside the `Ok` result of the function `F` without
    /// committing the transaction.
    pub fn with_auto_rollback<F, A, E>(&self, mut tx: MutTx, f: F) -> Result<(MutTx, A), E>
    where
        F: FnOnce(&mut MutTx) -> Result<A, E>,
    {
        let res = f(&mut tx);
        self.rollback_on_err(tx, res)
    }

    /// Run a fallible function in a transaction.
    ///
    /// This is similar to `with_auto_commit`, but regardless of the return value of
    /// the fallible function, the transaction will ALWAYS be rolled back. This can be used to
    /// emulate a read-only transaction.
    ///
    /// TODO(jgilles): when we support actual read-only transactions, use those here instead.
    /// TODO(jgilles, kim): get this merged with the above function (two people had similar ideas
    /// at the same time)
    pub fn with_read_only<F, T>(&self, workload: Workload, f: F) -> T
    where
        F: FnOnce(&mut Tx) -> T,
    {
        let mut tx = self.begin_tx(workload);
        let res = f(&mut tx);
        let (_tx_offset, tx_metrics, reducer) = self.release_tx(tx);
        self.report_read_tx_metrics(reducer, tx_metrics);
        res
    }

    /// Like [`Self::with_read_only`], also returning the offset of the state `f` read.
    pub fn with_read_only_at<F, T>(&self, workload: Workload, f: F) -> (TxOffset, T)
    where
        F: FnOnce(&mut Tx) -> T,
    {
        let mut tx = self.begin_tx(workload);
        let res = f(&mut tx);
        let (tx_offset, tx_metrics, reducer) = self.release_tx(tx);
        self.report_read_tx_metrics(reducer, tx_metrics);
        (tx_offset, res)
    }

    /// Perform the transactional logic for the `tx` according to the `res`
    pub fn finish_tx<A, E>(&self, tx: MutTx, res: Result<A, E>) -> Result<A, E>
    where
        E: From<DBError>,
    {
        if res.is_err() {
            let (_, tx_metrics, reducer) = self.rollback_mut_tx(tx);
            self.report_mut_tx_metrics(reducer, tx_metrics, None);
        } else {
            match self.commit_tx(tx).map_err(E::from)? {
                Some((_tx_offset, tx_data, tx_metrics, reducer)) => {
                    self.report_mut_tx_metrics(reducer, tx_metrics, Some(tx_data));
                }
                None => panic!("TODO: retry?"),
            }
        }

        res
    }

    /// Roll back transaction `tx` if `res` is `Err`, otherwise return it
    /// alongside the `Ok` value.
    pub fn rollback_on_err<A, E>(&self, tx: MutTx, res: Result<A, E>) -> Result<(MutTx, A), E> {
        match res {
            Err(e) => {
                let (_, tx_metrics, reducer) = self.rollback_mut_tx(tx);
                self.report_mut_tx_metrics(reducer, tx_metrics, None);

                Err(e)
            }
            Ok(a) => Ok((tx, a)),
        }
    }

    pub(crate) fn alter_table_access(&self, tx: &mut MutTx, name: &str, access: StAccess) -> Result<(), DBError> {
        Ok(self.inner.alter_table_access_mut_tx(tx, name, access)?)
    }

    pub(crate) fn alter_table_cache_policy(
        &self,
        tx: &mut MutTx,
        table_id: TableId,
        policy: TableCachePolicy,
    ) -> Result<(), DBError> {
        Ok(self.inner.alter_table_cache_policy_mut_tx(tx, table_id, policy)?)
    }

    pub(crate) fn alter_table_primary_key(
        &self,
        tx: &mut MutTx,
        name: &str,
        primary_key: Option<ColId>,
    ) -> Result<(), DBError> {
        Ok(self.inner.alter_table_primary_key_mut_tx(tx, name, primary_key)?)
    }

    pub(crate) fn alter_index_source_name(
        &self,
        tx: &mut MutTx,
        index_id: IndexId,
        source_name: spacetimedb_sats::raw_identifier::RawNamespacedIdentifier,
    ) -> Result<(), DBError> {
        Ok(self.inner.alter_index_source_name_mut_tx(tx, index_id, source_name)?)
    }

    pub(crate) fn alter_table_accessor_name(
        &self,
        tx: &mut MutTx,
        table_id: TableId,
        new_alias: spacetimedb_schema::identifier::NamespacedIdentifier,
    ) -> Result<(), DBError> {
        Ok(self.inner.alter_table_accessor_name_mut_tx(tx, table_id, new_alias)?)
    }

    pub(crate) fn alter_column_accessor_name(
        &self,
        tx: &mut MutTx,
        table_id: TableId,
        col_id: ColId,
        new_alias: spacetimedb_schema::identifier::Identifier,
    ) -> Result<(), DBError> {
        Ok(self
            .inner
            .alter_column_accessor_name_mut_tx(tx, table_id, col_id, new_alias)?)
    }

    pub(crate) fn alter_table_row_type(
        &self,
        tx: &mut MutTx,
        table_id: TableId,
        column_schemas: Vec<ColumnSchema>,
    ) -> Result<(), DBError> {
        Ok(self.inner.alter_table_row_type_mut_tx(tx, table_id, column_schemas)?)
    }

    pub(crate) fn alter_table_outbox(
        &self,
        tx: &mut MutTx,
        table_id: TableId,
        outbox: Option<spacetimedb_schema::schema::OutboxSchema>,
    ) -> Result<(), DBError> {
        Ok(self.inner.alter_table_outbox_mut_tx(tx, table_id, outbox)?)
    }

    pub(crate) fn alter_event_table_row_type(
        &self,
        tx: &mut MutTx,
        table_id: TableId,
        column_schemas: Vec<ColumnSchema>,
    ) -> Result<(), DBError> {
        Ok(self
            .inner
            .alter_event_table_row_type_mut_tx(tx, table_id, column_schemas)?)
    }

    pub(crate) fn add_columns_to_table_mut_tx(
        &self,
        tx: &mut MutTx,
        table_id: TableId,
        column_schemas: Vec<ColumnSchema>,
        default_values: Vec<AlgebraicValue>,
    ) -> Result<TableId, DBError> {
        Ok(self
            .inner
            .add_columns_to_table_mut_tx(tx, table_id, column_schemas, default_values)?)
    }

    #[cfg(any(feature = "test", test))]
    pub fn add_columns_to_table(
        &self,
        tx: &mut MutTx,
        table_id: TableId,
        column_schemas: Vec<ColumnSchema>,
        default_values: Vec<AlgebraicValue>,
    ) -> Result<TableId, DBError> {
        self.add_columns_to_table_mut_tx(tx, table_id, column_schemas, default_values)
    }

    /// Reports the `TxMetrics`s passed.
    ///
    /// Should only be called after the tx lock has been fully released.
    pub fn report_tx_metrics(
        &self,
        reducer: Option<ReducerName>,
        tx_data: Option<Arc<TxData>>,
        metrics_for_writer: Option<TxMetrics>,
        metrics_for_reader: Option<TxMetrics>,
    ) {
        if let Some(recorder) = &self.metrics_recorder_queue {
            recorder.send_metrics(
                reducer,
                metrics_for_writer,
                metrics_for_reader,
                tx_data,
                self.exec_counter_map(),
            );
        }
    }
}

/// Duration after which expired unused views are cleaned up.
/// Value is chosen arbitrarily; can be tuned later if needed.
const VIEWS_EXPIRATION: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// Normal interval between view cleanup runs.
const VIEW_CLEANUP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// Lower bound for adaptive cleanup retries when expired views remain.
const MIN_VIEW_CLEANUP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(10);

/// Duration to budget for each view cleanup job,
/// so that it doesn't hold transaction lock for too long.
//TODO: Make this value configurable
const VIEW_CLEANUP_BUDGET: std::time::Duration = std::time::Duration::from_millis(10);

/// Number of expired view calls to clean before checking the time budget.
const VIEW_CLEANUP_BATCH_SIZE: usize = 1024;

/// Spawn a background task that periodically cleans up expired views.
///
/// Each cleanup run has a fixed lock-hold budget. If a run leaves expired
/// views behind, the next run is scheduled sooner, down to
/// [`MIN_VIEW_CLEANUP_INTERVAL`]. Once cleanup catches up, the interval resets.
pub fn spawn_view_cleanup_loop(
    db: Arc<RelationalDB>,
    handle: &spacetimedb_runtime::Handle,
) -> spacetimedb_runtime::AbortHandle {
    fn shorten_cleanup_interval(current: std::time::Duration) -> std::time::Duration {
        (current / 2).max(MIN_VIEW_CLEANUP_INTERVAL)
    }

    fn run_view_cleanup(db: &RelationalDB) -> bool {
        match db.with_auto_commit(Workload::Internal, |tx| {
            tx.clear_expired_views(VIEWS_EXPIRATION, VIEW_CLEANUP_BUDGET, VIEW_CLEANUP_BATCH_SIZE)
                .map_err(DBError::from)
        }) {
            Ok(result) => {
                if result.backlog {
                    // TODO: metrics
                    log::info!(
                        "[{}] DATABASE: cleared {} expired views (more pending)",
                        db.database_identity(),
                        result.cleaned,
                    );
                }
                result.backlog
            }
            Err(e) => {
                log::error!(
                    "[{}] DATABASE: failed to clear expired views: {}",
                    db.database_identity(),
                    e
                );
                false
            }
        }
    }

    let handle_clone = handle.clone();
    handle
        .spawn(async move {
            let mut interval = VIEW_CLEANUP_INTERVAL;
            loop {
                // Offload actual cleanup to blocking thread pool, as `VIEW_CLEANUP_BUDGET` is defined
                // in milliseconds, which may be too long for async tasks.
                let db = db.clone();
                let backlog = handle_clone.spawn_blocking(move || run_view_cleanup(&db)).await;

                interval = if backlog {
                    shorten_cleanup_interval(interval)
                } else {
                    VIEW_CLEANUP_INTERVAL
                };

                handle_clone.sleep(interval).await;
            }
        })
        .abort_handle()
}
impl RelationalDB {
    pub fn create_table(&self, tx: &mut MutTx, schema: TableSchema) -> Result<TableId, DBError> {
        Ok(self.inner.create_table_mut_tx(tx, schema)?)
    }

    pub fn drop_table(&self, tx: &mut MutTx, table_id: TableId) -> Result<(), DBError> {
        let table_name = self
            .table_name_from_id_mut(tx, table_id)?
            .map(|name| name.to_string())
            .unwrap_or_default();
        Ok(self.inner.drop_table_mut_tx(tx, table_id).map(|_| {
            DB_METRICS
                .rdb_num_table_rows
                .with_label_values(&self.database_identity, &table_id.into(), &table_name)
                .set(0)
        })?)
    }

    pub fn create_view(
        &self,
        tx: &mut MutTx,
        module_def: &ModuleDef,
        view_def: &ViewDef,
    ) -> Result<(ViewId, TableId), DBError> {
        Ok(tx.create_view(module_def, view_def)?)
    }

    pub fn create_view_with_prefix(
        &self,
        tx: &mut MutTx,
        owning_def: &ModuleDef,
        view_def: &ViewDef,
        name_prefix: &NamespacePath,
    ) -> Result<(ViewId, TableId), DBError> {
        Ok(tx.create_view_with_prefix(owning_def, view_def, name_prefix)?)
    }

    pub fn drop_view(&self, tx: &mut MutTx, view_id: ViewId) -> Result<(), DBError> {
        Ok(tx.drop_view(view_id)?)
    }

    pub fn create_table_for_test_with_the_works(
        &self,
        name: &str,
        schema: &[(&'static str, AlgebraicType)],
        indexes: &[ColList],
        unique_constraints: &[ColList],
        access: StAccess,
    ) -> Result<TableId, DBError> {
        let mut module_def_builder = RawModuleDefV9Builder::new();

        let mut table_builder = module_def_builder
            .build_table_with_new_type_for_tests(
                RawIdentifier::new(name),
                ProductType::from_iter(schema.iter().cloned()),
                true,
            )
            .with_access(access.into());

        for columns in indexes {
            table_builder = table_builder.with_index(btree(columns.clone()), "accessor_name_doesnt_matter");
        }
        for columns in unique_constraints {
            table_builder = table_builder.with_unique_constraint(columns.clone());
        }
        table_builder.finish();
        let module_def: ModuleDef = module_def_builder.finish().try_into()?;

        let table: &TableDef = module_def.table(name).expect("table not found");

        // Recursively sets all IDs to `SENTINEL`.
        let schema = TableSchema::from_module_def(&module_def, table, (), TableId::SENTINEL);

        //TODO: Change this to `Workload::ForTest` once `#[cfg(bench)]` is stabilized.
        self.with_auto_commit(Workload::Internal, |tx| self.create_table(tx, schema))
    }

    pub fn create_table_for_test_with_access(
        &self,
        name: &str,
        schema: &[(&'static str, AlgebraicType)],
        indexes: &[ColId],
        access: StAccess,
    ) -> Result<TableId, DBError> {
        let indexes: Vec<ColList> = indexes.iter().map(|col_id| (*col_id).into()).collect();
        self.create_table_for_test_with_the_works(name, schema, &indexes[..], &[], access)
    }

    pub fn create_table_for_test(
        &self,
        name: &str,
        schema: &[(&'static str, AlgebraicType)],
        indexes: &[ColId],
    ) -> Result<TableId, DBError> {
        self.create_table_for_test_with_access(name, schema, indexes, StAccess::Public)
    }

    pub fn create_table_for_test_multi_column(
        &self,
        name: &str,
        schema: &[(&'static str, AlgebraicType)],
        idx_cols: ColList,
    ) -> Result<TableId, DBError> {
        self.create_table_for_test_with_the_works(name, schema, &[idx_cols], &[], StAccess::Public)
    }

    pub fn create_table_for_test_mix_indexes(
        &self,
        name: &str,
        schema: &[(&'static str, AlgebraicType)],
        idx_cols_single: &[ColId],
        idx_cols_multi: ColList,
    ) -> Result<TableId, DBError> {
        let indexes: Vec<ColList> = idx_cols_single
            .iter()
            .map(|col_id| (*col_id).into())
            .chain(std::iter::once(idx_cols_multi))
            .collect();

        self.create_table_for_test_with_the_works(name, schema, &indexes[..], &[], StAccess::Public)
    }

    /// Rename a table.
    ///
    /// Sets the name of the table to `new_name` regardless of the previous value. This is a
    /// relatively cheap operation which only modifies the system tables.
    ///
    /// If the table is not found or is a system table, an error is returned.
    pub fn rename_table(&self, tx: &mut MutTx, table_id: TableId, new_name: TableName) -> Result<(), DBError> {
        Ok(self.inner.rename_table_mut_tx(tx, table_id, new_name)?)
    }

    /// Gives each sequence of `to_table` the state of the same-named sequence of `from_table`.
    /// See [`MutTxId::copy_sequence_allocations`].
    pub fn copy_sequence_allocations(
        &self,
        tx: &mut MutTx,
        from_table: TableId,
        to_table: TableId,
    ) -> Result<(), DBError> {
        Ok(self.inner.copy_sequence_allocations_mut_tx(tx, from_table, to_table)?)
    }

    /// Renames a table, its indexes and their accessor names, so that a new table
    /// can take its names. See [`MutTxId::move_table_aside`].
    pub fn move_table_aside(&self, tx: &mut MutTx, table_id: TableId, prefix: &NamespacePath) -> Result<(), DBError> {
        Ok(self.inner.move_table_aside_mut_tx(tx, table_id, prefix)?)
    }

    pub fn view_id_from_name_mut(&self, tx: &MutTx, view_name: &str) -> Result<Option<ViewId>, DBError> {
        Ok(self.inner.view_id_from_name_mut_tx(tx, view_name)?)
    }

    pub fn table_id_from_name_mut(&self, tx: &MutTx, table_name: &str) -> Result<Option<TableId>, DBError> {
        Ok(self.inner.table_id_from_name_mut_tx(tx, table_name)?)
    }

    pub fn table_id_from_name(&self, tx: &Tx, table_name: &str) -> Result<Option<TableId>, DBError> {
        Ok(self.inner.table_id_from_name_tx(tx, table_name)?)
    }

    pub fn table_id_exists(&self, tx: &Tx, table_id: &TableId) -> bool {
        self.inner.table_id_exists_tx(tx, table_id)
    }

    pub fn table_id_exists_mut(&self, tx: &MutTx, table_id: &TableId) -> bool {
        self.inner.table_id_exists_mut_tx(tx, table_id)
    }

    pub fn table_name_from_id<'a>(&'a self, tx: &'a Tx, table_id: TableId) -> Result<Option<Cow<'a, str>>, DBError> {
        Ok(self.inner.table_name_from_id_tx(tx, table_id)?)
    }

    pub fn table_name_from_id_mut<'a>(
        &'a self,
        tx: &'a MutTx,
        table_id: TableId,
    ) -> Result<Option<Cow<'a, str>>, DBError> {
        Ok(self.inner.table_name_from_id_mut_tx(tx, table_id)?)
    }

    pub fn index_id_from_name_mut(&self, tx: &MutTx, index_name: &str) -> Result<Option<IndexId>, DBError> {
        Ok(self.inner.index_id_from_name_mut_tx(tx, index_name)?)
    }

    pub fn table_row_count_mut(&self, tx: &MutTx, table_id: TableId) -> Option<u64> {
        // TODO(Centril): Go via MutTxDatastore trait instead.
        // Doing this for now to ship this quicker.
        tx.table_row_count(table_id)
    }

    /// Returns the constraints on the input `ColList`.
    /// Note that this is ORDER-SENSITIVE: the order of the columns in the input `ColList` matters.
    pub fn column_constraints(
        &self,
        tx: &mut MutTx,
        table_id: TableId,
        cols: &ColList,
    ) -> Result<Constraints, DBError> {
        let table = self.inner.schema_for_table_mut_tx(tx, table_id)?;

        let index = table.indexes.iter().find(|i| i.index_algorithm.columns() == *cols);
        let cols_set = ColSet::from(cols);
        let unique_constraint = table
            .constraints
            .iter()
            .find(|c| c.data.unique_columns() == Some(&cols_set));

        if index.is_some() {
            Ok(Constraints::from_is_unique(unique_constraint.is_some()))
        } else if unique_constraint.is_some() {
            Ok(Constraints::unique())
        } else {
            Ok(Constraints::unset())
        }
    }

    pub fn index_id_from_name(&self, tx: &MutTx, index_name: &str) -> Result<Option<IndexId>, DBError> {
        Ok(self.inner.index_id_from_name_mut_tx(tx, index_name)?)
    }

    pub fn sequence_id_from_name(&self, tx: &MutTx, sequence_name: &str) -> Result<Option<SequenceId>, DBError> {
        Ok(self.inner.sequence_id_from_name_mut_tx(tx, sequence_name)?)
    }

    pub fn constraint_id_from_name(&self, tx: &MutTx, constraint_name: &str) -> Result<Option<ConstraintId>, DBError> {
        Ok(self.inner.constraint_id_from_name(tx, constraint_name)?)
    }

    /// Adds the index into the [ST_INDEXES_NAME] table
    ///
    /// NOTE: It loads the data from the table into it before returning
    pub fn create_index(&self, tx: &mut MutTx, schema: IndexSchema, is_unique: bool) -> Result<IndexId, DBError> {
        Ok(self.inner.create_index_mut_tx(tx, schema, is_unique)?)
    }

    /// Removes the [`TableIndex`] from the database by their `index_id`
    pub fn drop_index(&self, tx: &mut MutTx, index_id: IndexId) -> Result<(), DBError> {
        Ok(self.inner.drop_index_mut_tx(tx, index_id)?)
    }

    pub fn create_row_level_security(
        &self,
        tx: &mut MutTx,
        row_level_security_schema: RowLevelSecuritySchema,
    ) -> Result<RawSql, DBError> {
        Ok(tx.create_row_level_security(row_level_security_schema)?)
    }

    pub fn drop_row_level_security(&self, tx: &mut MutTx, sql: RawSql) -> Result<(), DBError> {
        Ok(tx.drop_row_level_security(sql)?)
    }

    pub fn row_level_security_for_table_id_mut_tx(
        &self,
        tx: &mut MutTx,
        table_id: TableId,
    ) -> Result<Vec<RowLevelSecuritySchema>, DBError> {
        Ok(tx.row_level_security_for_table_id(table_id)?)
    }

    /// Read sender streams to discover pending IDC deliveries.
    pub fn st_outbound_streams<'a>(
        &'a self,
        tx: &'a Tx,
    ) -> Result<impl Iterator<Item = Result<StOutboundStreamRow, DBError>> + 'a, DBError> {
        Ok(self
            .iter(tx, ST_OUTBOUND_STREAM_ID)?
            .map(|row| StOutboundStreamRow::try_from(row?).map_err(DBError::from)))
    }

    /// Find a sender stream by its durable id.
    pub fn st_outbound_stream_by_id(
        &self,
        tx: &impl StateView,
        stream_id: u64,
    ) -> Result<Option<StOutboundStreamRow>, DBError> {
        Ok(tx.st_outbound_stream_by_id(stream_id)?)
    }

    /// Find a pending delivery by stream and sequence.
    pub fn outbound_msg_by_stream_seq<'a>(
        &self,
        tx: &'a impl StateView,
        stream_id: u64,
        seq: u64,
    ) -> Result<Option<RowRef<'a>>, DBError> {
        Ok(tx.outbound_msg_by_stream_seq(stream_id, seq)?)
    }

    /// Find the user outbox row by its message id.
    pub fn outbox_row(
        &self,
        tx: &impl StateView,
        table_id: TableId,
        msg_id: u64,
    ) -> Result<Option<ProductValue>, DBError> {
        let schema = tx.schema_for_table(table_id)?;
        let msg_column = schema
            .primary_key
            .ok_or_else(|| anyhow!("outbox table {table_id} has no primary key"))?;
        tx.iter_by_col_eq(table_id, msg_column, &msg_id.into())?
            .next()
            .map(|row| Ok(row?.to_product_value()))
            .transpose()
    }

    /// Returns an iterator,
    /// yielding every row in the table identified by `table_id`.
    pub fn iter_mut<'a>(&'a self, tx: &'a MutTx, table_id: TableId) -> Result<IterMutTx<'a>, DBError> {
        Ok(self.inner.iter_mut_tx(tx, table_id)?)
    }

    pub fn iter<'a>(&'a self, tx: &'a Tx, table_id: TableId) -> Result<TableScanIter<'a>, DBError> {
        Ok(self.inner.iter_tx(tx, table_id)?)
    }

    /// Returns an iterator,
    /// yielding every row in the table identified by `table_id`,
    /// where the column data identified by `cols` matches `value`.
    ///
    /// Matching is defined by `Ord for AlgebraicValue`.
    pub fn iter_by_col_eq_mut<'a, 'r>(
        &'a self,
        tx: &'a MutTx,
        table_id: impl Into<TableId>,
        cols: impl Into<ColList>,
        value: &'r AlgebraicValue,
    ) -> Result<IterByColEqMutTx<'a, 'r>, DBError> {
        Ok(self.inner.iter_by_col_eq_mut_tx(tx, table_id.into(), cols, value)?)
    }

    pub fn iter_by_col_eq<'a, 'r>(
        &'a self,
        tx: &'a Tx,
        table_id: impl Into<TableId>,
        cols: impl Into<ColList>,
        value: &'r AlgebraicValue,
    ) -> Result<IterByColEqTx<'a, 'r>, DBError> {
        Ok(self.inner.iter_by_col_eq_tx(tx, table_id.into(), cols, value)?)
    }

    /// Returns an iterator,
    /// yielding every row in the table identified by `table_id`,
    /// where the column data identified by `cols` matches what is within `range`.
    ///
    /// Matching is defined by `Ord for AlgebraicValue`.
    pub fn iter_by_col_range_mut<'a, R: RangeBounds<AlgebraicValue>>(
        &'a self,
        tx: &'a MutTx,
        table_id: impl Into<TableId>,
        cols: impl Into<ColList>,
        range: R,
    ) -> Result<IterByColRangeMutTx<'a, R>, DBError> {
        Ok(self.inner.iter_by_col_range_mut_tx(tx, table_id.into(), cols, range)?)
    }

    /// Returns an iterator,
    /// yielding every row in the table identified by `table_id`,
    /// where the column data identified by `cols` matches what is within `range`.
    ///
    /// Matching is defined by `Ord for AlgebraicValue`.
    pub fn iter_by_col_range<'a, R: RangeBounds<AlgebraicValue>>(
        &'a self,
        tx: &'a Tx,
        table_id: impl Into<TableId>,
        cols: impl Into<ColList>,
        range: R,
    ) -> Result<IterByColRangeTx<'a, R>, DBError> {
        Ok(self.inner.iter_by_col_range_tx(tx, table_id.into(), cols, range)?)
    }

    pub fn index_scan_range<'de, 'a>(
        &'a self,
        tx: &'a MutTx,
        index_id: IndexId,
        prefix: &'de [u8],
        prefix_elems: ColId,
        rstart: &'de [u8],
        rend: &'de [u8],
    ) -> Result<(TableId, IndexScanPointOrRange<'de, 'a>), DBError> {
        Ok(tx.index_scan_range(index_id, prefix, prefix_elems, rstart, rend)?)
    }

    pub fn index_scan_point<'a, 'p>(
        &'a self,
        tx: &'a MutTx,
        index_id: IndexId,
        point: &'p [u8],
    ) -> Result<
        (
            TableId,
            IndexKey<'p>,
            impl Iterator<Item = Result<RowRef<'a>, DatastoreError>> + use<'a>,
        ),
        DBError,
    > {
        Ok(tx.index_scan_point(index_id, point)?)
    }

    pub fn insert<'a>(
        &'a self,
        tx: &'a mut MutTx,
        table_id: TableId,
        row: &[u8],
    ) -> Result<(ColList, RowRef<'a>, InsertFlags), DBError> {
        Ok(self.inner.insert_mut_tx(tx, table_id, row)?)
    }

    pub fn update<'a>(
        &'a self,
        tx: &'a mut MutTx,
        table_id: TableId,
        index_id: IndexId,
        row: &[u8],
    ) -> Result<(ColList, RowRef<'a>, UpdateFlags), DBError> {
        Ok(self.inner.update_mut_tx(tx, table_id, index_id, row)?)
    }

    /// Deletes the rows at `row_ids` and returns how many were present.
    ///
    /// On `Err`, earlier deletes stay applied, so the caller must abort `tx`.
    pub fn delete(
        &self,
        tx: &mut MutTx,
        table_id: TableId,
        row_ids: impl IntoIterator<Item = RowPointer>,
    ) -> Result<u32, DBError> {
        Ok(self.inner.delete_mut_tx(tx, table_id, row_ids)?)
    }

    /// Deletes the rows equal to those in `relation` and returns how many were present.
    ///
    /// On `Err`, earlier deletes stay applied, so the caller must abort `tx`.
    pub fn delete_by_rel<R: IntoIterator<Item = ProductValue>>(
        &self,
        tx: &mut MutTx,
        table_id: TableId,
        relation: R,
    ) -> Result<u32, DBError> {
        Ok(self.inner.delete_by_rel_mut_tx(tx, table_id, relation)?)
    }

    /// Clears all rows from a table without dropping it.
    pub fn clear_table(&self, tx: &mut MutTx, table_id: TableId) -> Result<u64, DBError> {
        let rows_deleted = tx.clear_table(table_id)?;
        Ok(rows_deleted)
    }

    /// Clear all rows from all view tables without dropping them.
    pub fn clear_all_views(&self, tx: &mut MutTx) -> Result<(), DBError> {
        Ok(tx.clear_all_views()?)
    }

    /// Empties the system tables tracking clients.
    pub fn clear_all_clients(&self) -> Result<(), DBError> {
        self.with_auto_commit(Workload::Internal, |mut_tx| {
            self.clear_all_views(mut_tx)?;
            self.clear_table(mut_tx, ST_CONNECTION_CREDENTIALS_ID)?;
            self.clear_table(mut_tx, ST_CLIENT_ID)?;
            self.clear_table(mut_tx, ST_VIEW_SUB_ID)?;
            Ok(())
        })
    }

    pub fn create_sequence(&self, tx: &mut MutTx, sequence_schema: SequenceSchema) -> Result<SequenceId, DBError> {
        Ok(self.inner.create_sequence_mut_tx(tx, sequence_schema)?)
    }

    ///Removes the [Sequence] from database instance
    pub fn drop_sequence(&self, tx: &mut MutTx, seq_id: SequenceId) -> Result<(), DBError> {
        Ok(self.inner.drop_sequence_mut_tx(tx, seq_id)?)
    }

    /// Creates a new constraint in the database instance.
    pub fn create_constraint(&self, tx: &mut MutTx, constraint: ConstraintSchema) -> Result<ConstraintId, DBError> {
        Ok(self.inner.create_constraint_mut_tx(tx, constraint)?)
    }

    ///Removes the [Constraints] from database instance
    pub fn drop_constraint(&self, tx: &mut MutTx, constraint_id: ConstraintId) -> Result<(), DBError> {
        Ok(self.inner.drop_constraint_mut_tx(tx, constraint_id)?)
    }

    /// Reports the metrics for `reducer`, using counters provided by `db`.
    pub fn report_mut_tx_metrics(
        &self,
        reducer: Option<ReducerName>,
        metrics: TxMetrics,
        tx_data: Option<Arc<TxData>>,
    ) {
        self.report_tx_metrics(reducer, tx_data, Some(metrics), None);
    }

    /// Reports subscription metrics for `reducer`, using counters provided by `db`.
    pub fn report_read_tx_metrics(&self, reducer: Option<ReducerName>, metrics: TxMetrics) {
        self.report_tx_metrics(reducer, None, None, Some(metrics));
    }

    /// Read the value of [ST_VARNAME_ROW_LIMIT] from `st_var`
    pub fn row_limit(&self, tx: &Tx) -> Result<Option<u64>, DBError> {
        let data = self.read_var(tx, StVarName::RowLimit);

        if let Some(StVarValue::U64(limit)) = data? {
            return Ok(Some(limit));
        }
        Ok(None)
    }

    /// Read the value of a system variable from `st_var`
    pub(crate) fn read_var(&self, tx: &Tx, name: StVarName) -> Result<Option<StVarValue>, DBError> {
        if let Some(row_ref) = self
            .iter_by_col_eq(tx, ST_VAR_ID, StVarFields::Name.col_id(), &name.into())?
            .next()
        {
            return Ok(Some(StVarRow::try_from(row_ref?)?.value));
        }
        Ok(None)
    }

    /// Write `rows` into a sender-scoped view's backing table.
    ///
    /// # Process
    /// 1. Delete all rows for `sender`'s implicit argument hash from the view's backing table
    /// 2. Insert the new rows into the backing table
    ///
    /// # Arguments
    /// * `tx` - Mutable transaction context
    /// * `table_id` - The id of the view's backing table
    /// * `sender` - The calling identity of the view being updated
    /// * `rows` - Product values to insert
    #[allow(clippy::too_many_arguments)]
    pub fn materialize_view(
        &self,
        tx: &mut MutTxId,
        table_id: TableId,
        sender: Identity,
        rows: Vec<ProductValue>,
    ) -> Result<(), DBError> {
        let arg_hash = MutTxId::view_arg_hash(sender);
        self.materialize_view_arg_hash(tx, table_id, arg_hash, rows)
    }

    fn materialize_view_arg_hash(
        &self,
        tx: &mut MutTxId,
        table_id: TableId,
        arg_hash: AlgebraicValue,
        rows: Vec<ProductValue>,
    ) -> Result<(), DBError> {
        let rows_to_delete = self
            .iter_by_col_eq_mut(tx, table_id, VIEW_ARG_HASH_COL, &arg_hash)?
            .map(|res| res.map(|r| r.pointer()))
            .collect::<Result<Vec<_>, DatastoreError>>()?;
        self.delete(tx, table_id, rows_to_delete)?;

        self.write_view_rows(tx, table_id, rows, &arg_hash)?;

        Ok(())
    }

    /// Materialize a view call and replace its committed read set on transaction commit.
    ///
    /// The read set is only marked for replacement after materialization succeeds. If the
    /// transaction rolls back, the replacement marker rolls back with it.
    pub fn materialize_view_call(
        &self,
        tx: &mut MutTxId,
        table_id: TableId,
        view_call: ViewCallInfo,
        rows: Vec<ProductValue>,
    ) -> Result<(), DBError> {
        self.materialize_view_arg_hash(tx, table_id, view_call.arg_hash.clone(), rows)?;
        tx.replace_view_read_set(view_call);

        Ok(())
    }

    fn write_view_rows(
        &self,
        tx: &mut MutTxId,
        table_id: TableId,
        rows: Vec<ProductValue>,
        arg_hash: &AlgebraicValue,
    ) -> Result<(), DBError> {
        for product in rows {
            let value = ProductValue::from_iter(std::iter::once(arg_hash.clone()).chain(product.elements));
            self.insert(
                tx,
                table_id,
                &value
                    .to_bsatn_vec()
                    .map_err(|_| ViewError::SerializeRow)
                    .map_err(DatastoreError::from)?,
            )?;
        }

        Ok(())
    }
}

fn apply_history(
    datastore: &Locking,
    database_identity: Identity,
    history: impl durability::History<TxData = Txdata>,
) -> Result<(), DBError> {
    let counters = ApplyHistoryCounters {
        replay_commitlog_time_seconds: ENGINE_METRICS
            .replay_commitlog_time_seconds
            .with_label_values(&database_identity),
        replay_commitlog_num_commits: ENGINE_METRICS
            .replay_commitlog_num_commits
            .with_label_values(&database_identity),
    };
    spacetimedb_datastore::locking_tx_datastore::apply_history(datastore, database_identity, history, counters)?;
    Ok(())
}

pub type LocalDurability = Arc<durability::Local<ProductValue>>;
/// Initialize local durability with the default parameters.
///
/// Also returned is a [`DiskSizeFn`] as required by [`RelationalDB::open`].
///
/// Note that this operation can be expensive, as it needs to traverse a suffix
/// of the commitlog.
pub async fn local_durability(
    replica_dir: ReplicaDir,
    runtime: Handle,
    snapshot_worker: Option<&SnapshotWorker>,
) -> Result<(LocalDurability, DiskSizeFn), DBError> {
    local_durability_with_options(replica_dir, runtime, snapshot_worker, <_>::default()).await
}

/// Initialize local durability with explicit parameters.
///
/// Also returned is a [`DiskSizeFn`] as required by [`RelationalDB::open`].
///
/// Note that this operation can be expensive, as it needs to traverse a suffix
/// of the commitlog.
pub async fn local_durability_with_options(
    replica_dir: ReplicaDir,
    runtime: Handle,
    snapshot_worker: Option<&SnapshotWorker>,
    opts: durability::local::Options,
) -> Result<(LocalDurability, DiskSizeFn), DBError> {
    let on_new_segment = snapshot_worker.map(|snapshot_worker| {
        let snapshot_worker = snapshot_worker.clone();
        Arc::new(move || {
            // Ignore errors: we don't want our durability to die and start throwing away queued TXes
            // just because the snapshot worker shut down.
            snapshot_worker.request_snapshot_ignore_closed();
        }) as Arc<OnNewSegmentFn>
    });
    let durability_runtime = runtime.clone();
    let local = asyncify(&runtime, move || {
        durability::Local::open(
            replica_dir.clone(),
            durability_runtime,
            opts,
            // Give the durability a handle to request a new snapshot run,
            // which it will send down whenever we rotate commitlog segments.
            on_new_segment,
        )
    })
    .await
    .map(Arc::new)?;
    let disk_size_fn = Arc::new({
        let durability = local.clone();
        move || durability.size_on_disk()
    });

    Ok((local, disk_size_fn))
}

/// Open a [History] for replay from the local durable state.
///
/// Currently, this is simply a read-only copy of the commitlog.
pub async fn local_history(
    replica_dir: &ReplicaDir,
    runtime: &Handle,
) -> io::Result<impl History<TxData = Txdata> + use<>> {
    let commitlog_dir = replica_dir.commit_log();
    asyncify(runtime, move || LocalHistory::open(commitlog_dir)).await
}

/// Watches snapshot creation events and compresses all commitlog segments older
/// than the snapshot.
///
/// Suitable **only** for non-replicated databases.
pub async fn snapshot_watching_commitlog_compressor(
    mut snapshot_rx: watch::Receiver<Option<u64>>,
    mut clog_tx: Option<spacetimedb_runtime::sync::mpsc::Sender<u64>>,
    mut snap_tx: Option<spacetimedb_runtime::sync::mpsc::Sender<u64>>,
    durability: LocalDurability,
    runtime: Handle,
) {
    let mut prev_snapshot_offset = *snapshot_rx.borrow_and_update();
    while snapshot_rx.changed().await.is_ok() {
        let Some(snapshot_offset) = *snapshot_rx.borrow_and_update() else {
            continue;
        };
        let durability = durability.clone();

        if let Some(snap_tx) = &mut snap_tx
            && let Err(err) = snap_tx.try_send(snapshot_offset)
        {
            tracing::warn!("failed to send offset {snapshot_offset} after snapshot creation: {err}");
        }

        let Some(prev) = prev_snapshot_offset.replace(snapshot_offset) else {
            continue;
        };

        let res: io::Result<_> = asyncify(&runtime, move || {
            let segment_offsets = durability.existing_segment_offsets()?;
            let start_idx = segment_offsets
                .binary_search(&prev)
                // if the snapshot is in the middle of a segment, we want to round down.
                // [0, 2].binary_search(1) will return Err(1), so we subtract 1.
                .unwrap_or_else(|i| i.saturating_sub(1));
            let segment_offsets = &segment_offsets[start_idx..];
            let end_idx = segment_offsets
                .binary_search(&snapshot_offset)
                .unwrap_or_else(|i| i.saturating_sub(1));
            // in this case, segment_offsets[end_idx] is the segment that contains the snapshot,
            // which we don't want to compress, so an exclusive range is correct.
            let segment_offsets = &segment_offsets[..end_idx];
            durability.compress_segments(segment_offsets)?;
            let n = segment_offsets.len();
            let last_compressed_segment = if n > 0 { Some(segment_offsets[n - 1]) } else { None };
            Ok(last_compressed_segment)
        })
        .await;

        let last_compressed_segment = match res {
            Ok(opt_offset) => opt_offset,
            Err(err) => {
                tracing::warn!("failed to compress segments: {err}");
                continue;
            }
        };
        if let Some((clog_tx, last_compressed_segment)) = clog_tx.as_mut().zip(last_compressed_segment)
            && let Err(err) = clog_tx.try_send(last_compressed_segment)
        {
            tracing::warn!("failed to send offset {last_compressed_segment} after compression: {err}");
        }
    }
}

/// Open a [`SnapshotRepository`] at `db_path/snapshots`,
/// configured to store snapshots of the database `database_identity`/`replica_id`.
pub fn open_snapshot_repo(
    path: SnapshotsPath,
    database_identity: Identity,
    replica_id: u64,
) -> Result<Arc<SnapshotRepository>, Box<SnapshotError>> {
    path.create().map_err(SnapshotError::from)?;
    SnapshotRepository::open(path, database_identity, replica_id)
        .map(Arc::new)
        .map_err(Box::new)
}

fn default_row_count_fn(db: Identity) -> RowCountFn {
    Arc::new(move |table_id, table_name| {
        DB_METRICS
            .rdb_num_table_rows
            .with_label_values(&db, &table_id.into(), table_name)
            .get()
    })
}

#[cfg(any(test, feature = "test"))]
pub mod tests_utils {
    use crate::snapshot;
    use crate::snapshot::SnapshotWorker;
    use crate::MetricsRecorderQueue;

    use super::*;
    use core::ops::Deref;
    use durability::{Durability, EmptyHistory};
    use spacetimedb_datastore::locking_tx_datastore::MutTxId;
    use spacetimedb_datastore::locking_tx_datastore::TxId;
    use spacetimedb_datastore::system_tables::ModuleKind;
    use spacetimedb_fs_utils::compression::CompressType;
    use spacetimedb_lib::{bsatn::to_vec, ser::Serialize};
    use spacetimedb_paths::server::ReplicaDir;
    use spacetimedb_paths::FromPathUnchecked;
    use spacetimedb_runtime::{TokioHandle, TokioRuntime, TokioRuntimeBuilder};
    use tempfile::TempDir;

    pub enum TestDBDir {
        /// A directory that deletes itself when dropped.
        Temp(TempReplicaDir),
        /// A directory that will not delete itself when dropped.
        Persistent(ReplicaDir),
    }
    impl Deref for TestDBDir {
        type Target = ReplicaDir;
        fn deref(&self) -> &Self::Target {
            match self {
                TestDBDir::Temp(dir) => &dir.0,
                TestDBDir::Persistent(dir) => dir,
            }
        }
    }

    impl From<TempReplicaDir> for TestDBDir {
        fn from(dir: TempReplicaDir) -> Self {
            Self::Temp(dir)
        }
    }

    /// Constituents of a [TestDB], see [TestDB::into_parts].
    pub type TestDBParts = (
        Arc<RelationalDB>,
        Option<Arc<durability::Local<ProductValue>>>,
        Option<TokioRuntime>,
        Option<TestDBDir>,
    );

    /// A [`RelationalDB`] in a temporary directory.
    ///
    /// When dropped, any resources including the temporary directory will be
    /// removed.
    ///
    /// To ensure all data is flushed to disk when using the durable variant
    /// constructed via [`Self::durable`], [`Self::close`] or [`Self::reopen`]
    /// must be used.
    ///
    /// To keep the temporary directory, use [`Self::reopen`] or [`Self::into_parts`].
    ///
    /// [`TestDB`] is deref-coercible into [`RelationalDB`], which is dubious
    /// but convenient.
    pub struct TestDB {
        pub db: Arc<RelationalDB>,

        durable: Option<DurableState>,
        want_snapshot_repo: bool,
        want_files: bool,
    }

    pub struct TempReplicaDir(ReplicaDir);
    impl TempReplicaDir {
        pub fn new() -> io::Result<Self> {
            let dir = TempDir::with_prefix("stdb_test")?;
            Ok(Self(ReplicaDir::from_path_unchecked(dir.keep())))
        }
    }
    impl Deref for TempReplicaDir {
        type Target = ReplicaDir;
        fn deref(&self) -> &Self::Target {
            &self.0
        }
    }
    impl Drop for TempReplicaDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct DurableState {
        durability: Arc<durability::Local<ProductValue>>,
        rt: TokioRuntime,
        replica_dir: TestDBDir,
    }

    impl TestDB {
        pub const DATABASE_IDENTITY: Identity = Identity::ZERO;
        // pub const DATABASE_IDENTITY: Identity = Identity::ZERO;
        pub const OWNER: Identity = Identity::ZERO;

        /// Create a [`TestDB`] which does not store data on disk.
        pub fn in_memory() -> Result<Self, DBError> {
            let db = Self::in_memory_internal().map(Arc::new)?;
            Ok(Self {
                db,
                durable: None,
                want_snapshot_repo: false,
                want_files: false,
            })
        }

        /// Fork the committed state of an in-memory test database.
        pub fn fork_in_memory(source: &RelationalDB) -> Result<RelationalDB, DBError> {
            assert!(source.durability.is_none());
            assert!(source.snapshot_worker.is_none());
            Ok(RelationalDB::new(
                source.database_identity,
                source.owner_identity,
                source.inner.fork_for_test()?,
                None,
                None,
            )
            .with_row_count(Self::row_count_fn()))
        }

        /// Create a [`TestDB`] which stores data in a local commitlog.
        ///
        /// Note that flushing the log is an asynchronous process. [`Self::reopen`]
        /// ensures all data has been flushed to disk before re-opening the
        /// database.
        pub fn durable() -> Result<Self, DBError> {
            let dir = TempReplicaDir::new()?;
            let rt = TokioRuntimeBuilder::new_multi_thread().enable_all().build()?;
            // Enter the runtime so that `Self::durable_internal` can spawn a `SnapshotWorker`.
            let _rt = rt.enter();
            let (db, durability) = Self::durable_internal(&dir, rt.handle().clone(), true, false)?;
            let durable = DurableState {
                durability,
                rt,
                replica_dir: dir.into(),
            };

            Ok(Self {
                db: Arc::new(db),
                durable: Some(durable),
                want_snapshot_repo: true,
                want_files: false,
            })
        }

        /// Like [`Self::durable`], with File Storage keeping file bytes in the replica directory.
        ///
        /// [`Self::reopen`] keeps File Storage enabled.
        pub fn durable_with_files() -> Result<Self, DBError> {
            let dir = TempReplicaDir::new()?;
            let rt = TokioRuntimeBuilder::new_multi_thread().enable_all().build()?;
            let _rt = rt.enter();
            let (db, durability) = Self::durable_internal(&dir, rt.handle().clone(), true, true)?;
            let db = Arc::new(db);
            // As a host would, so that staged files are persisted and transactions confirmed.
            crate::files::spawn_file_maintenance(db.clone(), Handle::tokio(rt.handle().clone()));
            let durable = DurableState {
                durability,
                rt,
                replica_dir: dir.into(),
            };

            Ok(Self {
                db,
                durable: Some(durable),
                want_snapshot_repo: true,
                want_files: true,
            })
        }

        pub fn durable_without_snapshot_repo() -> Result<Self, DBError> {
            let dir = TempReplicaDir::new()?;
            let rt = TokioRuntimeBuilder::new_multi_thread().enable_all().build()?;
            // Enter the runtime so that `Self::durable_internal` can spawn a `SnapshotWorker`.
            let _rt = rt.enter();
            let (db, durability) = Self::durable_internal(&dir, rt.handle().clone(), false, false)?;
            let durable = DurableState {
                durability,
                rt,
                replica_dir: dir.into(),
            };

            Ok(Self {
                db: Arc::new(db),
                durable: Some(durable),
                want_snapshot_repo: false,
                want_files: false,
            })
        }

        pub fn open_existing_durable(
            root: &ReplicaDir,
            rt: TokioHandle,
            replica_id: u64,
            db_identity: Identity,
            owner_identity: OwnerIdentity,
            want_snapshot_repo: bool,
        ) -> Result<(RelationalDB, Arc<durability::Local<ProductValue>>), DBError> {
            let snapshots = want_snapshot_repo
                .then(|| {
                    open_snapshot_repo(root.snapshots(), db_identity, replica_id).map(|repo| {
                        SnapshotWorker::new(repo, snapshot::Compression::Disabled, Handle::tokio(rt.clone()))
                    })
                })
                .transpose()?;

            let runtime = Handle::tokio(rt.clone());
            let (local, disk_size_fn): (LocalDurability, DiskSizeFn) =
                rt.block_on(local_durability(root.clone(), runtime.clone(), snapshots.as_ref()))?;

            let persistence = Persistence {
                persistent: Some(Persistent {
                    durability: local.clone(),
                    disk_size: disk_size_fn,
                    snapshots,
                    runtime,
                    files: None,
                }),
                table_storage: TieredStorageConfig::new_for_test(),
            };

            let (db, _) = RelationalDB::open(db_identity, owner_identity, local.as_history(), persistence, None)?;
            let db = db.with_row_count(Self::row_count_fn());
            Ok((db, local))
        }
        /// Create a [`TestDB`] which stores data in a local commitlog,
        /// initialized with pre-existing data from `history`.
        ///
        /// [`TestHistory::from_txes`] is an easy-ish way to construct a non-empty [`History`].
        ///
        /// `expected_num_clients` is the expected size of the `connected_clients` return
        /// from [`RelationalDB::open`] after replaying `history`.
        /// Opening with an empty history, or one that does not insert into `st_client`,
        /// should result in this number being 0.
        pub fn in_memory_with_history(
            history: impl durability::History<TxData = Txdata>,
            expected_num_clients: usize,
        ) -> Result<Self, DBError> {
            let db = Self::open_db(
                history,
                Persistence::ephemeral(TieredStorageConfig::new_for_test()),
                None,
                expected_num_clients,
            )?;
            Ok(Self {
                db: Arc::new(db),
                durable: None,
                want_snapshot_repo: false,
                want_files: false,
            })
        }

        /// Re-open the database, after ensuring that all data has been flushed
        /// to disk (if the database was created via [`Self::durable`]).
        pub fn reopen(self) -> Result<Self, DBError> {
            if let Some(rt) = self.runtime() {
                rt.block_on(self.db.shutdown());
            }
            drop(self.db);

            if let Some(DurableState {
                durability,
                rt,
                replica_dir,
            }) = self.durable
            {
                rt.block_on(durability.close());
                drop(durability);
                // Enter the runtime so that `Self::durable_internal` can spawn a `SnapshotWorker`.
                let _rt = rt.enter();
                let (db, handle) = Self::durable_internal(
                    &replica_dir,
                    rt.handle().clone(),
                    self.want_snapshot_repo,
                    self.want_files,
                )?;
                let db = Arc::new(db);
                if self.want_files {
                    crate::files::spawn_file_maintenance(db.clone(), Handle::tokio(rt.handle().clone()));
                }
                let durable = DurableState {
                    durability: handle,
                    rt,
                    replica_dir,
                };

                Ok(Self {
                    db,
                    durable: Some(durable),
                    ..self
                })
            } else {
                let db = Self::in_memory_internal().map(Arc::new)?;
                Ok(Self { db, ..self })
            }
        }

        pub fn with_row_count(self, row_count: RowCountFn) -> Self {
            let db = Arc::into_inner(self.db).expect("TestDB::db should be unique");
            let db = Arc::new(db.with_row_count(row_count));
            Self { db, ..self }
        }

        /// The root path of the (temporary) database directory.
        pub fn path(&self) -> Option<&TestDBDir> {
            self.durable.as_ref().map(|dstate| &dstate.replica_dir)
        }

        /// Handle to the tokio runtime, available if [`Self::durable`] was used
        /// to create the [`TestDB`].
        pub fn runtime(&self) -> Option<&TokioHandle> {
            self.durable.as_ref().map(|ds| ds.rt.handle())
        }

        /// Deconstruct `self` into its constituents.
        #[allow(unused)]
        pub fn into_parts(self) -> TestDBParts {
            let Self { db, durable, .. } = self;
            match durable {
                Some(DurableState {
                    durability: handle,
                    rt,
                    replica_dir,
                }) => (db, Some(handle), Some(rt), Some(replica_dir)),
                None => (db, None, None, None),
            }
        }

        fn in_memory_internal() -> Result<RelationalDB, DBError> {
            Self::open_db(
                EmptyHistory::new(),
                Persistence::ephemeral(TieredStorageConfig::new_for_test()),
                None,
                0,
            )
        }

        fn durable_internal(
            root: &ReplicaDir,
            rt: TokioHandle,
            want_snapshot_repo: bool,
            want_files: bool,
        ) -> Result<(RelationalDB, Arc<durability::Local<ProductValue>>), DBError> {
            let snapshots = want_snapshot_repo
                .then(|| {
                    open_snapshot_repo(root.snapshots(), Identity::ZERO, 0).map(|repo| {
                        SnapshotWorker::new(repo, snapshot::Compression::Disabled, Handle::tokio(rt.clone()))
                    })
                })
                .transpose()?;
            let runtime = Handle::tokio(rt.clone());
            let (local, disk_size_fn): (LocalDurability, DiskSizeFn) =
                rt.block_on(local_durability(root.clone(), runtime.clone(), snapshots.as_ref()))?;
            let files = want_files
                .then(|| spacetimedb_file_store::LocalFileStore::open(root.files().0))
                .transpose()?
                .map(|store| DatabaseFiles::new(Arc::new(store), runtime.clone(), Default::default()));
            let mut persistence = Persistence::persistent(
                local.clone(),
                disk_size_fn,
                snapshots,
                TieredStorageConfig::new_for_test(),
                runtime,
            );
            if let Some(files) = files {
                persistence = persistence.with_files(files);
            }
            let db = Self::open_db(local.as_history(), persistence, None, 0)?;

            Ok((db, local))
        }

        pub fn open_db(
            history: impl durability::History<TxData = Txdata>,
            persistence: Persistence,
            metrics_recorder_queue: Option<MetricsRecorderQueue>,
            expected_num_clients: usize,
        ) -> Result<RelationalDB, DBError> {
            let (db, connected_clients) = RelationalDB::open(
                Self::DATABASE_IDENTITY,
                Self::OWNER.into(),
                history,
                persistence,
                metrics_recorder_queue,
            )?;
            assert_eq!(connected_clients.len(), expected_num_clients);
            let db = db.with_row_count(Self::row_count_fn());
            db.with_auto_commit(Workload::Internal, |tx| {
                db.set_initialized(tx, Program::empty(ModuleKind::WASM))
            })?;
            Ok(db)
        }

        // NOTE: This is important to make compiler tests work.
        fn row_count_fn() -> RowCountFn {
            Arc::new(|_, _| i64::MAX)
        }

        pub fn take_snapshot(&self, repo: &DynSnapshotRepo) -> Result<Option<TxOffset>, DBError> {
            Ok(self.inner.take_snapshot(repo)?)
        }
    }

    impl Deref for TestDB {
        type Target = Arc<RelationalDB>;

        fn deref(&self) -> &Self::Target {
            &self.db
        }
    }

    pub fn with_read_only<T>(db: &RelationalDB, f: impl FnOnce(&mut Tx) -> T) -> T {
        db.with_read_only(Workload::ForTests, f)
    }

    pub fn with_auto_commit<A, E: From<DBError>>(
        db: &RelationalDB,
        f: impl FnOnce(&mut MutTx) -> Result<A, E>,
    ) -> Result<A, E> {
        db.with_auto_commit(Workload::ForTests, f)
    }

    pub fn begin_tx(db: &RelationalDB) -> TxId {
        db.begin_tx(Workload::ForTests)
    }

    pub fn begin_mut_tx(db: &RelationalDB) -> MutTxId {
        db.begin_mut_tx(IsolationLevel::Serializable, Workload::ForTests)
    }

    pub fn insert<'a, T: Serialize>(
        db: &'a RelationalDB,
        tx: &'a mut MutTx,
        table_id: TableId,
        row: &T,
    ) -> Result<(AlgebraicValue, RowRef<'a>), DBError> {
        let (gen_cols, row_ref, _) = db.insert(tx, table_id, &to_vec(row).unwrap())?;
        let gen_cols = row_ref.project(&gen_cols).unwrap();
        Ok((gen_cols, row_ref))
    }

    /// Allocate a backing table in the datastore for a view
    pub fn create_view_for_test(
        db: &RelationalDB,
        name: &str,
        schema: &[(&'static str, AlgebraicType)],
        is_anonymous: bool,
    ) -> Result<(ViewId, TableId), DBError> {
        let mut builder = RawModuleDefV9Builder::new();

        // Add the view's product type to the typespace
        let name = RawIdentifier::new(name);
        let type_ref = builder.add_algebraic_type(
            [],
            name.clone(),
            AlgebraicType::Product(ProductType::from_iter(schema.iter().cloned())),
            true,
        );

        builder.add_view(
            name.clone(),
            0,
            true,
            is_anonymous,
            ProductType::unit(),
            AlgebraicType::array(AlgebraicType::Ref(type_ref)),
        );

        let module_def: ModuleDef = builder.finish().try_into()?;
        let view_def: &ViewDef = module_def.view(&*name).expect("view not found");

        // Allocate a backing table and return its table id
        db.with_auto_commit(Workload::Internal, |tx| db.create_view(tx, &module_def, view_def))
    }

    /// Insert a row into a view's backing table
    pub fn insert_into_view<'a>(
        db: &'a RelationalDB,
        tx: &'a mut MutTx,
        table_id: TableId,
        sender: Option<Identity>,
        row: ProductValue,
    ) -> Result<RowRef<'a>, DBError> {
        let meta_cols = match sender {
            Some(identity) => vec![MutTxId::view_arg_hash(identity)],
            None => vec![MutTxId::anonymous_view_arg_hash()],
        };
        let cols = meta_cols.into_iter().chain(row.elements);
        let row = ProductValue::from_iter(cols);
        db.insert(tx, table_id, &to_vec(&row).unwrap())
            .map(|(_, row_ref, _)| row_ref)
    }

    /// An in-memory commitlog used for tests that want to replay a known history.
    pub struct TestHistory(commitlog::commitlog::Generic<commitlog::repo::Memory, Txdata>);

    impl durability::History for TestHistory {
        type TxData = Txdata;

        fn fold_transactions_from<D>(&self, offset: TxOffset, decoder: D) -> Result<(), D::Error>
        where
            D: commitlog::Decoder,
            D::Error: From<commitlog::error::Traversal>,
        {
            self.0.fold_transactions_from(offset, decoder)
        }

        fn transactions_from<'a, D>(
            &self,
            offset: TxOffset,
            decoder: &'a D,
        ) -> impl Iterator<Item = Result<commitlog::Transaction<Self::TxData>, D::Error>>
        where
            D: commitlog::Decoder<Record = Self::TxData>,
            D::Error: From<commitlog::error::Traversal>,
            Self::TxData: 'a,
        {
            self.0.transactions_from(offset, decoder)
        }

        fn tx_range_hint(&self) -> (TxOffset, Option<TxOffset>) {
            let min = self.0.min_committed_offset().unwrap_or_default();
            let max = self.0.max_committed_offset();

            (min, max)
        }
    }

    impl TestHistory {
        pub fn from_txes(txes: impl IntoIterator<Item = Txdata>) -> Self {
            let mut log = commitlog::tests::helpers::mem_log::<Txdata>(32);
            commitlog::tests::helpers::fill_log_with(&mut log, txes);
            Self(log)
        }
    }

    pub fn make_snapshot(
        dir: SnapshotsPath,
        identity: Identity,
        replica: u64,
        compress: CompressType,
        delete_if_exists: bool,
    ) -> (SnapshotsPath, SnapshotRepository) {
        let path = dir.0.join(format!("{replica}_{compress:?}"));
        if delete_if_exists && path.exists() {
            std::fs::remove_dir_all(&path).unwrap();
        }
        let dir = SnapshotsPath::from_path_unchecked(path);
        dir.create().unwrap();
        let snapshot = SnapshotRepository::open(dir.clone(), identity, replica).unwrap();

        (dir, snapshot)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::disallowed_macros)]

    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::fs::OpenOptions;
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use super::tests_utils::begin_mut_tx;
    use super::*;
    use crate::relational_db::tests_utils::{begin_tx, create_view_for_test, insert, make_snapshot, TestDB};
    use anyhow::bail;
    use bytes::Bytes;
    use commitlog::payload::txdata;
    use commitlog::Commitlog;
    use pretty_assertions::{assert_eq, assert_matches};
    use spacetimedb_data_structures::map::IntMap;
    use spacetimedb_datastore::error::{DatastoreError, IndexError};
    use spacetimedb_datastore::execution_context::ReducerContext;
    use spacetimedb_datastore::locking_tx_datastore::ViewInstanceArgs;
    use spacetimedb_datastore::system_tables::{
        system_table_schema_rows, system_tables, AlgebraicTypeViaBytes, StColumnRow, StConstraintRow, StIndexRow,
        StSequenceRow, StTableRow, ST_COLUMN_ID, ST_CONSTRAINT_ID, ST_INDEX_ID, ST_SEQUENCE_ID, ST_TABLE_ID,
    };
    use spacetimedb_fs_utils::compression::CompressType;
    use spacetimedb_lib::db::auth::StTableType;
    use spacetimedb_lib::db::raw_def::v9::{btree, RawTableDefBuilder};
    use spacetimedb_lib::error::ResultTest;
    use spacetimedb_lib::Identity;
    use spacetimedb_lib::Timestamp;
    use spacetimedb_paths::server::ReplicaDir;
    use spacetimedb_paths::FromPathUnchecked;
    use spacetimedb_sats::buffer::BufReader;
    use spacetimedb_sats::product;
    use spacetimedb_schema::identifier::Identifier;
    use spacetimedb_schema::schema::RowLevelSecuritySchema;
    use spacetimedb_snapshot::CompressionStats;
    #[cfg(unix)]
    use spacetimedb_snapshot::Snapshot;
    use spacetimedb_table::read_column::ReadColumn;
    use spacetimedb_table::table::RowRef;
    use tempfile::TempDir;
    use tests::tests_utils::TestHistory;

    fn my_table(col_type: AlgebraicType) -> TableSchema {
        table("MyTable", ProductType::from([("my_col", col_type)]), |builder| builder)
    }

    fn table(
        name: &str,
        columns: ProductType,
        f: impl FnOnce(RawTableDefBuilder<'_>) -> RawTableDefBuilder,
    ) -> TableSchema {
        let mut builder = RawModuleDefV9Builder::new();
        f(builder.build_table_with_new_type(RawIdentifier::new(name), columns, true));
        let raw = builder.finish();
        let def: ModuleDef = raw.try_into().expect("table validation failed");
        let table = def.table(name).expect("table not found");
        TableSchema::from_module_def(&def, table, (), TableId::SENTINEL)
    }

    fn view_module_def() -> ModuleDef {
        let mut builder = RawModuleDefV9Builder::new();

        let return_type_ref = builder.add_algebraic_type(
            [],
            "my_view_return_type",
            AlgebraicType::product([("b", AlgebraicType::U8)]),
            true,
        );
        builder.add_view(
            "my_view",
            0,
            true,
            false,
            ProductType::unit(),
            AlgebraicType::array(AlgebraicType::Ref(return_type_ref)),
        );
        let raw = builder.finish();
        raw.try_into().expect("table validation failed")
    }

    fn table_auto_inc() -> TableSchema {
        table(
            "MyTable",
            ProductType::from([("my_col", AlgebraicType::I64)]),
            |builder| {
                builder
                    .with_primary_key(0)
                    .with_column_sequence(0)
                    .with_unique_constraint(0)
                    .with_index_no_accessor_name(btree(0))
            },
        )
    }

    fn table_indexed(is_unique: bool) -> TableSchema {
        table(
            "MyTable",
            ProductType::from([("my_col", AlgebraicType::I64), ("other_col", AlgebraicType::I64)]),
            |builder| {
                let builder = builder.with_index_no_accessor_name(btree(0));

                if is_unique {
                    builder.with_unique_constraint(col_list![0])
                } else {
                    builder
                }
            },
        )
    }

    #[test]
    fn test() -> ResultTest<()> {
        let stdb = TestDB::durable()?;

        let mut tx = begin_mut_tx(&stdb);
        stdb.create_table(&mut tx, my_table(AlgebraicType::I32))?;
        stdb.commit_tx(tx)?;

        Ok(())
    }

    #[test]
    fn test_open_twice() -> ResultTest<()> {
        let stdb = TestDB::durable()?;

        let mut tx = begin_mut_tx(&stdb);
        stdb.create_table(&mut tx, my_table(AlgebraicType::I32))?;
        stdb.commit_tx(tx)?;

        match TestDB::open_existing_durable(
            stdb.path().unwrap(),
            stdb.runtime().unwrap().clone(),
            0,
            stdb.database_identity(),
            stdb.owner_identity().into(),
            false,
        ) {
            Ok(_) => {
                panic!("Allowed to open database twice")
            }
            Err(e) => match e {
                DBError::Database(DatabaseError::DatabasedOpened(_, _)) => {}
                err => {
                    panic!("Failed with error {err:?}")
                }
            },
        }

        Ok(())
    }

    fn setup_view(stdb: &TestDB) -> ResultTest<(ViewId, TableId, ModuleDef, ViewDef)> {
        let module_def = view_module_def();
        let view_def = module_def.view("my_view").unwrap();

        let mut tx = begin_mut_tx(stdb);
        let (view_id, table_id) = stdb.create_view(&mut tx, &module_def, view_def)?;
        stdb.commit_tx(tx)?;

        Ok((view_id, table_id, module_def.clone(), view_def.clone()))
    }

    fn setup_anonymous_view(stdb: &TestDB) -> ResultTest<(ViewId, TableId)> {
        Ok(create_view_for_test(
            stdb,
            "my_anonymous_view",
            &[("b", AlgebraicType::U8)],
            true,
        )?)
    }

    fn insert_view_row(stdb: &TestDB, view_id: ViewId, table_id: TableId, sender: Identity, v: u8) -> ResultTest<()> {
        let row_pv = |v: u8| product![v];

        let mut tx = begin_mut_tx(stdb);
        let args = ViewInstanceArgs::Sender {
            sender,
            args: ProductValue::default(),
        };
        tx.subscribe_view(ViewCallInfo::from_args(view_id, &args), args, sender)?;
        stdb.materialize_view(&mut tx, table_id, sender, vec![row_pv(v)])?;
        stdb.commit_tx(tx)?;

        Ok(())
    }

    fn project_views(stdb: &TestDB, table_id: TableId, sender: Identity) -> Vec<ProductValue> {
        let tx = begin_tx(stdb);
        let arg_hash = MutTxId::view_arg_hash(sender);

        stdb.iter_by_col_eq(&tx, table_id, VIEW_ARG_HASH_COL, &arg_hash)
            .unwrap()
            .map(|row| {
                let pv = row.unwrap().to_product_value();
                ProductValue {
                    elements: pv.elements.iter().skip(1).cloned().collect(),
                }
            })
            .collect()
    }

    fn project_anonymous_views(stdb: &TestDB, table_id: TableId) -> Vec<ProductValue> {
        let tx = begin_tx(stdb);
        let arg_hash = MutTxId::anonymous_view_arg_hash();

        stdb.iter_by_col_eq(&tx, table_id, VIEW_ARG_HASH_COL, &arg_hash)
            .unwrap()
            .map(|row| {
                let pv = row.unwrap().to_product_value();
                ProductValue {
                    elements: pv.elements.iter().skip(1).cloned().collect(),
                }
            })
            .collect()
    }

    fn update_last_called(stdb: &TestDB, view_call: ViewCallInfo, last_called: Timestamp) -> ResultTest<()> {
        let mut tx = begin_mut_tx(stdb);
        let args = tx
            .view_instance_args(&view_call)
            .expect("view instance should exist before updating last_called");
        tx.update_view_timestamp_at(view_call, args, last_called)?;
        stdb.commit_tx(tx)?;
        Ok(())
    }

    #[test]
    fn test_view_tables_are_ephemeral_in_commitlog() -> ResultTest<()> {
        let stdb = TestDB::durable_without_snapshot_repo()?;

        let (view_id, table_id, _, _) = setup_view(&stdb)?;

        // Write some rows (reusing the same helper)
        insert_view_row(&stdb, view_id, table_id, Identity::ONE, 10)?;
        insert_view_row(&stdb, view_id, table_id, Identity::ZERO, 20)?;

        assert!(
            !project_views(&stdb, table_id, Identity::ZERO).is_empty(),
            "View table should NOT be empty after insert"
        );

        // Reopen the database — view tables must not persist
        let stdb = stdb.reopen()?;

        // Validate that the view's backing table has been removed
        assert!(
            project_views(&stdb, table_id, Identity::ZERO).is_empty(),
            "View table should be empty after reopening the database"
        );

        let tx = begin_mut_tx(&stdb);
        let subscribers = tx.active_subscribers_for_view(view_id);
        assert!(
            subscribers.is_empty(),
            "view lifecycle subscribers should be empty after reopening the database"
        );
        Ok(())
    }

    #[test]
    fn test_view_materialization_does_not_consume_tx_offset() -> ResultTest<()> {
        let stdb = TestDB::durable_without_snapshot_repo()?;

        let (tx_offset_1, view_id, table_id) = {
            let module_def = view_module_def();
            let view_def = module_def.view("my_view").unwrap();

            let mut tx = begin_mut_tx(&stdb);
            let (view_id, table_id) = stdb.create_view(&mut tx, &module_def, view_def)?;
            let (tx_offset, tx_data, ..) = stdb.commit_tx(tx)?.unwrap();
            assert_eq!(Some(tx_offset), tx_data.tx_offset());

            (tx_offset, view_id, table_id)
        };

        let mut tx = begin_mut_tx(&stdb);
        let args = ViewInstanceArgs::Sender {
            sender: Identity::ONE,
            args: ProductValue::default(),
        };
        tx.subscribe_view(ViewCallInfo::from_args(view_id, &args), args, Identity::ONE)?;
        stdb.materialize_view(&mut tx, table_id, Identity::ONE, vec![product![10u8]])?;
        let (tx_offset_2, tx_data, ..) = stdb.commit_tx(tx)?.unwrap();

        // `tx_data.tx_offset()` should return `None`,
        // so that it is not considered for durability.
        // The tx offset reported for confirmed reads should stay the same.
        assert!(tx_data.tx_offset().is_none());
        assert_eq!(tx_offset_1, tx_offset_2);

        Ok(())
    }

    #[test]
    fn test_view_tables_are_ephemeral_with_snapshot() -> ResultTest<()> {
        let stdb = TestDB::durable()?;

        let (view_id, table_id, _, _) = setup_view(&stdb)?;

        // Write some rows (reusing the same helper)
        insert_view_row(&stdb, view_id, table_id, Identity::ONE, 10)?;
        insert_view_row(&stdb, view_id, table_id, Identity::ZERO, 20)?;

        assert!(
            !project_views(&stdb, table_id, Identity::ZERO).is_empty(),
            "View table should NOT be empty after insert"
        );

        let root = stdb.path().unwrap().snapshots();
        let (_, repo) = make_snapshot(root.clone(), Identity::ZERO, 0, CompressType::None, false);
        stdb.take_snapshot(&repo)?.expect("snapshot should succeed");

        // Reopen the database — view tables must not persist
        let stdb = stdb.reopen()?;

        // Validate that the view's backing table has been removed
        assert!(
            project_views(&stdb, table_id, Identity::ZERO).is_empty(),
            "View table should be empty after reopening the database"
        );

        let tx = begin_mut_tx(&stdb);
        let subscribers = tx.active_subscribers_for_view(view_id);
        assert!(
            subscribers.is_empty(),
            "view lifecycle subscribers should be empty after reopening the database"
        );
        Ok(())
    }

    #[test]
    fn test_views() -> ResultTest<()> {
        let stdb = TestDB::durable()?;

        let (view_id, table_id, _, _) = setup_view(&stdb)?;

        let sender1 = Identity::ONE;

        // Sender 1 insert
        insert_view_row(&stdb, view_id, table_id, sender1, 42)?;

        assert_eq!(
            project_views(&stdb, table_id, sender1)[0],
            product![42u8],
            "View row not inserted correctly"
        );

        // Sender 2 insert
        let sender2 = Identity::ZERO;
        let before_sender2 = Instant::now();
        insert_view_row(&stdb, view_id, table_id, sender2, 84)?;

        assert_eq!(
            project_views(&stdb, table_id, sender2)[0],
            product![84u8],
            "Sender 2 view row not inserted correctly"
        );

        // Restart database (view rows should NOT persist)
        let stdb = stdb.reopen()?;

        assert!(
            project_views(&stdb, table_id, sender1).is_empty(),
            "Sender 1 rows should NOT persist after reopen"
        );
        assert!(
            project_views(&stdb, table_id, sender2).is_empty(),
            "Sender 2 rows should NOT persist after reopen"
        );

        let tx = begin_mut_tx(&stdb);
        let subscribers = tx.active_subscribers_for_view(view_id);
        assert!(
            subscribers.is_empty(),
            "view lifecycle subscribers should also be cleared after restart"
        );
        stdb.commit_tx(tx)?;

        // Reinsert after restart
        insert_view_row(&stdb, view_id, table_id, sender2, 91)?;
        assert_eq!(
            project_views(&stdb, table_id, sender2)[0],
            product![91u8],
            "Post-restart inserted rows must appear"
        );

        // Clean expired rows
        let mut tx = begin_mut_tx(&stdb);
        tx.clear_expired_views(
            Instant::now().saturating_duration_since(before_sender2),
            VIEW_CLEANUP_BUDGET,
            VIEW_CLEANUP_BATCH_SIZE,
        )?;
        stdb.commit_tx(tx)?;

        // Only sender2 exists after reinsertion
        assert!(
            project_views(&stdb, table_id, sender1).is_empty(),
            "Sender 1 should remain empty"
        );
        assert_eq!(
            project_views(&stdb, table_id, sender2)[0],
            product![91u8],
            "Sender 2 row should remain"
        );

        // And lifecycle state must reflect only sender2.
        let tx = begin_mut_tx(&stdb);
        let mut subscribers = tx.active_subscribers_for_view(view_id);
        subscribers.sort_by_key(|(identity, _)| identity.to_u256());
        assert_eq!(subscribers, vec![(sender2, 1)]);

        Ok(())
    }

    /// Regression test for anonymous-view cleanup.
    ///
    /// If one subscriber row has expired but another subscriber for the same anonymous
    /// view is still live, cleanup must delete only the stale bookkeeping row and keep
    /// the shared materialized backing table intact.
    #[test]
    fn test_anonymous_view_cleanup_keeps_rows_for_live_subscribers() -> ResultTest<()> {
        let stdb = TestDB::durable()?;
        let (view_id, table_id) = setup_anonymous_view(&stdb)?;

        let stale_sender = Identity::ONE;
        let live_sender = Identity::ZERO;

        let mut tx = begin_mut_tx(&stdb);
        let view_call = ViewCallInfo::anonymous(view_id);
        tx.subscribe_view(
            view_call.clone(),
            ViewInstanceArgs::Anonymous {
                args: ProductValue::default(),
            },
            stale_sender,
        )?;
        tx.subscribe_view(
            view_call.clone(),
            ViewInstanceArgs::Anonymous {
                args: ProductValue::default(),
            },
            live_sender,
        )?;
        stdb.materialize_view_call(&mut tx, table_id, view_call, vec![product![42u8]])?;
        stdb.commit_tx(tx)?;

        let mut tx = begin_mut_tx(&stdb);
        tx.unsubscribe_view(ViewCallInfo::anonymous(view_id), stale_sender)?;
        stdb.commit_tx(tx)?;

        // Make one row definitely expired without relying on wall-clock sleeps.
        update_last_called(&stdb, ViewCallInfo::anonymous(view_id), Timestamp::UNIX_EPOCH)?;

        let mut tx = begin_mut_tx(&stdb);
        tx.update_view_timestamp(
            ViewCallInfo::anonymous(view_id),
            ViewInstanceArgs::Anonymous {
                args: ProductValue::default(),
            },
        )?;
        stdb.commit_tx(tx)?;

        // Cleanup should remove only the stale subscriber row and keep the shared
        // anonymous materialization because another subscriber is still live.
        let mut tx = begin_mut_tx(&stdb);
        let _result = tx.clear_expired_views(Duration::from_secs(1), VIEW_CLEANUP_BUDGET, VIEW_CLEANUP_BATCH_SIZE)?;
        stdb.commit_tx(tx)?;

        assert_eq!(
            project_anonymous_views(&stdb, table_id),
            vec![product![42u8]],
            "anonymous view rows should survive cleanup while another identity is still subscribed"
        );

        let tx = begin_mut_tx(&stdb);
        let mut subscribers = tx.active_subscribers_for_view(view_id);
        subscribers.sort_by_key(|(identity, _)| identity.to_u256());
        assert_eq!(subscribers, vec![(live_sender, 1)]);

        Ok(())
    }

    /// Regression test for anonymous-view cleanup.
    ///
    /// Once the final subscriber row for an anonymous view has expired, cleanup must
    /// remove both the stale bookkeeping row and the shared materialized backing table.
    #[test]
    fn test_anonymous_view_cleanup_clears_rows_when_unused() -> ResultTest<()> {
        let stdb = TestDB::durable()?;
        let (view_id, table_id) = setup_anonymous_view(&stdb)?;

        let sender = Identity::ONE;

        let mut tx = begin_mut_tx(&stdb);
        let view_call = ViewCallInfo::anonymous(view_id);
        tx.subscribe_view(
            view_call.clone(),
            ViewInstanceArgs::Anonymous {
                args: ProductValue::default(),
            },
            sender,
        )?;
        stdb.materialize_view_call(&mut tx, table_id, view_call, vec![product![42u8]])?;
        stdb.commit_tx(tx)?;

        let mut tx = begin_mut_tx(&stdb);
        tx.unsubscribe_view(ViewCallInfo::anonymous(view_id), sender)?;
        stdb.commit_tx(tx)?;

        // Mark the unsubscribed row as expired so cleanup can process it immediately.
        update_last_called(&stdb, ViewCallInfo::anonymous(view_id), Timestamp::UNIX_EPOCH)?;

        // With no remaining subscriber rows, cleanup should drop the shared
        // anonymous materialization and remove the bookkeeping row.
        let mut tx = begin_mut_tx(&stdb);
        let _result = tx.clear_expired_views(Duration::from_secs(1), VIEW_CLEANUP_BUDGET, VIEW_CLEANUP_BATCH_SIZE)?;
        stdb.commit_tx(tx)?;

        assert!(
            project_anonymous_views(&stdb, table_id).is_empty(),
            "anonymous view rows should be cleared once no entries remain"
        );

        let tx = begin_mut_tx(&stdb);
        let subscribers = tx.active_subscribers_for_view(view_id);
        assert!(subscribers.is_empty());

        Ok(())
    }
    #[test]
    fn test_table_name() -> ResultTest<()> {
        let stdb = TestDB::durable()?;

        let mut tx = begin_mut_tx(&stdb);
        let table_id = stdb.create_table(&mut tx, my_table(AlgebraicType::I32))?;
        let t_id = stdb.table_id_from_name_mut(&tx, "MyTable")?;
        assert_eq!(t_id, Some(table_id));
        Ok(())
    }

    #[test]
    fn test_column_name() -> ResultTest<()> {
        let stdb = TestDB::durable()?;

        let mut tx = begin_mut_tx(&stdb);
        stdb.create_table(&mut tx, my_table(AlgebraicType::I32))?;
        let table_id = stdb.table_id_from_name_mut(&tx, "MyTable")?.unwrap();
        let schema = stdb.schema_for_table_mut(&tx, table_id)?;
        let col = schema.columns().iter().find(|x| &*x.col_name == "my_col").unwrap();
        assert_eq!(col.col_pos, 0.into());
        Ok(())
    }

    #[test]
    fn test_create_table_pre_commit() -> ResultTest<()> {
        let stdb = TestDB::durable()?;

        let mut tx = begin_mut_tx(&stdb);
        let schema = my_table(AlgebraicType::I32);
        stdb.create_table(&mut tx, schema.clone())?;
        let result = stdb.create_table(&mut tx, schema);
        result.expect_err("create_table should error when called twice");
        Ok(())
    }

    fn read_first_col<T: ReadColumn>(row: Result<RowRef<'_>, DatastoreError>) -> T {
        row.unwrap().read_col(0).unwrap()
    }

    fn collect_sorted<T: ReadColumn + Ord>(stdb: &RelationalDB, tx: &MutTx, table_id: TableId) -> ResultTest<Vec<T>> {
        let mut rows = stdb.iter_mut(tx, table_id)?.map(read_first_col).collect::<Vec<T>>();
        rows.sort();
        Ok(rows)
    }

    fn collect_from_sorted<T: ReadColumn + Into<AlgebraicValue> + Ord>(
        stdb: &RelationalDB,
        tx: &MutTx,
        table_id: TableId,
        from: T,
    ) -> ResultTest<Vec<T>> {
        let from: AlgebraicValue = from.into();
        let mut rows = stdb
            .iter_by_col_range_mut(tx, table_id, 0, from..)?
            .map(read_first_col)
            .collect::<Vec<T>>();
        rows.sort();
        Ok(rows)
    }

    fn insert_three_i32s(stdb: &RelationalDB, tx: &mut MutTx, table_id: TableId) -> ResultTest<()> {
        for v in [-1, 0, 1] {
            insert(stdb, tx, table_id, &product![v])?;
        }
        Ok(())
    }

    #[test]
    fn test_pre_commit() -> ResultTest<()> {
        let stdb = TestDB::durable()?;

        let mut tx = begin_mut_tx(&stdb);
        let table_id = stdb.create_table(&mut tx, my_table(AlgebraicType::I32))?;

        insert_three_i32s(&stdb, &mut tx, table_id)?;
        assert_eq!(collect_sorted::<i32>(&stdb, &tx, table_id)?, vec![-1, 0, 1]);
        Ok(())
    }

    #[test]
    fn test_post_commit() -> ResultTest<()> {
        let stdb = TestDB::durable()?;

        let mut tx = begin_mut_tx(&stdb);

        let table_id = stdb.create_table(&mut tx, my_table(AlgebraicType::I32))?;

        insert_three_i32s(&stdb, &mut tx, table_id)?;
        stdb.commit_tx(tx)?;

        let tx = begin_mut_tx(&stdb);
        assert_eq!(collect_sorted::<i32>(&stdb, &tx, table_id)?, vec![-1, 0, 1]);
        Ok(())
    }

    #[test]
    fn test_filter_range_pre_commit() -> ResultTest<()> {
        let stdb = TestDB::durable()?;

        let mut tx = begin_mut_tx(&stdb);

        let table_id = stdb.create_table(&mut tx, my_table(AlgebraicType::I32))?;
        insert_three_i32s(&stdb, &mut tx, table_id)?;
        assert_eq!(collect_from_sorted(&stdb, &tx, table_id, 0i32)?, vec![0, 1]);
        Ok(())
    }

    #[test]
    fn test_filter_range_post_commit() -> ResultTest<()> {
        let stdb = TestDB::durable()?;

        let mut tx = begin_mut_tx(&stdb);

        let table_id = stdb.create_table(&mut tx, my_table(AlgebraicType::I32))?;

        insert_three_i32s(&stdb, &mut tx, table_id)?;
        stdb.commit_tx(tx)?;

        let tx = begin_mut_tx(&stdb);
        assert_eq!(collect_from_sorted(&stdb, &tx, table_id, 0i32)?, vec![0, 1]);
        Ok(())
    }

    #[test]
    fn test_create_table_rollback() -> ResultTest<()> {
        let stdb = TestDB::durable()?;

        let mut tx = begin_mut_tx(&stdb);

        let table_id = stdb.create_table(&mut tx, my_table(AlgebraicType::I32))?;
        let _ = stdb.rollback_mut_tx(tx);

        let tx = begin_mut_tx(&stdb);
        let result = stdb.table_id_from_name_mut(&tx, "MyTable")?;
        assert!(
            result.is_none(),
            "Table should not exist, so table_id_from_name should return none"
        );

        let result = stdb.table_name_from_id_mut(&tx, table_id)?;
        assert!(
            result.is_none(),
            "Table should not exist, so table_name_from_id_mut should return none",
        );
        Ok(())
    }

    #[test]
    fn test_rollback() -> ResultTest<()> {
        let stdb = TestDB::durable()?;

        let mut tx = begin_mut_tx(&stdb);

        let table_id = stdb.create_table(&mut tx, my_table(AlgebraicType::I32))?;
        stdb.commit_tx(tx)?;

        let mut tx = begin_mut_tx(&stdb);
        insert_three_i32s(&stdb, &mut tx, table_id)?;
        let _ = stdb.rollback_mut_tx(tx);

        let tx = begin_mut_tx(&stdb);
        assert_eq!(collect_sorted::<i32>(&stdb, &tx, table_id)?, Vec::<i32>::new());
        Ok(())
    }

    #[test]
    fn test_auto_inc() -> ResultTest<()> {
        let stdb = TestDB::durable()?;

        let mut tx = begin_mut_tx(&stdb);
        let schema = table_auto_inc();
        let table_id = stdb.create_table(&mut tx, schema)?;

        let sequence = stdb.sequence_id_from_name(&tx, "MyTable_my_col_seq")?;
        assert!(sequence.is_some(), "Sequence not created");

        insert(&stdb, &mut tx, table_id, &product![0i64])?;
        insert(&stdb, &mut tx, table_id, &product![0i64])?;

        assert_eq!(collect_from_sorted(&stdb, &tx, table_id, 0i64)?, vec![1, 2]);
        Ok(())
    }

    #[test]
    fn test_auto_inc_disable() -> ResultTest<()> {
        let stdb = TestDB::durable()?;

        let mut tx = begin_mut_tx(&stdb);
        let schema = table_auto_inc();
        let table_id = stdb.create_table(&mut tx, schema)?;

        let sequence = stdb.sequence_id_from_name(&tx, "MyTable_my_col_seq")?;
        assert!(sequence.is_some(), "Sequence not created");

        insert(&stdb, &mut tx, table_id, &product![5i64])?;
        insert(&stdb, &mut tx, table_id, &product![6i64])?;

        assert_eq!(collect_from_sorted(&stdb, &tx, table_id, 0i64)?, vec![5, 6]);
        Ok(())
    }

    #[test]
    fn test_auto_inc_reload() -> ResultTest<()> {
        let _ = env_logger::builder()
            .filter_level(log::LevelFilter::Trace)
            .format_timestamp(None)
            .is_test(true)
            .try_init();

        let stdb = TestDB::durable()?;

        let mut tx = begin_mut_tx(&stdb);
        let schema = table_auto_inc();

        let table_id = stdb.create_table(&mut tx, schema)?;

        let sequence = stdb.sequence_id_from_name(&tx, "MyTable_my_col_seq")?;
        assert!(sequence.is_some(), "Sequence not created");

        insert(&stdb, &mut tx, table_id, &product![0i64])?;
        assert_eq!(collect_from_sorted(&stdb, &tx, table_id, 0i64)?, vec![1]);

        stdb.commit_tx(tx)?;

        let stdb = stdb.reopen()?;

        let mut tx = begin_mut_tx(&stdb);
        insert(&stdb, &mut tx, table_id, &product![0i64]).unwrap();

        // Check the second row is directly after the first, as we perform no preallocation.
        // The property we actually care about is that the next value is greater than the previous.
        assert_eq!(collect_from_sorted(&stdb, &tx, table_id, 0i64)?, vec![1, 2]);
        stdb.commit_tx(tx)?;

        let stdb = stdb.reopen()?;
        let mut tx = begin_mut_tx(&stdb);
        insert(&stdb, &mut tx, table_id, &product![0i64]).unwrap();
        // The next value will not have a gap because we do not preallocate.
        // The property we actually care about is that it is larger than the previous two values.
        assert_eq!(collect_from_sorted(&stdb, &tx, table_id, 0i64)?[2], 3);
        Ok(())
    }

    #[test]
    fn test_indexed() -> ResultTest<()> {
        let stdb = TestDB::durable()?;

        let mut tx = begin_mut_tx(&stdb);
        let schema = table_indexed(false);

        let table_id = stdb.create_table(&mut tx, schema)?;

        assert!(
            stdb.index_id_from_name(&tx, "MyTable_my_col_idx_btree")?.is_some(),
            "Index not created"
        );

        insert(&stdb, &mut tx, table_id, &product![1i64, 1i64])?;
        insert(&stdb, &mut tx, table_id, &product![1i64, 1i64])?;

        assert_eq!(collect_from_sorted(&stdb, &tx, table_id, 0i64)?, vec![1]);
        Ok(())
    }

    #[test]
    fn test_row_count() -> ResultTest<()> {
        let stdb = TestDB::durable()?;

        let mut tx = begin_mut_tx(&stdb);
        let schema = my_table(AlgebraicType::I64);
        let table_id = stdb.create_table(&mut tx, schema)?;
        insert(&stdb, &mut tx, table_id, &product![1i64])?;
        insert(&stdb, &mut tx, table_id, &product![2i64])?;
        stdb.commit_tx(tx)?;

        let stdb = stdb.reopen()?;
        let tx = begin_tx(&stdb);
        assert_eq!(tx.table_row_count(table_id).unwrap(), 2);
        Ok(())
    }

    // Because we don't create `rls` when first creating the database, check we pass the bootstrap
    #[test]
    fn test_row_level_reopen() -> ResultTest<()> {
        let stdb = TestDB::durable()?;
        let mut tx = begin_mut_tx(&stdb);

        let schema = my_table(AlgebraicType::I64);
        let table_id = stdb.create_table(&mut tx, schema)?;

        let rls = RowLevelSecuritySchema {
            sql: "SELECT * FROM bar".into(),
            table_id,
        };

        tx.create_row_level_security(rls)?;
        stdb.commit_tx(tx)?;

        let stdb = stdb.reopen()?;
        let tx = begin_mut_tx(&stdb);

        assert_eq!(
            tx.row_level_security_for_table_id(table_id)?,
            vec![RowLevelSecuritySchema {
                sql: "SELECT * FROM bar".into(),
                table_id,
            }]
        );

        Ok(())
    }

    #[test]
    fn test_unique() -> ResultTest<()> {
        let stdb = TestDB::durable()?;

        let mut tx = begin_mut_tx(&stdb);

        let schema = table_indexed(true);
        let table_id = stdb.create_table(&mut tx, schema).expect("stdb.create_table failed");

        assert!(
            stdb.index_id_from_name(&tx, "MyTable_my_col_idx_btree")
                .expect("index_id_from_name failed")
                .is_some(),
            "Index not created"
        );

        insert(&stdb, &mut tx, table_id, &product![1i64, 0i64]).expect("stdb.insert failed");
        match insert(&stdb, &mut tx, table_id, &product![1i64, 1i64]) {
            Ok(_) => panic!("Allow to insert duplicate row"),
            Err(DBError::Datastore(DatastoreError::Index(IndexError::UniqueConstraintViolation { .. }))) => {}
            Err(err) => panic!("Expected error `UniqueConstraintViolation`, got {err}"),
        }

        Ok(())
    }

    #[test]
    fn test_identity() -> ResultTest<()> {
        let stdb = TestDB::durable()?;

        let mut tx = begin_mut_tx(&stdb);
        let schema = table(
            "MyTable",
            ProductType::from([("my_col", AlgebraicType::I64)]),
            |builder| {
                builder
                    .with_column_sequence(0)
                    .with_unique_constraint(0)
                    .with_index_no_accessor_name(btree(0))
            },
        );

        let table_id = stdb.create_table(&mut tx, schema)?;

        assert!(
            stdb.index_id_from_name(&tx, "MyTable_my_col_idx_btree")?.is_some(),
            "Index not created"
        );

        let sequence = stdb.sequence_id_from_name(&tx, "MyTable_my_col_seq")?;
        assert!(sequence.is_some(), "Sequence not created");

        insert(&stdb, &mut tx, table_id, &product![0i64])?;
        insert(&stdb, &mut tx, table_id, &product![0i64])?;

        assert_eq!(collect_from_sorted(&stdb, &tx, table_id, 0i64)?, vec![1, 2]);
        Ok(())
    }

    #[test]
    fn test_cascade_drop_table() -> ResultTest<()> {
        let stdb = TestDB::durable()?;

        let mut tx = begin_mut_tx(&stdb);

        let schema = table(
            "MyTable",
            ProductType::from([
                ("col1", AlgebraicType::I64),
                ("col2", AlgebraicType::I64),
                ("col3", AlgebraicType::I64),
                ("col4", AlgebraicType::I64),
            ]),
            |builder| {
                builder
                    .with_index_no_accessor_name(btree(0))
                    .with_index_no_accessor_name(btree(1))
                    .with_index_no_accessor_name(btree(2))
                    .with_index_no_accessor_name(btree(3))
                    .with_unique_constraint(0)
                    .with_unique_constraint(1)
                    .with_unique_constraint(3)
                    .with_column_sequence(0)
            },
        );

        let table_id = stdb.create_table(&mut tx, schema)?;

        let indexes = stdb
            .iter_mut(&tx, ST_INDEX_ID)?
            .map(|x| StIndexRow::try_from(x.unwrap()).unwrap())
            .filter(|x| x.table_id == table_id)
            .collect::<Vec<_>>();
        assert_eq!(indexes.len(), 4, "Wrong number of indexes: {:#?}", indexes);

        let sequences = stdb
            .iter_mut(&tx, ST_SEQUENCE_ID)?
            .map(|x| StSequenceRow::try_from(x.unwrap()).unwrap())
            .filter(|x| x.table_id == table_id)
            .collect::<Vec<_>>();
        assert_eq!(sequences.len(), 1, "Wrong number of sequences");

        let constraints = stdb
            .iter_mut(&tx, ST_CONSTRAINT_ID)?
            .map(|x| StConstraintRow::try_from(x.unwrap()).unwrap())
            .filter(|x| x.table_id == table_id)
            .collect::<Vec<_>>();
        assert_eq!(constraints.len(), 3, "Wrong number of constraints");

        stdb.drop_table(&mut tx, table_id)?;

        let indexes = stdb
            .iter_mut(&tx, ST_INDEX_ID)?
            .map(|x| StIndexRow::try_from(x.unwrap()).unwrap())
            .filter(|x| x.table_id == table_id)
            .collect::<Vec<_>>();
        assert_eq!(indexes.len(), 0, "Wrong number of indexes DROP");

        let sequences = stdb
            .iter_mut(&tx, ST_SEQUENCE_ID)?
            .map(|x| StSequenceRow::try_from(x.unwrap()).unwrap())
            .filter(|x| x.table_id == table_id)
            .collect::<Vec<_>>();
        assert_eq!(sequences.len(), 0, "Wrong number of sequences DROP");

        let constraints = stdb
            .iter_mut(&tx, ST_CONSTRAINT_ID)?
            .map(|x| StConstraintRow::try_from(x.unwrap()).unwrap())
            .filter(|x| x.table_id == table_id)
            .collect::<Vec<_>>();
        assert_eq!(constraints.len(), 0, "Wrong number of constraints DROP");

        Ok(())
    }

    #[test]
    fn test_rename_table() -> ResultTest<()> {
        let stdb = TestDB::durable()?;

        let mut tx = begin_mut_tx(&stdb);

        let table_id = stdb.create_table(&mut tx, table_indexed(true))?;
        stdb.rename_table(&mut tx, table_id, TableName::for_test("YourTable"))?;
        let table_name = stdb.table_name_from_id_mut(&tx, table_id)?;

        assert_eq!(Some("YourTable"), table_name.as_ref().map(Cow::as_ref));
        // Also make sure we've removed the old ST_TABLES_ID row
        let mut n = 0;
        for row in stdb.iter_mut(&tx, ST_TABLE_ID)? {
            let table = StTableRow::try_from(row?)?;
            if table.table_id == table_id {
                n += 1;
            }
        }
        assert_eq!(1, n);

        Ok(())
    }

    #[test]
    fn test_multi_column_index() -> ResultTest<()> {
        let stdb = TestDB::durable()?;

        let columns = ProductType::from([
            ("a", AlgebraicType::U64),
            ("b", AlgebraicType::U64),
            ("c", AlgebraicType::U64),
        ]);

        let schema = table("t", columns, |builder| {
            builder.with_index(btree([0, 1]), "accessor_name_doesnt_matter")
        });

        let mut tx = begin_mut_tx(&stdb);
        let table_id = stdb.create_table(&mut tx, schema)?;

        insert(&stdb, &mut tx, table_id, &product![0u64, 0u64, 1u64])?;
        insert(&stdb, &mut tx, table_id, &product![0u64, 1u64, 2u64])?;
        insert(&stdb, &mut tx, table_id, &product![1u64, 2u64, 2u64])?;

        let cols = col_list![0, 1];
        let value = product![0u64, 1u64].into();

        let IterByColEqMutTx::Index(mut iter) = stdb.iter_by_col_eq_mut(&tx, table_id, cols, &value)? else {
            panic!("expected index iterator");
        };

        let Some(row) = iter.next() else {
            panic!("expected non-empty iterator");
        };

        assert_eq!(row?.to_product_value(), product![0u64, 1u64, 2u64]);

        // iter should only return a single row, so this count should now be 0.
        assert_eq!(iter.count(), 0);
        Ok(())
    }

    #[test]
    /// Test that iteration yields each row only once
    /// in the edge case where a row is committed and has been deleted and re-inserted within the iterating TX.
    fn test_insert_delete_insert_iter() {
        let stdb = TestDB::durable().expect("failed to create TestDB");

        let mut initial_tx = begin_mut_tx(&stdb);
        let schema = my_table(AlgebraicType::I32);

        let table_id = stdb.create_table(&mut initial_tx, schema).expect("create_table failed");

        stdb.commit_tx(initial_tx).expect("Commit initial_tx failed");

        // Insert a row and commit it, so the row is in the committed_state.
        let mut insert_tx = begin_mut_tx(&stdb);
        insert(&stdb, &mut insert_tx, table_id, &product!(AlgebraicValue::I32(0))).expect("Insert insert_tx failed");
        stdb.commit_tx(insert_tx).expect("Commit insert_tx failed");

        let mut delete_insert_tx = begin_mut_tx(&stdb);
        // Delete the row, so it's in the `delete_tables` of `delete_insert_tx`.
        assert_eq!(
            stdb.delete_by_rel(&mut delete_insert_tx, table_id, [product!(AlgebraicValue::I32(0))])
                .unwrap(),
            1
        );

        // Insert the row again, so that depending on the datastore internals,
        // it may now be only in the committed_state,
        // or in all three of the committed_state, delete_tables and insert_tables.
        insert(
            &stdb,
            &mut delete_insert_tx,
            table_id,
            &product!(AlgebraicValue::I32(0)),
        )
        .expect("Insert delete_insert_tx failed");

        // Iterate over the table and assert that we see the committed-deleted-inserted row only once.
        assert_eq!(
            &stdb
                .iter_mut(&delete_insert_tx, table_id)
                .expect("iter delete_insert_tx failed")
                .map(|row_ref| row_ref.unwrap().to_product_value())
                .collect::<Vec<_>>(),
            &[product!(AlgebraicValue::I32(0))],
        );

        let _ = stdb.rollback_mut_tx(delete_insert_tx);
    }

    #[test]
    fn test_tx_inputs_are_in_the_commitlog() {
        let _ = env_logger::builder()
            .filter_level(log::LevelFilter::Trace)
            .format_timestamp(None)
            .is_test(true)
            .try_init();

        let stdb = TestDB::durable().expect("failed to create TestDB");

        let timestamp = Timestamp::now();
        let workload = |name: &str| {
            Workload::Reducer(ReducerContext {
                name: ReducerName::for_test(name),
                caller_identity: Identity::__dummy(),
                caller_connection_id: ConnectionId::ZERO,
                timestamp,
                arg_bsatn: Bytes::new(),
            })
        };
        let workload1 = workload("abstract_concrete_proxy_factory_impl");

        let row_ty = ProductType::from([("le_boeuf", AlgebraicType::I32)]);
        let schema = table("test_table", row_ty.clone(), |builder| builder);

        // Create an empty transaction
        {
            let tx = stdb.begin_mut_tx(IsolationLevel::Serializable, workload1.clone());
            stdb.commit_tx(tx).expect("failed to commit empty transaction");
        }

        // Create an empty transaction pretending to be an
        // `__identity_connected__` call.
        {
            let tx = stdb.begin_mut_tx(IsolationLevel::Serializable, workload("__identity_connected__"));
            stdb.commit_tx(tx)
                .expect("failed to commit empty __identity_connected__ transaction");
        }

        // Create a non-empty transaction including reducer info
        let table_id = {
            let mut tx = stdb.begin_mut_tx(IsolationLevel::Serializable, workload1);
            let table_id = stdb.create_table(&mut tx, schema).expect("failed to create table");
            insert(&stdb, &mut tx, table_id, &product!(AlgebraicValue::I32(0))).expect("failed to insert row");
            stdb.commit_tx(tx).expect("failed to commit tx");

            table_id
        };

        // Create a non-empty transaction without reducer info, as it would be
        // created by a mutable SQL transaction
        {
            let mut tx = stdb.begin_mut_tx(IsolationLevel::Serializable, Workload::Sql);
            insert(&stdb, &mut tx, table_id, &product!(AlgebraicValue::I32(-42))).expect("failed to insert row");
            stdb.commit_tx(tx).expect("failed to commit tx");
        }

        // `txdata::Visitor` which only collects `txdata::Inputs`.
        struct Inputs {
            // The inputs collected during traversal of the log.
            inputs: Vec<txdata::Inputs>,
            // The number of transactions seen during traversal of the log.
            num_txs: usize,
            current_tx_offset: Option<u64>,
            saw_system_schema_bootstrap: bool,
            // System tables, needed to be able to consume transaction records.
            sys: IntMap<TableId, ProductType>,
            // The table created above, needed to be able to consume transaction
            // records.
            row_ty: ProductType,
        }

        impl txdata::Visitor for Inputs {
            type Row = ();
            type Error = anyhow::Error;

            fn visit_insert<'a, R: BufReader<'a>>(
                &mut self,
                table_id: TableId,
                reader: &mut R,
            ) -> Result<Self::Row, Self::Error> {
                let ty = self.sys.get(&table_id).unwrap_or(&self.row_ty);
                let row = ProductValue::decode(ty, reader)?;
                log::debug!("insert: {table_id} {row:?}");
                if self.current_tx_offset == Some(0) && table_id == ST_TABLE_ID {
                    self.saw_system_schema_bootstrap = true;
                }
                Ok(())
            }

            fn visit_delete<'a, R: BufReader<'a>>(
                &mut self,
                table_id: TableId,
                reader: &mut R,
            ) -> Result<Self::Row, Self::Error> {
                // Allow specifically deletes from `st_sequence`,
                // since the transactions in this test will allocate sequence values.
                if table_id != ST_SEQUENCE_ID {
                    bail!("unexpected delete for table: {table_id}")
                }
                let ty = self.sys.get(&table_id).unwrap();
                let row = ProductValue::decode(ty, reader)?;
                log::debug!("delete: {table_id} {row:?}");
                Ok(())
            }

            fn skip_row<'a, R: BufReader<'a>>(
                &mut self,
                table_id: TableId,
                _reader: &mut R,
            ) -> Result<(), Self::Error> {
                bail!("unexpected skip for table: {table_id}")
            }

            fn visit_inputs(&mut self, inputs: &txdata::Inputs) -> Result<(), Self::Error> {
                log::debug!("visit_inputs: {inputs:?}");
                self.inputs.push(inputs.clone());
                Ok(())
            }

            fn visit_tx_start(&mut self, offset: u64) -> Result<(), Self::Error> {
                log::debug!("tx start: {offset}");
                self.current_tx_offset = Some(offset);
                self.num_txs += 1;
                Ok(())
            }

            fn visit_tx_end(&mut self) -> Result<(), Self::Error> {
                log::debug!("tx end");
                Ok(())
            }
        }

        struct Decoder(Rc<RefCell<Inputs>>);

        impl spacetimedb_commitlog::Decoder for Decoder {
            type Record = txdata::Txdata<()>;
            type Error = txdata::DecoderError<anyhow::Error>;

            #[inline]
            fn decode_record<'a, R: BufReader<'a>>(
                &self,
                version: u8,
                tx_offset: u64,
                reader: &mut R,
            ) -> Result<Self::Record, Self::Error> {
                txdata::decode_record_fn(&mut *self.0.borrow_mut(), version, tx_offset, reader)
            }

            fn skip_record<'a, R: BufReader<'a>>(
                &self,
                version: u8,
                _tx_offset: u64,
                reader: &mut R,
            ) -> Result<(), Self::Error> {
                txdata::skip_record_fn(&mut *self.0.borrow_mut(), version, reader)
            }
        }

        let replica_dir = {
            // Ensure all resources are released and data is flushed to disk.
            let (db, _, rt, dir) = stdb.into_parts();
            let rt = rt.expect("Durable TestDB must have a runtime");
            rt.block_on(db.shutdown()).expect("should have durable offset");
            drop(db);
            dir.expect("Durable TestDB must have a database directory")
        };

        // Re-open commitlog and collect inputs.
        let inputs = Rc::new(RefCell::new(Inputs {
            inputs: Vec::new(),
            num_txs: 0,
            current_tx_offset: None,
            saw_system_schema_bootstrap: false,
            sys: system_tables()
                .into_iter()
                .map(|schema| (schema.table_id, schema.into_row_type()))
                .collect(),
            row_ty,
        }));
        {
            let clog = Commitlog::<()>::open(replica_dir.commit_log(), Default::default(), None)
                .expect("failed to open commitlog");
            let decoder = Decoder(Rc::clone(&inputs));
            clog.fold_transactions(decoder).unwrap();
        }
        // Just a safeguard so we don't drop the temp dir before this point.
        drop(replica_dir);

        let inputs = Rc::into_inner(inputs).unwrap().into_inner();
        log::debug!("collected inputs: {:?}", inputs.inputs);

        // We should've seen five transactions:
        //
        // - the synthetic tx which persists the built-in system table schemas
        // - the internal tx which initializes `st_module`
        // - three non-empty transactions here
        //
        // The empty transaction should've been ignored.
        assert_eq!(inputs.num_txs, 5);
        assert!(inputs.saw_system_schema_bootstrap);
        // Two of the transactions should yield inputs.
        assert_eq!(inputs.inputs.len(), 2);

        // Also assert that we got what we put in.
        for (i, input) in inputs.inputs.into_iter().enumerate() {
            let ReducerContext {
                name: reducer_name,
                caller_identity,
                caller_connection_id,
                timestamp: reducer_timestamp,
                arg_bsatn,
            } = ReducerContext::try_from(&input).unwrap();
            if i == 0 {
                assert_eq!(&*reducer_name, "__identity_connected__");
            } else {
                assert_eq!(&*reducer_name, "abstract_concrete_proxy_factory_impl");
            }
            assert!(
                arg_bsatn.is_empty(),
                "expected args to be exhausted because nullary args were given"
            );
            assert_eq!(caller_identity, Identity::ZERO);
            assert_eq!(caller_connection_id, ConnectionId::ZERO);
            assert_eq!(reducer_timestamp, timestamp);
        }
    }

    fn durable_commitlog_inserts_by_offset(stdb: TestDB) -> BTreeMap<u64, BTreeMap<TableId, Vec<ProductValue>>> {
        struct InsertsByOffset {
            rows: BTreeMap<u64, BTreeMap<TableId, Vec<ProductValue>>>,
            current_tx_offset: Option<u64>,
            sys: IntMap<TableId, ProductType>,
        }

        impl txdata::Visitor for InsertsByOffset {
            type Row = ProductValue;
            type Error = anyhow::Error;

            fn visit_insert<'a, R: BufReader<'a>>(
                &mut self,
                table_id: TableId,
                reader: &mut R,
            ) -> Result<Self::Row, Self::Error> {
                let ty = self
                    .sys
                    .get(&table_id)
                    .with_context(|| format!("no test decoder schema for table {table_id}"))?;
                let row = ProductValue::decode(ty, reader)?;
                let tx_offset = self.current_tx_offset.expect("visit_insert called outside a tx");
                self.rows
                    .entry(tx_offset)
                    .or_default()
                    .entry(table_id)
                    .or_default()
                    .push(row.clone());
                Ok(row)
            }

            fn visit_delete<'a, R: BufReader<'a>>(
                &mut self,
                table_id: TableId,
                reader: &mut R,
            ) -> Result<Self::Row, Self::Error> {
                let ty = self
                    .sys
                    .get(&table_id)
                    .with_context(|| format!("no test decoder schema for table {table_id}"))?;
                Ok(ProductValue::decode(ty, reader)?)
            }

            fn skip_row<'a, R: BufReader<'a>>(&mut self, table_id: TableId, reader: &mut R) -> Result<(), Self::Error> {
                let ty = self
                    .sys
                    .get(&table_id)
                    .with_context(|| format!("no test decoder schema for table {table_id}"))?;
                ProductValue::decode(ty, reader).map(drop).map_err(Into::into)
            }

            fn visit_tx_start(&mut self, offset: u64) -> Result<(), Self::Error> {
                self.current_tx_offset = Some(offset);
                Ok(())
            }
        }

        struct Decoder(Rc<RefCell<InsertsByOffset>>);

        impl spacetimedb_commitlog::Decoder for Decoder {
            type Record = txdata::Txdata<ProductValue>;
            type Error = txdata::DecoderError<anyhow::Error>;

            fn decode_record<'a, R: BufReader<'a>>(
                &self,
                version: u8,
                tx_offset: u64,
                reader: &mut R,
            ) -> Result<Self::Record, Self::Error> {
                txdata::decode_record_fn(&mut *self.0.borrow_mut(), version, tx_offset, reader)
            }

            fn skip_record<'a, R: BufReader<'a>>(
                &self,
                version: u8,
                _tx_offset: u64,
                reader: &mut R,
            ) -> Result<(), Self::Error> {
                txdata::skip_record_fn(&mut *self.0.borrow_mut(), version, reader)
            }
        }

        let replica_dir = {
            let (db, _, rt, dir) = stdb.into_parts();
            let rt = rt.expect("Durable TestDB must have a runtime");
            rt.block_on(db.shutdown()).expect("should have durable offset");
            drop(db);
            dir.expect("Durable TestDB must have a database directory")
        };

        let rows = Rc::new(RefCell::new(InsertsByOffset {
            rows: BTreeMap::new(),
            current_tx_offset: None,
            sys: system_tables()
                .into_iter()
                .map(|schema| (schema.table_id, schema.into_row_type()))
                .collect(),
        }));
        {
            let clog = Commitlog::<()>::open(replica_dir.commit_log(), Default::default(), None)
                .expect("failed to open commitlog");
            clog.fold_transactions(Decoder(Rc::clone(&rows))).unwrap();
        }
        drop(replica_dir);

        Rc::into_inner(rows).unwrap().into_inner().rows
    }

    #[test]
    fn new_database_commitlog_starts_with_system_schema_bootstrap() -> ResultTest<()> {
        let stdb = TestDB::durable_without_snapshot_repo()?;
        let rows_by_offset = durable_commitlog_inserts_by_offset(stdb);

        let bootstrap_rows = rows_by_offset
            .get(&0)
            .expect("offset 0 should contain the bootstrap tx");
        let expected = system_table_schema_rows().into_iter().fold(
            BTreeMap::<TableId, Vec<ProductValue>>::new(),
            |mut rows, (table_id, row)| {
                rows.entry(table_id).or_default().push(row);
                rows
            },
        );

        assert_eq!(bootstrap_rows, &expected);
        let mut expected_table_ids = vec![ST_TABLE_ID, ST_COLUMN_ID, ST_CONSTRAINT_ID, ST_INDEX_ID, ST_SEQUENCE_ID];
        expected_table_ids.sort();
        assert_eq!(bootstrap_rows.keys().copied().collect::<Vec<_>>(), expected_table_ids);
        Ok(())
    }

    #[test]
    fn committed_system_table_schema_rows_match_schema_helper() -> ResultTest<()> {
        let stdb = TestDB::in_memory()?;

        assert_eq!(
            stdb.inner.committed_system_table_schema_rows()?,
            system_table_schema_rows(),
        );
        Ok(())
    }

    #[test]
    fn reopening_new_database_does_not_append_system_schema_bootstrap_again() -> ResultTest<()> {
        let stdb = TestDB::durable_without_snapshot_repo()?.reopen()?.reopen()?;
        let rows_by_offset = durable_commitlog_inserts_by_offset(stdb);

        let bootstrap_offsets = rows_by_offset
            .iter()
            .filter(|(_, rows)| rows.contains_key(&ST_TABLE_ID))
            .map(|(offset, _)| *offset)
            .collect::<Vec<_>>();
        assert_eq!(bootstrap_offsets, vec![0]);
        Ok(())
    }

    #[test]
    fn replay_from_commitlog_preserves_unknown_future_system_table() -> ResultTest<()> {
        let highest_id = system_tables().iter().map(|schema| schema.table_id).max().unwrap();
        let future_table_id = TableId(highest_id.0 + 1);
        assert!(system_tables().iter().all(|schema| schema.table_id != future_table_id));

        let future_table_row = StTableRow {
            table_id: future_table_id,
            table_name: TableName::for_test("st_future"),
            table_type: StTableType::System,
            table_access: StAccess::Private,
            table_primary_key: None,
        };
        let future_column_row = StColumnRow {
            table_id: future_table_id,
            col_pos: ColId(0),
            col_name: Identifier::for_test("value"),
            col_type: AlgebraicTypeViaBytes(AlgebraicType::U32),
        };
        let future_row = product![42u32];

        // Add the new table in the first commit, then add a row to it in the second commit.
        let history = TestHistory::from_txes([
            Txdata {
                inputs: None,
                outputs: None,
                mutations: Some(txdata::Mutations {
                    inserts: Box::new([
                        txdata::Ops {
                            table_id: ST_TABLE_ID,
                            rowdata: Arc::new([future_table_row.into()]),
                        },
                        txdata::Ops {
                            table_id: ST_COLUMN_ID,
                            rowdata: Arc::new([future_column_row.into()]),
                        },
                    ]),
                    deletes: Box::new([]),
                    truncates: Box::new([]),
                }),
            },
            Txdata {
                inputs: None,
                outputs: None,
                mutations: Some(txdata::Mutations {
                    inserts: Box::new([txdata::Ops {
                        table_id: future_table_id,
                        rowdata: Arc::new([future_row.clone()]),
                    }]),
                    deletes: Box::new([]),
                    truncates: Box::new([]),
                }),
            },
        ]);

        let stdb = TestDB::in_memory_with_history(history, 0)?;
        let tx = begin_tx(&stdb);
        let rows = stdb
            .iter(&tx, future_table_id)?
            .map(|row| row.map(|row_ref| row_ref.to_product_value()))
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(rows, vec![future_row]);
        let _ = stdb.release_tx(tx);
        Ok(())
    }

    /// This tests that we are able to correctly replay mutations to system tables,
    /// in this case specifically `st_client`.
    ///
    /// [SpacetimeDB PR #2161](https://github.com/clockworklabs/SpacetimeDB/pull/2161)
    /// fixed a bug where replaying deletes to `st_client` would fail due to an unpopulated index.
    #[test]
    fn replay_delete_from_st_client() {
        use spacetimedb_datastore::system_tables::{StClientRow, ST_CLIENT_ID};

        let row_0 = StClientRow {
            identity: Identity::ZERO.into(),
            connection_id: ConnectionId::ZERO.into(),
        };
        let row_1 = StClientRow {
            identity: Identity::ZERO.into(),
            connection_id: ConnectionId::from_u128(1).into(),
        };

        let history = TestHistory::from_txes([
            // TX 0: insert row 0
            Txdata {
                inputs: None,
                outputs: None,
                mutations: Some(txdata::Mutations {
                    inserts: Box::new([txdata::Ops {
                        table_id: ST_CLIENT_ID,
                        rowdata: Arc::new([row_0.into()]),
                    }]),
                    deletes: Box::new([]),
                    truncates: Box::new([]),
                }),
            },
            // TX 1: delete row 0
            Txdata {
                inputs: None,
                outputs: None,
                mutations: Some(txdata::Mutations {
                    inserts: Box::new([]),
                    deletes: Box::new([txdata::Ops {
                        table_id: ST_CLIENT_ID,
                        rowdata: Arc::new([row_0.into()]),
                    }]),
                    truncates: Box::new([]),
                }),
            },
            // TX 2: insert row 1
            Txdata {
                inputs: None,
                outputs: None,
                mutations: Some(txdata::Mutations {
                    inserts: Box::new([txdata::Ops {
                        table_id: ST_CLIENT_ID,
                        rowdata: Arc::new([row_1.into()]),
                    }]),
                    deletes: Box::new([]),
                    truncates: Box::new([]),
                }),
            },
        ]);

        // We expect 1 client, since we left `row_1` in there.
        let stdb = TestDB::in_memory_with_history(history, /* expected_num_clients: */ 1).unwrap();

        let read_tx = begin_tx(&stdb);

        // Read all of st_client, assert that there's only one row, and that said row is `row_1`.
        let present_rows: Vec<StClientRow> = stdb
            .iter(&read_tx, ST_CLIENT_ID)
            .unwrap()
            .map(|row_ref| row_ref.unwrap().try_into().unwrap())
            .collect();
        assert_eq!(present_rows.len(), 1);
        assert_eq!(present_rows[0], row_1);

        let _ = stdb.release_tx(read_tx);
    }

    // Verify that we can compress snapshots and hardlink them,
    // except for the last one, which should be uncompressed.
    // Then, verify that we can read the compressed snapshot.
    //
    // NOTE: `snapshot_watching_compressor` is what filter out the last snapshot
    #[test]
    fn compress_snapshot_test() -> ResultTest<()> {
        let stdb = TestDB::durable()?;

        let mut tx = begin_mut_tx(&stdb);
        let schema = my_table(AlgebraicType::I32);
        let table_id = stdb.create_table(&mut tx, schema)?;
        for v in 0..3 {
            insert(&stdb, &mut tx, table_id, &product![v])?;
        }
        stdb.commit_tx(tx)?;

        let root = stdb.path().unwrap().snapshots();
        let (dir, repo) = make_snapshot(root.clone(), Identity::ZERO, 0, CompressType::None, true);
        stdb.take_snapshot(&repo)?;

        #[cfg(unix)]
        let total_objects = repo.size_on_disk()?.object_count;
        // Another snapshots that will hardlink part of the first one
        for i in 0..2 {
            let mut tx = begin_mut_tx(&stdb);
            for v in 0..(10 + i) {
                insert(&stdb, &mut tx, table_id, &product![v])?;
            }
            stdb.commit_tx(tx)?;
            stdb.take_snapshot(&repo)?;
        }

        let size_compress_off = repo.size_on_disk()?;
        assert!(
            size_compress_off.total_size > 0,
            "Snapshot size should be greater than 0"
        );
        let mut offsets = repo.all_snapshots()?.collect::<Vec<_>>();
        offsets.sort();
        assert_eq!(&offsets, &[2, 3, 4]);
        // Simulate we take except the last snapshot
        let last_compress = 3;
        let mut stats = CompressionStats::default();
        repo.compress_snapshots(&mut stats, ..4)?;
        assert_eq!(stats.compressed(), 2);
        let size_compress_on = repo.size_on_disk()?;
        assert!(size_compress_on.total_size < size_compress_off.total_size);
        // Verify we hard-linked the second snapshot
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let snapshot_dir = dir.snapshot_dir(last_compress);
            let mut hard_linked_on = 0;
            let mut hard_linked_off = 0;

            let (manifest, compress) = Snapshot::read_from_file(&snapshot_dir.snapshot_file(last_compress))?;
            assert!(compress.is_compressed());
            let snapshot = manifest.into_writable(&snapshot_dir)?;
            for path in snapshot.file_paths() {
                match path.metadata()?.nlink() {
                    0 => hard_linked_off += 1,
                    _ => hard_linked_on += 1,
                }
            }
            assert_eq!(hard_linked_on, total_objects);
            assert_eq!(hard_linked_off, 0);
        }

        // Sanity check that we can read the snapshot after compression
        let repo = open_snapshot_repo(dir, Identity::ZERO, 0)?;
        RelationalDB::restore_from_snapshot_or_bootstrap(
            Identity::ZERO,
            Some(repo.as_ref()),
            Some(last_compress),
            0,
            TieredStorageConfig::new_for_test(),
        )?;

        Ok(())
    }

    // For test compression into an existing database.
    // Must supply the path to the database and the identity of the replica using the `ENV`:
    // - `SNAPSHOT` the path to the database, like `/tmp/db/replicas/.../8/database`
    // - `IDENTITY` the identity in hex format
    #[tokio::test]
    #[ignore]
    async fn read_existing() -> ResultTest<()> {
        let path_db = PathBuf::from(std::env::var("SNAPSHOT").expect("SNAPSHOT must be set to a valid path"));
        let identity =
            Identity::from_hex(std::env::var("IDENTITY").expect("IDENTITY must be set to a valid hex identity"))?;
        let path = ReplicaDir::from_path_unchecked(path_db);

        let repo = open_snapshot_repo(path.snapshots(), Identity::ZERO, 0)?;
        assert!(
            repo.size_on_disk()?.total_size > 0,
            "Snapshot size should be greater than 0"
        );

        let last = repo.latest_snapshot()?;
        let stdb = RelationalDB::restore_from_snapshot_or_bootstrap(
            identity,
            Some(repo.as_ref()),
            last,
            0,
            TieredStorageConfig::new_for_test(),
        )?;

        let out = TempDir::with_prefix("snapshot_test")?;
        let dir = SnapshotsPath::from_path_unchecked(out.path());

        let (_, repo) = make_snapshot(dir.clone(), Identity::ZERO, 0, CompressType::zstd(), false);

        stdb.take_snapshot(&repo)?;
        let size = repo.size_on_disk()?;
        assert!(size.total_size > 0, "Snapshot size should be greater than 0");

        Ok(())
    }

    #[test]
    fn tries_older_snapshots() -> ResultTest<()> {
        let stdb = TestDB::durable()?;
        let snapshots_path = stdb.path().unwrap().snapshots();
        snapshots_path.create()?;
        let repo = SnapshotRepository::open(snapshots_path, stdb.database_identity(), 85)?;

        // Ensure that an initial snapshot exists,
        // but ignore if the snapshot worker won the race.
        match stdb.take_snapshot(&repo) {
            Err(e) => {
                if !matches!(&e, DBError::Datastore(DatastoreError::Snapshot(e)) if e.is_already_exists()) {
                    panic!("failed to create snapshot: {e:#}");
                }
            }
            Ok(out) => out.map(drop).expect("snapshot not created: empty committed state"),
        };
        // Insert some data and take another snapshot.
        {
            let mut tx = stdb.begin_mut_tx(IsolationLevel::Serializable, Workload::ForTests);
            let schema = my_table(AlgebraicType::I32);
            let table_id = stdb.create_table(&mut tx, schema)?;
            for v in 0..3 {
                insert(&stdb, &mut tx, table_id, &product![v])?;
            }
            stdb.commit_tx(tx)?;
        }
        stdb.take_snapshot(&repo)?.expect("failed to take snapshot");

        let try_restore = |durable_tx_offset, min_commitlog_offset| {
            RelationalDB::restore_from_snapshot_or_bootstrap(
                stdb.database_identity(),
                Some(&repo),
                Some(durable_tx_offset),
                min_commitlog_offset,
                TieredStorageConfig::new_for_test(),
            )
        };

        try_restore(1, 0)?;
        // We can restore from the previous snapshot
        // if the snapshot file is corrupted
        repo.snapshot_dir_path(1)
            .snapshot_file(1)
            .open_file(OpenOptions::new().write(true))?
            .set_len(1)?;
        try_restore(1, 0)?;
        // Also if it's gone
        std::fs::remove_file(repo.snapshot_dir_path(1).snapshot_file(1))?;
        try_restore(1, 0)?;
        // But not if the commitlog starts after the previous snapshot
        assert_matches!(
            try_restore(1, 2).map(drop),
            Err(RestoreSnapshotError::NoConnectedSnapshot { .. })
        );

        Ok(())
    }

    #[test]
    /// Test that we can create a table after replaying a durable database
    /// without a snapshot.
    ///
    /// Regression test for
    /// [SpacetimeDB issue #2758](https://github.com/clockworklabs/SpacetimeDB/issues/2758).
    /// Before [the fix](https://github.com/clockworklabs/SpacetimeDB/pull/2760),
    /// this would fail because the sequence allocations for system table sequences,
    /// including the one on `st_table.table_id`,
    /// were not correctly reinitialized in memory after replaying a commitlog
    /// into a database that had been [`Locking::bootstrap`]ped,
    /// as opposed to restored from a snapshot.
    fn repro_2758_create_table_after_replay_without_snapshot() {
        // Create a new database which has an on-disk commitlog but no snapshots.
        let stdb = TestDB::durable_without_snapshot_repo().expect("failed to create TestDB");

        // Begin a transaction, create a table, then commit.
        let mut tx = begin_mut_tx(&stdb);
        let product_type = ProductType::from([("col_0", AlgebraicType::I32)]);
        let schema = table("table_0", product_type.clone(), |builder| builder);
        let table_0_id = stdb.create_table(&mut tx, schema).unwrap();
        stdb.commit_tx(tx).unwrap();

        // At this point, the sequence on `st_table.table_id` will have allocated once and advanced once,
        // i.e. have `allocated = 8193`, `value = 4198`.

        // Reopen the database. This will replay all the way from the commitlog,
        // since we have no snapshot repository.
        let stdb = stdb.reopen().unwrap();

        // Begin a transaction, create another table, then commit.
        let mut tx = begin_mut_tx(&stdb);
        let other_schema = table("table_1", product_type.clone(), |builder| builder);
        // Before the fix to issue #2758,
        // this next call to `create_table` would fail with:
        // ```
        // called `Result::unwrap()` on an `Err` value: Index(UniqueConstraintViolation(UniqueConstraintViolation { constraint_name: "st_table_table_id_idx_btree", table_name: "st_table", cols: ["table_id"], value: U32(4097) }))
        // ```
        let table_1_id = stdb.create_table(&mut tx, other_schema).unwrap();
        stdb.commit_tx(tx).unwrap();

        // Quick sanity check: we actually got different table IDs,
        // we didn't just fail to detect a unique constraint violation.
        assert!(table_1_id > table_0_id);
    }

    use crate::error::{DBError, DatabaseError};
    use fs_extra::dir::{copy, CopyOptions};
    use itertools::Itertools;

    /// Make a temp dir with the contents of the given directory.
    fn copy_fixture_dir(src: &PathBuf) -> TempDir {
        // Create a temporary directory
        let tempdir = TempDir::new().expect("create temp dir");

        // Copy everything from src into tempdir
        let options = CopyOptions {
            overwrite: true,
            copy_inside: true, // copy the contents, not the directory itself
            ..Default::default()
        };
        copy(src, tempdir.path(), &options).expect("copy fixtures");

        tempdir
    }

    /// Load a v1.2 database, verify that the expected tables are present, and we can add a table.
    fn load_1_2_data(use_snapshot: bool) -> ResultTest<()> {
        let data_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/v1.2/replicas");
        let tempdir = copy_fixture_dir(&data_dir);

        let dir = ReplicaDir::from_path_unchecked(tempdir.path().join("replicas/22000001"));

        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
        // Enter the runtime so that `Self::durable_internal` can spawn a `SnapshotWorker`.
        let _rt = rt.enter();

        let db_identity = Identity::from_hex("c2006c1c2ede44b44e9835dfe00e3e1edc3bc67024b504cb6a3b8491db5d98a3")?;
        let owner_identity = Identity::from_hex("c2001c551217385bdeba5f1e1b5b19a28910852a94ce43428508e7a098760cea")?;
        let (db, _durability_handle) = TestDB::open_existing_durable(
            &dir,
            rt.handle().clone(),
            22000001,
            db_identity,
            owner_identity.into(),
            use_snapshot,
        )?;
        let mut tx = db.begin_mut_tx(IsolationLevel::Serializable, Workload::ForTests);
        let schemas = db.get_all_tables_mut(&tx)?;
        let user_table_names: Vec<String> = schemas
            .iter()
            .filter(|s| s.table_id.0 > 4000)
            .sorted_by_key(|s| s.table_id.0)
            .map(|s| s.table_name.clone().to_string())
            .collect();
        let expected_table_names = vec!["message", "user"];
        assert_eq!(user_table_names, expected_table_names);

        let table_id = db.create_table(&mut tx, my_table(AlgebraicType::I32))?;
        db.commit_tx(tx)?;

        let tx = db.begin_mut_tx(IsolationLevel::Serializable, Workload::ForTests);
        let t_id = db.table_id_from_name_mut(&tx, "MyTable")?.unwrap();
        assert_eq!(table_id, t_id);
        assert_eq!("MyTable", db.table_name_from_id_mut(&tx, t_id)?.unwrap());
        db.commit_tx(tx)?;
        let tx = db.begin_tx(Workload::ForTests);
        let user_table_names: Vec<String> = db
            .get_all_tables(&tx)?
            .iter()
            .filter(|s| s.table_id.0 > 4000)
            .sorted_by_key(|s| s.table_id.0)
            .map(|s| s.table_name.clone().to_string())
            .collect();
        let expected_table_names = vec!["message", "user", "MyTable"];
        assert_eq!(user_table_names, expected_table_names);

        Ok(())
    }

    #[test]
    fn load_1_2_quickstart_from_snapshot_test() -> ResultTest<()> {
        load_1_2_data(true)
    }

    #[test]
    fn load_1_2_quickstart_without_snapshot_test() -> ResultTest<()> {
        load_1_2_data(false)
    }

    /// This tests adding a new system table st_connection_credentials, which was not in 1.2.
    /// We ensure that we can open data from a version without it, write to the table,
    /// and then reopen the database and read from the table.
    fn load_1_2_data_and_migrate(use_snapshot: bool) -> ResultTest<()> {
        let data_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/v1.2/replicas");
        let tempdir = copy_fixture_dir(&data_dir);

        let dir = ReplicaDir::from_path_unchecked(tempdir.path().join("replicas/22000001"));

        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
        // Enter the runtime so that `Self::durable_internal` can spawn a `SnapshotWorker`.
        let _rt = rt.enter();

        let db_identity = Identity::from_hex("c2006c1c2ede44b44e9835dfe00e3e1edc3bc67024b504cb6a3b8491db5d98a3")?;
        let owner_identity = Identity::from_hex("c2001c551217385bdeba5f1e1b5b19a28910852a94ce43428508e7a098760cea")?;
        let (db, _) = TestDB::open_existing_durable(
            &dir,
            rt.handle().clone(),
            22000001,
            db_identity,
            owner_identity.into(),
            use_snapshot,
        )?;
        let schemas = db.with_read_only(Workload::ForTests, |tx| db.get_all_tables(tx))?;
        let user_table_names: Vec<String> = schemas
            .iter()
            .filter(|s| s.table_id.0 > 4000)
            .sorted_by_key(|s| s.table_id.0)
            .map(|s| s.table_name.clone().to_string())
            .collect();
        let expected_table_names = vec!["message", "user"];
        // We have this assertion just to double check that we aren't accidentally opening an empty
        // directory.
        assert_eq!(user_table_names, expected_table_names);

        db.with_auto_commit(Workload::ForTests, |tx| {
            tx.insert_st_client(Identity::ZERO, ConnectionId::ZERO, Some("invalid_jwt"))
                .unwrap();
            Ok::<(), DBError>(())
        })?;
        // Now we are going to shut it down and reopen it, to ensure that the new table can be
        // read from disk.
        rt.block_on(db.shutdown());
        drop(db);

        let (db, _) = TestDB::open_existing_durable(
            &dir,
            rt.handle().clone(),
            22000001,
            db_identity,
            owner_identity.into(),
            use_snapshot,
        )?;

        db.with_read_only(Workload::ForTests, |tx| {
            let jwt = tx.get_jwt_payload(ConnectionId::ZERO).unwrap().unwrap();
            assert_eq!(jwt, "invalid_jwt");
            Ok::<(), DBError>(())
        })?;

        Ok(())
    }

    #[test]
    fn load_1_2_data_and_migrate_with_snapshot() -> ResultTest<()> {
        load_1_2_data_and_migrate(true)
    }

    #[test]
    fn load_1_2_data_and_migrate_without_snapshot() -> ResultTest<()> {
        load_1_2_data_and_migrate(false)
    }
}
