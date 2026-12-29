use spacetimedb_datastore::execution_context::Workload;
use spacetimedb_datastore::traits::IsolationLevel;
use spacetimedb_engine::error::{DBError, DatastoreError, IndexError};
use spacetimedb_lib::{AlgebraicValue, ProductValue};
use spacetimedb_runtime::sim::derive_seed;
use spacetimedb_sats::ArrayValue;

use super::storage::Storage;
use super::world::{row_difference, Datastore, OpenTx};
use super::{is_storage_limit, normalize_rows, row_to_bytes, InsertOutcome, Row};

use crate::harness::{always_enabled, assert_always, assert_sometimes, Choices, Rule};
use crate::schema::{SchemaPlan, TableCachePolicy, TableName, TablePlan, TypePlan};

/// Base weights come from the previous harness: outside a transaction, 99
/// begin to 1 replay; inside one, 50 insert, 20 delete, 29 commit, 1 replay.
/// The previous harness committed when it picked delete with nothing
/// deletable; `commit_instead_of_delete` keeps that share. The runner scales
/// these per run. `begin`, `insert` and `commit` are required: without them a
/// run writes nothing.
pub(super) const RULES: &[Rule<Datastore>] = &[
    Rule {
        name: "begin",
        weight: 99,
        required: true,
        when: not_in_tx,
        run: begin,
    },
    Rule {
        name: "insert",
        weight: 50,
        required: true,
        when: in_tx,
        run: insert,
    },
    Rule {
        name: "delete",
        weight: 20,
        required: false,
        when: in_tx_with_deletable_row,
        run: delete,
    },
    Rule {
        name: "commit_instead_of_delete",
        weight: 20,
        required: false,
        when: in_tx_without_deletable_row,
        run: commit,
    },
    Rule {
        name: "commit",
        weight: 29,
        required: true,
        when: in_tx,
        run: commit,
    },
    Rule {
        name: "replay",
        weight: 1,
        required: false,
        when: always_enabled,
        run: replay,
    },
    // Reads are where evicted pages and blobs come back from lower tiers.
    Rule {
        name: "scan",
        weight: 10,
        required: false,
        when: always_enabled,
        run: scan,
    },
    // A module update that changes a table's cache policy moves its pages
    // and blobs between tiers' rules on commit.
    Rule {
        name: "migrate_cache_policy",
        weight: 2,
        required: false,
        when: not_in_tx,
        run: migrate_cache_policy,
    },
];

const CACHE_POLICIES: [TableCachePolicy; 3] = [
    TableCachePolicy::RequiredInMemory,
    TableCachePolicy::RequiredOnDisk,
    TableCachePolicy::NoRequirement,
];

fn in_tx(world: &Datastore) -> bool {
    world.tx.is_some()
}

fn not_in_tx(world: &Datastore) -> bool {
    world.tx.is_none()
}

fn in_tx_with_deletable_row(world: &Datastore) -> bool {
    deletable_table(world).is_some()
}

fn in_tx_without_deletable_row(world: &Datastore) -> bool {
    in_tx(world) && deletable_table(world).is_none()
}

/// Read one whole table, inside the open transaction if there is one, and
/// compare it with what the model says that reader sees.
fn scan(world: &mut Datastore, choices: &mut Choices) -> anyhow::Result<()> {
    let index = choices.below("scan.table", world.schema.table_count() as u64) as usize;
    let table = world.schema.table_at(index).clone();
    let read = match &world.tx {
        Some(open) => world
            .tx_rows(&table)
            .map(|rows| (rows, world.model.visible_rows(&open.overlay, &table))),
        None => world
            .committed_rows(&table)
            .map(|rows| (rows, world.model.committed_rows(&table))),
    };
    // Faulting a page back in needs room in memory, which pinned data can deny.
    let hit_limit = matches!(&read, Err(err) if is_storage_limit(err.as_ref()));
    assert_sometimes(hit_limit, "scan hits a storage limit");
    if hit_limit {
        if world.tx.is_some() {
            roll_back(world);
        }
        return Ok(());
    }
    let (actual, expected) = read?;
    let expected = normalize_rows(expected);
    assert_sometimes(world.tx.is_some(), "scan inside a transaction");
    assert_always(actual == expected, "scan matches model", || {
        format!("table {table}: {}", row_difference(&actual, &expected))
    })
}

fn begin(world: &mut Datastore, _: &mut Choices) -> anyhow::Result<()> {
    assert!(world.tx.is_none(), "guarded by `not_in_tx`");
    let tx = world
        .db()
        .begin_mut_tx(IsolationLevel::Serializable, Workload::Internal);
    let overlay = world.model.begin();
    world.tx = Some(OpenTx { tx, overlay });
    Ok(())
}

fn insert(world: &mut Datastore, choices: &mut Choices) -> anyhow::Result<()> {
    let table = insert_table(world, choices);
    let row = gen_insert_row(world.schema.table(&table), world.bytes_len_limit(), choices);
    let table_id = world.table_ids[&table];
    let (db, open, model) = world.tx_parts();

    let result = db.insert(&mut open.tx, table_id, &row_to_bytes(&row));
    let hit_limit = matches!(&result, Err(err) if is_storage_limit(err));
    assert_sometimes(hit_limit, "insert hits a storage limit");
    let actual = match result {
        Ok((_, inserted, _)) => Some(InsertOutcome::Accepted(inserted.to_product_value())),
        // Generated rows can hit unique constraints on purpose; the model decides if that was right.
        Err(err) if is_unique_constraint_violation(&err) => Some(InsertOutcome::UniqueConstraintViolation),
        Err(_) if hit_limit => None,
        Err(err) => return Err(err.into()),
    };
    let Some(actual) = actual else {
        // Later scans and replays check the rolled-back row left no trace.
        roll_back(world);
        return Ok(());
    };
    // The model sees the row the datastore returned, so sequence values are real.
    let model_row = match &actual {
        InsertOutcome::Accepted(inserted) => inserted,
        InsertOutcome::UniqueConstraintViolation => &row,
    };
    let expected = model.insert(&mut open.overlay, &table, model_row);

    assert_sometimes(
        actual == InsertOutcome::UniqueConstraintViolation,
        "insert hits a unique constraint",
    );
    assert_always(actual == expected, "insert matches model", || {
        format!("table {table}: datastore {actual:?}, model {expected:?}")
    })
}

fn delete(world: &mut Datastore, choices: &mut Choices) -> anyhow::Result<()> {
    let table = deletable_table(world).expect("guarded by `in_tx_with_deletable_row`");
    let table_id = world.table_ids[&table];
    let (db, open, model) = world.tx_parts();

    let count = model.visible_count(&open.overlay, &table) as u64;
    assert!(count > 0, "guarded by `in_tx_with_deletable_row`");
    // `below` returns less than `count`, a `usize` row count.
    let index = choices.below("delete.row", count) as usize;
    let row = model
        .visible_row(&open.overlay, &table, index)
        .expect("`index` is below the visible row count")
        .clone();

    let deleted = db.delete_by_rel(&mut open.tx, table_id, [row.clone()]);
    if deleted == 1 {
        model.delete(&mut open.overlay, &table, &row);
        return Ok(());
    }
    if matches!(world.storage, Storage::Memory) {
        return assert_always(false, "delete removes the chosen row", || {
            format!("table {table}: delete_by_rel removed {deleted} rows for a visible row")
        });
    }
    // `delete_by_rel_mut_tx` logs a storage-limit error and counts the row
    // as not found. Production reducers then carry on with the row still
    // there, so the model keeps it, and the row must still be visible.
    // Remove this once deletes return their errors.
    let rows = world.tx_rows(&table);
    if matches!(&rows, Err(err) if is_storage_limit(err.as_ref())) {
        roll_back(world);
        return Ok(());
    }
    let still_visible = rows?.contains(&row);
    assert_sometimes(still_visible, "delete refused by a storage limit");
    assert_always(still_visible, "a refused delete keeps the row", || {
        format!("table {table}: delete_by_rel removed {deleted} rows and the row is gone: {row:?}")
    })
}

fn commit(world: &mut Datastore, _: &mut Choices) -> anyhow::Result<()> {
    let open = world.tx.take().expect("guarded by `in_tx`");
    let result = world.db().commit_tx(open.tx);
    let hit_limit = matches!(&result, Err(err) if is_storage_limit(err));
    assert_sometimes(hit_limit, "commit hits a storage limit");
    if hit_limit {
        // The commit rolls back: dropping the overlay leaves the model's
        // committed state as it was, and later reads and replays check that
        // the datastore's is too.
        return Ok(());
    }
    let Some((_tx_offset, tx_data, _tx_metrics, _reducer)) = result? else {
        anyhow::bail!("commit produced no transaction data");
    };
    let actual = world.commit_delta(&tx_data);
    let expected = world.model.commit(open.overlay);

    assert_sometimes(
        actual.tables.iter().any(|delta| delta.truncated),
        "commit truncates a table",
    );
    assert_always(actual == expected, "commit delta matches model", || {
        format!("datastore {actual:?}, model {expected:?}")
    })
}

/// Change one table's cache policy through a module update, then check the
/// datastore reports the plan's policies and kept every row.
fn migrate_cache_policy(world: &mut Datastore, choices: &mut Choices) -> anyhow::Result<()> {
    let index = choices.below("migrate.table", world.schema.table_count() as u64) as usize;
    let table = world.schema.table_at(index).clone();
    let old_policy = world.schema.table(&table).cache_policy;
    // Tables with hash indexes must stay in memory; the plan rejects the rest.
    let candidates: Vec<(TableCachePolicy, SchemaPlan)> = CACHE_POLICIES
        .into_iter()
        .filter(|policy| *policy != old_policy)
        .filter_map(|policy| Some((policy, world.schema.with_cache_policy(&table, policy).ok()?)))
        .collect();
    assert_sometimes(candidates.is_empty(), "cache policy migration has no allowed policy");
    if candidates.is_empty() {
        return Ok(());
    }
    // `below` returns less than the candidate count, a `usize`.
    let pick = choices.below("migrate.policy", candidates.len() as u64) as usize;
    let (new_policy, new_schema) = candidates.into_iter().nth(pick).expect("`pick` is below the count");

    let result = world.migrate(&new_schema);
    // Moving a table into a tier that is already full of required data fails.
    let hit_limit = matches!(&result, Err(err) if is_storage_limit(err.as_ref()));
    assert_sometimes(hit_limit, "cache policy migration hits a storage limit");
    match result {
        Ok(tx_data) => {
            let delta = world.commit_delta(&tx_data);
            assert_always(delta.tables.is_empty(), "cache policy migration changes no rows", || {
                format!("table {table} {old_policy:?} -> {new_policy:?}: {delta:?}")
            })?;
            world.schema = new_schema;
        }
        Err(_) if hit_limit => {}
        Err(err) => return Err(err.context(format!("migrate {table} {old_policy:?} -> {new_policy:?}"))),
    }
    world.check_cache_policies("datastore cache policies match the plan")?;
    let rows = world.committed_rows(&table);
    let hit_limit = matches!(&rows, Err(err) if is_storage_limit(err.as_ref()));
    if hit_limit {
        return Ok(());
    }
    let actual = rows?;
    let expected = normalize_rows(world.model.committed_rows(&table));
    assert_always(actual == expected, "cache policy migration keeps rows", || {
        format!("table {table}: {}", row_difference(&actual, &expected))
    })
}

/// Roll back the open transaction after a storage-limit error, as production
/// does: neither module host gives a storage-limit error an errno, so the
/// reducer traps and its transaction rolls back. Carrying on would use a
/// transaction that an operation failed halfway through. Dropping the overlay
/// leaves the model's committed state as it was.
fn roll_back(world: &mut Datastore) {
    let open = world.tx.take().expect("callers roll back only an open transaction");
    let _ = world.db().rollback_mut_tx(open.tx);
}

fn replay(world: &mut Datastore, _: &mut Choices) -> anyhow::Result<()> {
    assert_sometimes(world.tx.is_some(), "replay with an open transaction");
    world.reopen_and_check()
}

/// The previous harness deleted only from the first table without a
/// sequence, so deletes never race the model on generated ids.
fn deletable_table(world: &Datastore) -> Option<TableName> {
    let open = world.tx.as_ref()?;
    let auto_inc_table = world.schema.auto_inc_table();
    let (table, _) = world
        .schema
        .tables()
        .find(|(table, _)| Some(*table) != auto_inc_table)?;
    (world.model.visible_count(&open.overlay, table) > 0).then(|| table.clone())
}

fn insert_table(world: &Datastore, choices: &mut Choices) -> TableName {
    let index = choices.weighted("insert.table", &world.insert_weights);
    world.schema.table_at(index).clone()
}

fn gen_insert_row(table: &TablePlan, bytes_len_limit: u64, choices: &mut Choices) -> Row {
    let mut row: ProductValue = table
        .columns
        .iter()
        .map(|column| gen_value(column.ty, bytes_len_limit, choices))
        .collect();

    // Zero asks the sequence for its next value.
    if let Some(column) = table.sequence {
        row.elements[column.index()] = match table.column(column).ty {
            TypePlan::I64 => AlgebraicValue::I64(0),
            TypePlan::U64 => AlgebraicValue::U64(0),
            _ => unreachable!("plans only put sequences on `TypePlan::can_have_sequence` columns"),
        };
    }
    row
}

fn gen_value(ty: TypePlan, bytes_len_limit: u64, choices: &mut Choices) -> AlgebraicValue {
    match ty {
        TypePlan::Bool => AlgebraicValue::Bool(choices.bool("value.bool")),
        TypePlan::I64 => AlgebraicValue::I64(choices.u64("value.i64") as i64),
        TypePlan::U64 => AlgebraicValue::U64(choices.u64("value.u64")),
        TypePlan::String => AlgebraicValue::String(format!("v_{}", choices.u64("value.string")).into()),
        TypePlan::Bytes => {
            let len = choices.below("value.bytes_len", bytes_len_limit);
            // Expanded from one seed, so a 4 KiB value costs two recorded choices, not 4096.
            let seed = choices.u64("value.bytes_seed");
            let bytes: Vec<u8> = (0..len.div_ceil(8))
                .flat_map(|chunk| derive_seed(seed, chunk).to_le_bytes())
                .take(len as usize)
                .collect();
            AlgebraicValue::Array(ArrayValue::U8(bytes.into()))
        }
    }
}

fn is_unique_constraint_violation(error: &DBError) -> bool {
    matches!(
        error,
        DBError::Datastore(DatastoreError::Index(IndexError::UniqueConstraintViolation(_)))
    )
}
