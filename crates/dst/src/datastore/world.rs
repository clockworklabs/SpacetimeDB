use std::collections::BTreeMap;
use std::{io, sync::Arc};

use anyhow::Context as _;

use spacetimedb_commitlog::SizeOnDisk;
use spacetimedb_datastore::execution_context::Workload;
use spacetimedb_datastore::traits::{IsolationLevel, TxData};
use spacetimedb_engine::error::DBError;
use spacetimedb_engine::persistence::{DiskSizeFn, Durability as EngineDurability, Persistence};
use spacetimedb_engine::relational_db::{MutTx, OwnerIdentity, RelationalDB};
use spacetimedb_engine::update::{update_database, UpdateLogger, UpdateStep};
use spacetimedb_lib::identity::AuthCtx;
use spacetimedb_lib::{Identity, RawModuleDef};
use spacetimedb_primitives::TableId;
use spacetimedb_runtime::Handle;
use spacetimedb_schema::auto_migrate::ponder_auto_migrate;
use spacetimedb_schema::def::ModuleDef;
use spacetimedb_schema::schema::{Schema, TableSchema};
use spacetimedb_table::tiered::TieredStorageConfig;

use super::model::{Model, TxOverlay};
use super::storage::{Storage, StoreCounts};
use super::{
    is_storage_limit, normalize_rows, rules, CommitDelta, CountState, DatastoreProfile, Row, TableDelta, TableRowCount,
};
use crate::harness::{assert_always, assert_sometimes, Choices, Rule, RunContext, World};
use crate::schema::{generate_schema, to_raw_def, SchemaPlan, TableName};
use crate::sim::commitlog::{InMemoryCommitlog, InMemoryCommitlogHandle};

/// A `RelationalDB` over an in-memory commitlog, plus the model it is checked against.
pub struct Datastore {
    // Declared first so it drops, and releases the datastore lock, before `db`.
    pub(super) tx: Option<OpenTx>,
    /// `None` only inside [`Datastore::reopen_and_check`].
    db: Option<RelationalDB>,
    commitlog: InMemoryCommitlog,
    runtime: Handle,
    pub(super) schema: SchemaPlan,
    pub(super) table_ids: BTreeMap<TableName, TableId>,
    /// `(weight, table index)` for picking the table an insert goes to.
    /// Drawn per run, so some runs concentrate inserts on a few tables.
    pub(super) insert_weights: Vec<(u32, usize)>,
    pub(super) model: Model,
    pub(super) storage: Storage,
    pub(super) profile: DatastoreProfile,
}

/// Every table's rows, in table name order.
type TableRows = Vec<(TableName, Vec<Row>)>;

/// The open mutable transaction and the model's view of it.
pub(super) struct OpenTx {
    pub(super) tx: MutTx,
    pub(super) overlay: TxOverlay,
}

impl World for Datastore {
    const NAME: &'static str = "datastore";
    const RULES: &'static [Rule<Self>] = rules::RULES;

    async fn open(context: &RunContext, choices: &mut Choices) -> anyhow::Result<Self> {
        let profile = DatastoreProfile::default();
        let schema = generate_schema(choices, &profile.schema);
        let insert_weights = draw_insert_weights(&schema, profile.table_weight_max, choices);
        let mut storage = Storage::draw(&schema, &profile.storage, choices);
        let commitlog = InMemoryCommitlog::new();
        let db = open_db(&commitlog, context.handle.clone(), storage.open_config())?;
        install_schema(&db, &schema)?;
        let table_ids = load_table_ids(&db, &schema)?;
        let model = Model::new(schema.clone());

        Ok(Self {
            tx: None,
            db: Some(db),
            commitlog,
            runtime: context.handle.clone(),
            schema,
            table_ids,
            insert_weights,
            model,
            storage,
            profile,
        })
    }

    fn check(&mut self, _context: &RunContext) -> anyhow::Result<()> {
        if let Storage::Tiered(setup) = &self.storage {
            let local = setup.local.counts();
            let remote = setup.remote.counts();
            assert_sometimes(StoreCounts::get(&local.writes) > 0, "tiered: written to the local tier");
            assert_sometimes(
                StoreCounts::get(&local.reads_found) > 0,
                "tiered: read back from the local tier",
            );
            assert_sometimes(
                StoreCounts::get(&remote.writes) > 0,
                "tiered: written to the remote tier",
            );
            assert_sometimes(
                StoreCounts::get(&remote.reads_found) > 0,
                "tiered: read back from the remote tier",
            );
        }
        Ok(())
    }

    /// Production never holds the mutable transaction across an await.
    fn can_yield(&self) -> bool {
        self.tx.is_none()
    }
}

impl Datastore {
    pub(super) fn db(&self) -> &RelationalDB {
        self.db
            .as_ref()
            .expect("`db` is only `None` inside `reopen_and_check`, which restores it or fails the run")
    }

    /// Generated `Bytes` values are shorter than this.
    pub(super) fn bytes_len_limit(&self) -> u64 {
        match self.storage {
            Storage::Memory => self.profile.bytes_len_limit,
            Storage::Tiered(_) => self.profile.storage.bytes_len_limit,
        }
    }

    /// Borrow the datastore, the open transaction and the model at once.
    pub(super) fn tx_parts(&mut self) -> (&RelationalDB, &mut OpenTx, &Model) {
        let open = self
            .tx
            .as_mut()
            .expect("rules that use the open transaction are guarded by `in_tx`");
        let db = self.db.as_ref().expect("`db` is open between steps");
        (db, open, &self.model)
    }

    /// Roll back any open transaction, reopen from the commitlog, and check
    /// that replay restored exactly the committed rows.
    pub(super) fn reopen_and_check(&mut self) -> anyhow::Result<()> {
        self.tx = None;
        let db = self.db.take().expect("`db` is open between steps");
        drop(db);
        let config = self.storage.open_config();
        self.db = Some(open_db(&self.commitlog, self.runtime.clone(), config).context("reopen from commitlog")?);

        // Recovery keeps everything in memory regardless of the budget; reading
        // it back faults pages in, which pinned data can deny.
        let read = self.read_back();
        let hit_limit = matches!(&read, Err(err) if is_storage_limit(err.as_ref()));
        assert_sometimes(hit_limit, "replay read-back hits a storage limit");
        if hit_limit {
            return Ok(());
        }
        let (replayed, tables) = read?;

        let expected = self.model.committed_counts();
        assert_always(replayed == expected, "replay restores committed row counts", || {
            format!("replayed {replayed:?}, model {expected:?}")
        })?;
        for (table, actual) in tables {
            let expected = normalize_rows(self.model.committed_rows(&table));
            assert_always(actual == expected, "replay restores committed rows", || {
                format!("table {table}: {}", row_difference(&actual, &expected))
            })?;
        }
        self.check_cache_policies("replay restores cache policies")
    }

    /// Move to `new`, which differs from the current plan only in cache
    /// policies, the way a module update does: `update_database` in a
    /// transaction of its own, rolled back if it fails, then committed.
    ///
    /// Returns the commit's data; the caller adopts `new` only on success.
    pub(super) fn migrate(&self, new: &SchemaPlan) -> anyhow::Result<Arc<TxData>> {
        assert!(self.tx.is_none(), "a migration runs in a transaction of its own");
        let old_def = module_def(&self.schema)?;
        let new_def = module_def(new)?;
        let plan = ponder_auto_migrate(&old_def, &new_def).context("plan cache policy migration")?;
        let db = self.db();
        let mut tx = db.begin_mut_tx(IsolationLevel::Serializable, Workload::Internal);
        let auth = AuthCtx::for_current(Identity::ZERO);
        match update_database(db, &mut tx, auth, plan, &NoUpdateLog) {
            Ok(UpdateStep::Done(_)) => {}
            Ok(UpdateStep::RunManual(_)) => {
                let _ = db.rollback_mut_tx(tx);
                anyhow::bail!("a cache policy change planned a manual migration");
            }
            Err(err) => {
                let _ = db.rollback_mut_tx(tx);
                return Err(err);
            }
        }
        let Some((_tx_offset, tx_data, _tx_metrics, _reducer)) = db.commit_tx(tx)? else {
            anyhow::bail!("migration commit produced no transaction data");
        };
        Ok(tx_data)
    }

    /// The datastore's cache policy for every table matches the plan.
    pub(super) fn check_cache_policies(&self, name: &'static str) -> anyhow::Result<()> {
        let db = self.db();
        let tx = db.begin_tx(Workload::Internal);
        let actual: anyhow::Result<Vec<_>> = self
            .table_ids
            .values()
            .map(|table_id| Ok(db.schema_for_table(&tx, *table_id)?.cache_policy))
            .collect();
        let _ = db.release_tx(tx);
        let actual = actual?;
        let expected: Vec<_> = self.schema.tables().map(|(_, table)| table.cache_policy).collect();
        assert_always(actual == expected, name, || {
            format!("datastore {actual:?}, plan {expected:?}")
        })
    }

    /// Committed row counts, then every table's committed rows.
    fn read_back(&self) -> anyhow::Result<(CountState, TableRows)> {
        let counts = self.count_state().context("count rows after reopen")?;
        let tables = self
            .table_ids
            .keys()
            .map(|table| {
                let rows = self
                    .committed_rows(table)
                    .with_context(|| format!("read table {table} after reopen"))?;
                Ok((table.clone(), rows))
            })
            .collect::<anyhow::Result<_>>()?;
        Ok((counts, tables))
    }

    /// Every row of `table` the open transaction sees.
    pub(super) fn tx_rows(&self, table: &TableName) -> anyhow::Result<Vec<Row>> {
        let open = self.tx.as_ref().expect("callers hold an open transaction");
        let rows = self
            .db()
            .iter_mut(&open.tx, self.table_ids[table])?
            .map(|row| row.map(|row| row.to_product_value()))
            .collect::<Result<Vec<Row>, _>>()?;
        Ok(normalize_rows(rows))
    }

    /// Every committed row of `table`, read through a read transaction.
    pub(super) fn committed_rows(&self, table: &TableName) -> anyhow::Result<Vec<Row>> {
        let db = self.db();
        let tx = db.begin_tx(Workload::Internal);
        let rows = db
            .iter(&tx, self.table_ids[table])
            .map_err(anyhow::Error::from)
            .and_then(|rows| {
                rows.map(|row| row.map(|row| row.to_product_value()))
                    .collect::<Result<Vec<Row>, _>>()
                    .map_err(anyhow::Error::from)
            });
        let _ = db.release_tx(tx);
        Ok(normalize_rows(rows?))
    }

    fn count_state(&self) -> anyhow::Result<CountState> {
        let db = self.db();
        let tx = db.begin_tx(Workload::Internal);
        let mut row_counts = Vec::with_capacity(self.table_ids.len());
        for (table, table_id) in &self.table_ids {
            let count = match db.iter(&tx, *table_id) {
                // Stop at the first error: scan iterators retry the failed page forever.
                Ok(mut rows) => match rows.try_fold(0u64, |count, row| row.map(|_| count + 1)) {
                    Ok(count) => count,
                    Err(err) => {
                        let _ = db.release_tx(tx);
                        return Err(err.into());
                    }
                },
                Err(err) => {
                    let _ = db.release_tx(tx);
                    return Err(err.into());
                }
            };
            row_counts.push(TableRowCount {
                table: table.clone(),
                count,
            });
        }
        let _ = db.release_tx(tx);
        Ok(CountState { row_counts })
    }

    /// The datastore's committed delta for the plan's tables, in table name order.
    pub(super) fn commit_delta(&self, tx_data: &TxData) -> CommitDelta {
        let mut tables = Vec::new();
        for (table_id, entry) in tx_data.iter_table_entries() {
            // System tables are not in the plan.
            let Some((table, _)) = self.table_ids.iter().find(|(_, id)| **id == table_id) else {
                continue;
            };
            let inserts = normalize_rows(entry.inserts.iter().cloned().collect());
            let deletes = normalize_rows(entry.deletes.iter().cloned().collect());
            if inserts.is_empty() && deletes.is_empty() && !entry.truncated {
                continue;
            }
            tables.push(TableDelta {
                table: table.clone(),
                inserts,
                deletes,
                truncated: entry.truncated,
            });
        }
        tables.sort_by(|left, right| left.table.cmp(&right.table));
        CommitDelta { tables }
    }
}

/// Draw a weight in `0..=max` for every table. A zero means the run never
/// inserts into that table; if every weight is zero, all tables get one.
fn draw_insert_weights(schema: &SchemaPlan, max: u64, choices: &mut Choices) -> Vec<(u32, usize)> {
    let mut weights: Vec<(u32, usize)> = (0..schema.table_count())
        .map(|index| (choices.range("swarm.table_weight", 0..=max) as u32, index))
        .collect();
    if weights.iter().all(|(weight, _)| *weight == 0) {
        weights.iter_mut().for_each(|(weight, _)| *weight = 1);
    }
    weights
}

/// A short description of how two sorted row lists differ.
pub(super) fn row_difference(actual: &[Row], expected: &[Row]) -> String {
    let missing: Vec<&Row> = expected.iter().filter(|row| !actual.contains(row)).take(3).collect();
    let unexpected: Vec<&Row> = actual.iter().filter(|row| !expected.contains(row)).take(3).collect();
    format!(
        "datastore {} rows, model {} rows; missing (first 3) {missing:?}; unexpected (first 3) {unexpected:?}",
        actual.len(),
        expected.len()
    )
}

fn open_db(
    commitlog: &InMemoryCommitlog,
    runtime: Handle,
    table_storage: TieredStorageConfig,
) -> anyhow::Result<RelationalDB> {
    let history = commitlog.open_handle()?;
    let persistence = persistence(history.clone(), runtime, table_storage);
    let (db, connected_clients) = RelationalDB::open(
        Identity::ZERO,
        // DST never transfers ownership, so owner and publisher are both `ZERO`.
        OwnerIdentity::new(Identity::ZERO),
        history,
        persistence,
        None,
    )?;
    anyhow::ensure!(connected_clients.is_empty(), "replay produced connected clients");
    Ok(db)
}

fn persistence(handle: InMemoryCommitlogHandle, runtime: Handle, table_storage: TieredStorageConfig) -> Persistence {
    let durability: Arc<EngineDurability> = Arc::new(handle);
    let disk_size: DiskSizeFn = Arc::new(|| {
        io::Result::Ok(SizeOnDisk {
            total_bytes: 0,
            total_blocks: 0,
        })
    });
    Persistence::persistent(durability, disk_size, None, table_storage, runtime)
}

/// Module updates log progress for the database owner; DST has no one to tell.
struct NoUpdateLog;

impl UpdateLogger for NoUpdateLog {
    fn info(&self, _: &str) {}
}

fn module_def(schema: &SchemaPlan) -> anyhow::Result<ModuleDef> {
    let raw_module_def = RawModuleDef::V10(to_raw_def(schema));
    ModuleDef::try_from(raw_module_def).map_err(|e| anyhow::anyhow!("schema validation failed: {e}"))
}

fn install_schema(db: &RelationalDB, schema: &SchemaPlan) -> anyhow::Result<()> {
    let module_def = module_def(schema)?;

    db.with_auto_commit(Workload::Internal, |tx| -> Result<(), DBError> {
        for table_def in module_def.tables() {
            let table_schema = TableSchema::from_module_def(&module_def, table_def, (), TableId::SENTINEL);
            db.create_table(tx, table_schema)?;
        }
        Ok(())
    })?;
    Ok(())
}

fn load_table_ids(db: &RelationalDB, schema: &SchemaPlan) -> anyhow::Result<BTreeMap<TableName, TableId>> {
    let mut table_ids = BTreeMap::new();
    db.with_auto_commit(Workload::Internal, |tx| -> Result<(), DBError> {
        for (name, _) in schema.tables() {
            let id = db
                .table_id_from_name_mut(tx, name.as_str())?
                .ok_or_else(|| anyhow::anyhow!("table '{name}' not found after creation"))?;
            table_ids.insert(name.clone(), id);
        }
        Ok(())
    })?;
    assert!(table_ids.len() == schema.table_count());
    Ok(table_ids)
}
