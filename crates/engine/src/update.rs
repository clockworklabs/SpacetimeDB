use super::relational_db::RelationalDB;
use crate::sql::rls::RowLevelExpr;
use anyhow::Context;
use spacetimedb_datastore::execution_context::Workload;
use spacetimedb_datastore::locking_tx_datastore::state_view::StateView;
use spacetimedb_datastore::locking_tx_datastore::{MutTxId, TxId};
use spacetimedb_datastore::system_tables::{
    StOutboundMsgRow, StOutboundStreamFields, StOutboundStreamRow, StViewFields, StViewRow, ST_OUTBOUND_STREAM_ID,
    ST_VIEW_ID,
};
use spacetimedb_lib::db::auth::StTableType;
use spacetimedb_lib::db::raw_def::v9::{RawRowLevelSecurityDefV9, TableAccess};
use spacetimedb_lib::identity::AuthCtx;
use spacetimedb_lib::{bsatn, AlgebraicValue, Hash};
use spacetimedb_primitives::{ColSet, ConstraintId, MigrationId, TableId};
use spacetimedb_sats::raw_identifier::RawIdentifier;
use spacetimedb_schema::auto_migrate::{AutoMigrateStep, ManualMigrateData, MigratePlan};
use spacetimedb_schema::def::{ConstraintDef, IndexDef, ModuleDef, ModuleDefLookup, SequenceDef, TableDef, ViewDef};
use spacetimedb_schema::identifier::{Identifier, NamespacePath, NamespacedIdentifier};
use spacetimedb_schema::schema::{
    column_schemas_from_defs, ConstraintSchema, IndexSchema, Schema, SequenceSchema, TableSchema,
};
use spacetimedb_schema::table_name::TableName;

/// The joined, qualified name a `(namespace, name)` key refers to.
///
/// The database stores names joined, so migration steps build the joined form here rather
/// than every def carrying a pre-joined copy. These are per-step, not per-row.
fn joined(namespace: &NamespacePath, name: &Identifier) -> NamespacedIdentifier {
    namespace.join(name.clone())
}

/// The logger used for by [`update_database`] and friends.
pub trait UpdateLogger {
    fn info(&self, msg: &str);
}

/// The result of a database update.
/// Indicates whether clients should be disconnected when the update is complete.
#[derive(Debug)]
#[must_use]
pub enum UpdateResult {
    Success,
    RequiresClientDisconnect,
    EvaluateSubscribedViews,
}

/// Build a repair-only migration plan for views whose stored backing table row
/// layout or event flag is stale compared to the currently loaded module definition.
pub fn stale_view_backing_table_recreate_plan<'def>(
    stdb: &RelationalDB,
    module_def: &'def ModuleDef,
) -> anyhow::Result<Option<MigratePlan<'def>>> {
    let steps = stale_view_backing_table_recreate_steps(stdb, module_def)?;
    if steps.is_empty() {
        return Ok(None);
    }

    Ok(Some(MigratePlan {
        old: module_def,
        new: module_def,
        prechecks: Vec::new(),
        steps,
        manual: None,
    }))
}

fn stale_view_backing_table_recreate_steps<'def>(
    stdb: &RelationalDB,
    module_def: &'def ModuleDef,
) -> anyhow::Result<Vec<AutoMigrateStep<'def>>> {
    stdb.with_read_only(Workload::Internal, |tx| -> anyhow::Result<_> {
        let mut steps = Vec::new();

        // Submodule views are registered in `st_view` under their full namespaced name,
        // so they must be walked with their prefix and checked against the typespace of
        // the submodule that owns them.
        for (_, owning_def, view) in module_def.all_views_with_prefix() {
            let full_name = joined(&view.namespace, &view.name);
            if view_backing_table_needs_recreate(stdb, tx, owning_def, view, &full_name)? {
                steps.extend([
                    AutoMigrateStep::RemoveView(view.key()),
                    AutoMigrateStep::AddView(view.key()),
                ]);
            }
        }

        if !steps.is_empty() {
            ensure_disconnect_all_users(&mut steps);
            steps.sort();
        }

        Ok(steps)
    })
}

fn view_backing_table_needs_recreate(
    stdb: &RelationalDB,
    tx: &mut TxId,
    owning_def: &ModuleDef,
    view: &ViewDef,
    full_name: &NamespacedIdentifier,
) -> anyhow::Result<bool> {
    let Some(table_id) = view_backing_table_id(tx, full_name)? else {
        return Ok(false);
    };

    let actual = stdb.schema_for_table(tx, table_id)?;
    let expected = TableSchema::from_view_def_for_datastore(owning_def, view);

    Ok(view_backing_table_is_stale(&actual, &expected))
}

fn view_backing_table_id(tx: &mut TxId, full_name: &NamespacedIdentifier) -> anyhow::Result<Option<TableId>> {
    let view_name = AlgebraicValue::from(<Box<str>>::from(&**full_name));
    let Some(row) = tx
        .iter_by_col_eq(ST_VIEW_ID, StViewFields::ViewName, &view_name)?
        .next()
    else {
        return Ok(None);
    };

    Ok(StViewRow::try_from(row?)?.table_id)
}

fn view_backing_table_is_stale(actual: &TableSchema, expected: &TableSchema) -> bool {
    // `is_event` is inferred, so a host upgrade can change it without a publish.
    actual.row_type != expected.row_type || actual.is_event != expected.is_event
}

fn ensure_disconnect_all_users(steps: &mut Vec<AutoMigrateStep<'_>>) {
    if !steps
        .iter()
        .any(|step| matches!(step, AutoMigrateStep::DisconnectAllUsers))
    {
        steps.push(AutoMigrateStep::DisconnectAllUsers);
    }
}

/// Update the database according to the migration plan.
///
/// The update is performed within the transactional context `tx`.
// NOTE: Manual migration support is predicated on the transactionality of
// dropping database objects (tables, indexes, etc.).
// Currently, none of the drop_* methods are transactional.
// This is safe because the __update__ reducer is no longer supported,
// and the auto plan guarantees that the migration can't fail.
// But when implementing manual migrations, we need to make sure that
// drop_* become transactional.
pub fn update_database<'def>(
    stdb: &RelationalDB,
    tx: &mut MutTxId,
    auth_ctx: AuthCtx,
    plan: MigratePlan<'def>,
    logger: &dyn UpdateLogger,
) -> anyhow::Result<UpdateStep<'def>> {
    let existing_tables = stdb.get_all_tables_mut(tx)?;

    // TODO: consider using `ErrorStream` here.
    let old_module_def = plan.old_def();

    // Build a map from full-name (namespaced) -> (owning_def, table_def) covering root and all
    // submodule tables. Submodule tables are stored in the DB with prefixed names like
    // "lib.library_procedure_timer", but `ModuleDef::table()` only has the current level.
    // `all_tables_with_prefix()` returns the owning submodule alongside each def, which is also
    // needed so that `check_compatible` resolves column type refs against the correct
    // (sub)module typespace.
    let old_tables_by_name: std::collections::HashMap<String, _> = old_module_def
        .all_tables_with_prefix()
        .into_iter()
        .map(|(prefix, owning_def, table_def)| (format!("{}{}", prefix, &table_def.name[..]), (owning_def, table_def)))
        .collect();

    for table in existing_tables
        .iter()
        .filter(|table| table.table_type != StTableType::System && !table.is_view())
    {
        let (owning_def, old_def) = old_tables_by_name
            .get(table.table_name.as_ref())
            .ok_or_else(|| anyhow::anyhow!("table {} not found in old_module_def", table.table_name))?;

        table.check_compatible(owning_def, old_def)?;
    }

    auto_migrate_database(stdb, tx, auth_ctx, plan, logger)
}

#[derive(Debug)]
pub enum UpdateStep<'def> {
    Done(UpdateResult),
    RunManual(InflightMigration<'def>),
}

/// Logs with `info` level to `$logger` as well as via the `log` crate.
macro_rules! log {
    ($logger:expr, $($tokens:tt)*) => {
        $logger.info(&format!($($tokens)*));
        log::info!($($tokens)*);
    };
}

const DROPPED: Identifier = Identifier::new_unsafe_assume_valid(RawIdentifier::from_static_str("dropped"));

/// Automatically migrate a database.
fn auto_migrate_database<'def>(
    stdb: &RelationalDB,
    tx: &mut MutTxId,
    auth_ctx: AuthCtx,
    plan: MigratePlan<'def>,
    logger: &dyn UpdateLogger,
) -> anyhow::Result<UpdateStep<'def>> {
    let is_manual = plan.is_manual();
    log::info!("Running database update prechecks: {}", stdb.database_identity());
    // We used to memoize all table schemas upfront, which cause issue #3441.
    // Schema should be queries only when needed to ensure that any schema changes made during earlier migration steps are visible
    // to later steps.

    for precheck in plan.prechecks {
        match precheck {
            spacetimedb_schema::auto_migrate::AutoMigratePrecheck::CheckAddSequenceRangeValid(key) => {
                let (namespace, sequence_name) = key;
                let (_, table_def) = plan.new.find_storing_table(namespace, sequence_name).ok_or_else(|| {
                    anyhow::anyhow!("Precheck: sequence `{sequence_name}` not found in new module def")
                })?;
                let sequence_def: &SequenceDef = plan.new.lookup(key).ok_or_else(|| {
                    anyhow::anyhow!("Precheck: sequence `{sequence_name}` not found in new module def")
                })?;
                let table_full_name = joined(namespace, &table_def.name);
                let table_id = stdb.table_id_from_name_mut(tx, &table_full_name)?.unwrap();

                let column = table_def.get_column(sequence_def.column).ok_or_else(|| {
                    anyhow::anyhow!("Precheck failed: added sequence {sequence_name} refers to unknown column")
                })?;
                let ty = column.ty.clone();

                // Convert `SequenceSchema` min/max to `AlgebraicValue`s of the correct type.
                let min = ty
                    .saturating_value_from_i128(SequenceSchema::MIN_VALUE)
                    .ok_or_else(|| {
                        anyhow::anyhow!("Precheck failed: added sequence {sequence_name} has invalid min value")
                    })?;

                let max = ty.saturating_value_from_i128(i128::MAX).ok_or_else(|| {
                    anyhow::anyhow!("Precheck failed: added sequence {sequence_name} has invalid max value")
                })?;

                let range = min..=max;
                // Prechecks run before the steps, so the column may not exist yet,
                // if an `AddColumns` step is adding it. In that case, every row will hold its default.
                let column_exists =
                    sequence_def.column.idx() < stdb.schema_for_table_mut(tx, table_id)?.columns().len();
                let has_values_in_range = if column_exists {
                    stdb.iter_by_col_range_mut(tx, table_id, sequence_def.column, range)?
                        .next()
                        .is_some()
                } else {
                    let default = column.default_value.as_ref().ok_or_else(|| {
                        anyhow::anyhow!(
                            "Precheck failed: added sequence {sequence_name} is on a new column without a default"
                        )
                    })?;
                    range.contains(default) && stdb.table_row_count_mut(tx, table_id).unwrap_or(0) > 0
                };
                if has_values_in_range {
                    anyhow::bail!("Precheck failed: added sequence {sequence_name} already has values in range",);
                }
            }
        }
    }

    log::info!("Running database update steps: {}", stdb.database_identity());
    let mut res = UpdateResult::Success;

    for step in plan.steps {
        match step {
            spacetimedb_schema::auto_migrate::AutoMigrateStep::RemoveTable((namespace, local)) => {
                let table_name = joined(namespace, local);
                let table_id = stdb.table_id_from_name_mut(tx, &table_name)?.unwrap();

                if is_manual {
                    move_to_dropped(stdb, tx, table_id)?;
                } else {
                    if stdb.table_row_count_mut(tx, table_id).unwrap_or(0) > 0 {
                        anyhow::bail!(
                            "Cannot remove table `{table_name}`: table contains data. \
                         Clear the table's rows (e.g. via a reducer) before removing it from your schema."
                        );
                    }

                    log!(logger, "Dropping table `{table_name}`");
                    stdb.drop_table(tx, table_id)?;
                }
            }
            spacetimedb_schema::auto_migrate::AutoMigrateStep::AddTable(table_name_key) => {
                let (namespace, local) = table_name_key;
                let table_name = joined(namespace, local);
                let (owning_def, table_def) = plan
                    .new
                    .find_table(table_name_key)
                    .ok_or_else(|| anyhow::anyhow!("AddTable: table `{table_name}` not found in new module def"))?;
                log!(logger, "Creating table `{table_name}`");
                create_table_from_def_with_prefix(stdb, tx, owning_def, table_def, namespace)?;
            }
            spacetimedb_schema::auto_migrate::AutoMigrateStep::AddView(view_name_key) => {
                let (namespace, local) = view_name_key;
                let view_name = joined(namespace, local);
                let (owning_def, view_def) = plan
                    .new
                    .find_view(view_name_key)
                    .ok_or_else(|| anyhow::anyhow!("AddView: view `{view_name}` not found in new module def"))?;
                create_table_from_view_def_with_prefix(stdb, tx, owning_def, view_def, namespace)?;
            }
            spacetimedb_schema::auto_migrate::AutoMigrateStep::RemoveView(view_name_key) => {
                let (namespace, local) = view_name_key;
                let view_name = joined(namespace, local);
                let view_id = stdb
                    .view_id_from_name_mut(tx, &view_name)?
                    .ok_or_else(|| anyhow::anyhow!("RemoveView: view `{view_name}` not found in database"))?;
                stdb.drop_view(tx, view_id)?;
            }
            spacetimedb_schema::auto_migrate::AutoMigrateStep::UpdateView(_) => {
                // if we already have to disconnect clients, no need to set
                // `EvaluateSubscribedViews` as clients will be disconnected anyway
                if !matches!(res, UpdateResult::RequiresClientDisconnect) {
                    res = UpdateResult::EvaluateSubscribedViews;
                }
            }
            spacetimedb_schema::auto_migrate::AutoMigrateStep::AddIndex(key) => {
                let (namespace, index_name) = key;
                let (owning_def, table_def) = plan
                    .new
                    .find_storing_table(namespace, index_name)
                    .ok_or_else(|| anyhow::anyhow!("AddIndex: `{index_name}` not found in new module def"))?;
                let table_full_name = joined(namespace, &table_def.name);
                let index_def: &IndexDef = plan
                    .new
                    .lookup(key)
                    .ok_or_else(|| anyhow::anyhow!("AddIndex: index `{index_name}` not found in new module def"))?;
                let table_id = stdb.table_id_from_name_mut(tx, &table_full_name)?.unwrap();

                let index_cols = ColSet::from(index_def.algorithm.columns());

                let is_unique = table_def
                    .constraints
                    .iter()
                    .filter_map(|(_, c)| c.data.unique_columns())
                    .any(|unique_cols| unique_cols == &index_cols);

                log!(logger, "Creating index `{index_name}` on table `{table_full_name}`");

                let mut index_schema = IndexSchema::from_module_def(owning_def, index_def, table_id, 0.into());

                // Apply namespace prefix for submodule indexes. The canonical name gets the
                // canonical namespace; the alias gets the accessor namespace, since that is
                // what module code looks the index up by.
                index_schema.index_name = namespace.join_raw(&index_schema.index_name);
                index_schema.alias = index_schema
                    .alias
                    .as_ref()
                    .map(|alias| owning_def.accessor_path().join_raw(alias));

                stdb.create_index(tx, index_schema, is_unique)?;
            }
            spacetimedb_schema::auto_migrate::AutoMigrateStep::RemoveIndex(key) => {
                let (namespace, index_name) = key;
                let (_owning_def, table_def) = plan
                    .old
                    .find_storing_table(namespace, index_name)
                    .ok_or_else(|| anyhow::anyhow!("RemoveIndex: `{index_name}` not found in old module def"))?;
                let table_full_name = joined(namespace, &table_def.name);
                let stored_name = namespace.join_raw(&index_name.clone().into());
                let table_id = stdb.table_id_from_name_mut(tx, &table_full_name)?.unwrap();
                let table_schema = stdb.schema_for_table_mut(tx, table_id)?;

                let index_schema = table_schema
                    .indexes
                    .iter()
                    .find(|index| index.index_name == stored_name)
                    .ok_or_else(|| anyhow::anyhow!("Index `{index_name}` not found in table `{table_full_name}`"))?;

                log!(logger, "Dropping index `{index_name}` on table `{table_full_name}`");
                stdb.drop_index(tx, index_schema.index_id)?;
            }
            spacetimedb_schema::auto_migrate::AutoMigrateStep::ChangeTableAccessorName(table_name_key) => {
                let (namespace, local) = table_name_key;
                let table_name = joined(namespace, local);
                let (new_owning_def, new_table_def): (&ModuleDef, &spacetimedb_schema::def::TableDef) =
                    plan.new.find_table(table_name_key).ok_or_else(|| {
                        anyhow::anyhow!("ChangeTableAccessorName: `{table_name}` not found in new module def")
                    })?;

                let table_id = stdb.table_id_from_name_mut(tx, &table_name)?.unwrap();
                let new_alias = new_owning_def.accessor_path().join(new_table_def.accessor_name.clone());

                log!(
                    logger,
                    "Changing table accessor name for `{table_name}` to `{new_alias}`",
                );
                stdb.alter_table_accessor_name(tx, table_id, new_alias)?;
            }
            spacetimedb_schema::auto_migrate::AutoMigrateStep::ChangeColumnAccessorName(table_name_key, col_name) => {
                let (namespace, local) = table_name_key;
                let table_name = joined(namespace, local);
                let (_, new_table_def): (&ModuleDef, &spacetimedb_schema::def::TableDef) =
                    plan.new.find_table(table_name_key).ok_or_else(|| {
                        anyhow::anyhow!("ChangeColumnAccessorName: `{table_name}` not found in new module def")
                    })?;
                let new_col_def = new_table_def
                    .columns
                    .iter()
                    .find(|col| &col.name == col_name)
                    .ok_or_else(|| anyhow::anyhow!("Column `{col_name}` not found in table `{table_name}`"))?;

                let table_id = stdb.table_id_from_name_mut(tx, &table_name)?.unwrap();
                let table_schema = stdb.schema_for_table_mut(tx, table_id)?;
                let col_schema = table_schema
                    .columns
                    .iter()
                    .find(|col| &col.col_name == col_name)
                    .ok_or_else(|| anyhow::anyhow!("Column `{col_name}` not found in table `{table_name}`"))?;

                log!(
                    logger,
                    "Changing column accessor name for `{}`.`{}` to `{}`",
                    table_name,
                    col_name,
                    new_col_def.accessor_name,
                );
                stdb.alter_column_accessor_name(tx, table_id, col_schema.col_pos, new_col_def.accessor_name.clone())?;
            }
            spacetimedb_schema::auto_migrate::AutoMigrateStep::ChangeIndexSourceName(key) => {
                let (namespace, index_name) = key;
                let (_old_owning_def, old_table_def) =
                    plan.old.find_storing_table(namespace, index_name).ok_or_else(|| {
                        anyhow::anyhow!("ChangeIndexSourceName: `{index_name}` not found in old module def")
                    })?;
                let (new_owning_def, new_table_def) =
                    plan.new.find_storing_table(namespace, index_name).ok_or_else(|| {
                        anyhow::anyhow!("ChangeIndexSourceName: `{index_name}` not found in new module def")
                    })?;
                let table_full_name = joined(namespace, &old_table_def.name);
                let stored_name = namespace.join_raw(&index_name.clone().into());
                let new_index_def = new_table_def
                    .indexes
                    .get(index_name)
                    .ok_or_else(|| anyhow::anyhow!("Index `{index_name}` not found in table `{table_full_name}`"))?;

                let table_id = stdb.table_id_from_name_mut(tx, &table_full_name)?.unwrap();
                let table_schema = stdb.schema_for_table_mut(tx, table_id)?;
                let index_schema = table_schema
                    .indexes
                    .iter()
                    .find(|index| index.index_name == stored_name)
                    .ok_or_else(|| anyhow::anyhow!("Index `{index_name}` not found in table `{table_full_name}`"))?;
                let new_source_name = new_owning_def
                    .accessor_path()
                    .join_raw(&new_index_def.source_name.clone().into());

                log!(
                    logger,
                    "Changing index source name for `{}` on table `{}` from `{}` to `{}`",
                    index_name,
                    table_full_name,
                    index_schema.alias.as_deref().unwrap_or(""),
                    new_source_name,
                );
                stdb.alter_index_source_name(tx, index_schema.index_id, new_source_name)?;
            }
            spacetimedb_schema::auto_migrate::AutoMigrateStep::RemoveConstraint(key) => {
                let (namespace, constraint_name) = key;
                let (_owning_def, table_def) =
                    plan.old.find_storing_table(namespace, constraint_name).ok_or_else(|| {
                        anyhow::anyhow!("RemoveConstraint: `{constraint_name}` not found in old module def")
                    })?;
                let table_full_name = joined(namespace, &table_def.name);
                let stored_name = namespace.join_raw(&constraint_name.clone().into());
                let table_id = stdb.table_id_from_name_mut(tx, &table_full_name)?.unwrap();
                let table_schema = stdb.schema_for_table_mut(tx, table_id)?;

                let constraint_schema = table_schema
                    .constraints
                    .iter()
                    .find(|constraint| constraint.constraint_name == stored_name)
                    .unwrap();

                log!(
                    logger,
                    "Dropping constraint `{constraint_name}` on table `{table_full_name}`"
                );
                stdb.drop_constraint(tx, constraint_schema.constraint_id)?;
            }
            spacetimedb_schema::auto_migrate::AutoMigrateStep::AddConstraint(key) => {
                let (namespace, constraint_name) = key;
                let (owning_def, table_def) = plan
                    .new
                    .find_storing_table(namespace, constraint_name)
                    .ok_or_else(|| anyhow::anyhow!("AddConstraint: `{constraint_name}` not found in new module def"))?;
                let table_full_name = joined(namespace, &table_def.name);
                let constraint_def: &ConstraintDef = plan.new.lookup(key).ok_or_else(|| {
                    anyhow::anyhow!("AddConstraint: constraint `{constraint_name}` not found in new module def")
                })?;
                let table_id = stdb
                    .table_id_from_name_mut(tx, &table_full_name)?
                    .expect("table should exist in the database for AddConstraint");
                let mut constraint_schema =
                    ConstraintSchema::from_module_def(owning_def, constraint_def, table_id, ConstraintId::SENTINEL);

                // Apply namespace prefix for submodule constraints
                constraint_schema.constraint_name = namespace.join_raw(&constraint_schema.constraint_name);
                log!(
                    logger,
                    "Adding constraint `{constraint_name}` on table `{table_full_name}`"
                );
                stdb.create_constraint(tx, constraint_schema)?;
            }
            spacetimedb_schema::auto_migrate::AutoMigrateStep::AddSequence(key) => {
                let (namespace, sequence_name) = key;
                let (owning_def, table_def) = plan
                    .new
                    .find_storing_table(namespace, sequence_name)
                    .ok_or_else(|| anyhow::anyhow!("AddSequence: `{sequence_name}` not found in new module def"))?;
                let table_full_name = joined(namespace, &table_def.name);
                let sequence_def: &SequenceDef = plan.new.lookup(key).ok_or_else(|| {
                    anyhow::anyhow!("AddSequence: sequence `{sequence_name}` not found in new module def")
                })?;
                let table_id = stdb.table_id_from_name_mut(tx, &table_full_name)?.unwrap();
                let table_schema = stdb.schema_for_table_mut(tx, table_id)?;

                log!(logger, "Adding sequence `{sequence_name}` to table `{table_full_name}`");
                let mut sequence_schema =
                    SequenceSchema::from_module_def(owning_def, sequence_def, table_schema.table_id, 0.into());

                // Apply namespace prefix for submodule sequences
                sequence_schema.sequence_name = namespace.join_raw(&sequence_schema.sequence_name);
                stdb.create_sequence(tx, sequence_schema)?;
            }
            spacetimedb_schema::auto_migrate::AutoMigrateStep::RemoveSequence(key) => {
                let (namespace, sequence_name) = key;
                let (_owning_def, table_def) = plan
                    .old
                    .find_storing_table(namespace, sequence_name)
                    .ok_or_else(|| anyhow::anyhow!("RemoveSequence: `{sequence_name}` not found in old module def"))?;
                let table_full_name = joined(namespace, &table_def.name);
                let stored_name = namespace.join_raw(&sequence_name.clone().into());
                let table_id = stdb.table_id_from_name_mut(tx, &table_full_name)?.unwrap();
                let table_schema = stdb.schema_for_table_mut(tx, table_id)?;
                let sequence_schema = table_schema
                    .sequences
                    .iter()
                    .find(|sequence| sequence.sequence_name == stored_name)
                    .unwrap();

                log!(
                    logger,
                    "Dropping sequence `{sequence_name}` from table `{table_full_name}`"
                );
                stdb.drop_sequence(tx, sequence_schema.sequence_id)?;
            }
            spacetimedb_schema::auto_migrate::AutoMigrateStep::ChangeColumns(table_name_key) => {
                let (namespace, local) = table_name_key;
                let table_name = joined(namespace, local);
                let (owning_def, table_def) = plan.new.find_table(table_name_key).ok_or_else(|| {
                    anyhow::anyhow!("ChangeColumns: table `{table_name}` not found in new module def")
                })?;
                let table_id = stdb.table_id_from_name_mut(tx, &table_name).unwrap().unwrap();
                let column_schemas = column_schemas_from_defs(owning_def, &table_def.columns, table_id);

                log!(logger, "Changing columns of table `{table_name}`");

                stdb.alter_table_row_type(tx, table_id, column_schemas)?;
            }
            spacetimedb_schema::auto_migrate::AutoMigrateStep::ReschemaEventTable(table_name_key) => {
                let (namespace, local) = table_name_key;
                let table_name = joined(namespace, local);
                let (owning_def, table_def) = plan.new.find_table(table_name_key).ok_or_else(|| {
                    anyhow::anyhow!("ReschemaEventTable: table `{table_name}` not found in new module def")
                })?;
                let table_id = stdb.table_id_from_name_mut(tx, &table_name).unwrap().unwrap();
                let column_schemas = column_schemas_from_defs(owning_def, &table_def.columns, table_id);

                log!(logger, "Changing schema of event table `{}`", table_name);

                stdb.alter_event_table_row_type(tx, table_id, column_schemas)?;
            }
            spacetimedb_schema::auto_migrate::AutoMigrateStep::ChangeAccess(table_name_key) => {
                let (namespace, local) = table_name_key;
                let table_name = joined(namespace, local);
                let access = if let Some((_owning_def, table_def)) = plan.new.find_table(table_name_key) {
                    table_def.table_access
                } else {
                    let (_owning_def, view_def) = plan.new.find_view(table_name_key).ok_or_else(|| {
                        anyhow::anyhow!("ChangeAccess: `{table_name}` not found as a table or view in new module def")
                    })?;
                    if view_def.is_public {
                        TableAccess::Public
                    } else {
                        TableAccess::Private
                    }
                };
                stdb.alter_table_access(tx, &table_name, access.into())?;
            }
            spacetimedb_schema::auto_migrate::AutoMigrateStep::ChangePrimaryKey(table_name_key) => {
                let (namespace, local) = table_name_key;
                let table_name = joined(namespace, local);
                let (_owning_def, table_def) = plan.new.find_table(table_name_key).ok_or_else(|| {
                    anyhow::anyhow!("ChangePrimaryKey: table `{table_name}` not found in new module def")
                })?;
                log!(logger, "Changing primary key for table `{table_name}`");
                stdb.alter_table_primary_key(tx, &table_name, table_def.primary_key)?;
            }
            spacetimedb_schema::auto_migrate::AutoMigrateStep::ChangeCachePolicy(table_name_key) => {
                let (namespace, local) = table_name_key;
                let table_name = joined(namespace, local);
                let (_, table_def) = plan.new.find_table(table_name_key).ok_or_else(|| {
                    anyhow::anyhow!("ChangeCachePolicy: table `{table_name}` not found in new module def")
                })?;
                let table_id = stdb.table_id_from_name_mut(tx, &table_name)?.unwrap();
                log!(
                    logger,
                    "Changing cache policy for table `{table_name}` to {:?}",
                    table_def.cache_policy
                );
                stdb.alter_table_cache_policy(tx, table_id, table_def.cache_policy)?;
            }
            spacetimedb_schema::auto_migrate::AutoMigrateStep::ChangeOutbox(table_name_key) => {
                let (namespace, local) = table_name_key;
                let table_name = joined(namespace, local);
                let (owning_def, table_def) = plan
                    .new
                    .find_table(table_name_key)
                    .ok_or_else(|| anyhow::anyhow!("ChangeOutbox: table `{table_name}` not found in new module def"))?;
                let table_id = stdb.table_id_from_name_mut(tx, &table_name)?.unwrap();
                let outbox = TableSchema::from_module_def(owning_def, table_def, (), table_id).outbox;

                log!(logger, "Changing outbox metadata for table `{table_name}`");
                stdb.alter_table_outbox(tx, table_id, outbox)?;
            }
            spacetimedb_schema::auto_migrate::AutoMigrateStep::AddSchedule(_) => {
                anyhow::bail!("Adding schedules is not yet implemented");
            }
            spacetimedb_schema::auto_migrate::AutoMigrateStep::RemoveSchedule(_) => {
                anyhow::bail!("Removing schedules is not yet implemented");
            }
            spacetimedb_schema::auto_migrate::AutoMigrateStep::AddRowLevelSecurity(sql_rls) => {
                log!(logger, "Adding row-level security `{sql_rls}`");
                let rls = plan.new.lookup::<RawRowLevelSecurityDefV9>(sql_rls).ok_or_else(|| {
                    anyhow::anyhow!("AddRowLevelSecurity: RLS `{sql_rls}` not found in new module def")
                })?;
                let rls = RowLevelExpr::build_row_level_expr(tx, &auth_ctx, rls)?;

                stdb.create_row_level_security(tx, rls.def)?;
            }
            spacetimedb_schema::auto_migrate::AutoMigrateStep::RemoveRowLevelSecurity(sql_rls) => {
                log!(logger, "Removing row-level security `{sql_rls}`");
                stdb.drop_row_level_security(tx, sql_rls.clone())?;
            }
            spacetimedb_schema::auto_migrate::AutoMigrateStep::AddColumns(table_name_key) => {
                let (namespace, local) = table_name_key;
                let table_name = joined(namespace, local);
                let (owning_def, table_def) = plan
                    .new
                    .find_table(table_name_key)
                    .ok_or_else(|| anyhow::anyhow!("AddColumns: table `{table_name}` not found in new module def"))?;
                let old_table_id = stdb.table_id_from_name_mut(tx, &table_name).unwrap().unwrap();
                let column_schemas = column_schemas_from_defs(owning_def, &table_def.columns, old_table_id);

                let default_values: Vec<AlgebraicValue> = table_def
                    .columns
                    .iter()
                    .filter_map(|col_def| col_def.default_value.clone())
                    .collect();
                let new_table_id =
                    stdb.add_columns_to_table_mut_tx(tx, old_table_id, column_schemas, default_values)?;
                // Adding columns recreates the table with a new id, so preserve
                // any IDC stream rows keyed by the previous outbox table id.
                if table_def.outbox.is_some() {
                    rewrite_outbound_stream_outbox_table_id(stdb, tx, old_table_id, new_table_id)?;
                }
            }
            spacetimedb_schema::auto_migrate::AutoMigrateStep::DisconnectAllUsers => {
                log!(logger, "Disconnecting all users");
                // It does not disconnect clients right away,
                // but send response indicated that caller should drop clients
                res = UpdateResult::RequiresClientDisconnect;
            }
        }
    }

    if let Some(manual) = &plan.manual {
        for &(namespace, local) in &manual.changed_tables {
            let table_name = joined(namespace, local);
            let table_id = stdb.table_id_from_name_mut(tx, &table_name)?.unwrap();
            move_to_dropped(stdb, tx, table_id)?;

            let (owning_def, table_def) = plan
                .new
                .find_table((namespace, local))
                .ok_or_else(|| anyhow::anyhow!("AddTable: table `{table_name}` not found in new module def"))?;
            log!(logger, "Creating table `{table_name}`");
            create_table_from_def_with_prefix(stdb, tx, owning_def, table_def, namespace)?;

            // Continue the old table's sequences, so new rows don't reuse ids.
            let new_table_id = stdb.table_id_from_name_mut(tx, &table_name)?.unwrap();
            stdb.copy_sequence_allocations(tx, table_id, new_table_id)?;
            // Keep the old outbox's IDC streams on the new table. The migration copies the
            // pending calls with their message ids, so they keep their place in the streams.
            if table_def.outbox.is_some() {
                rewrite_outbound_stream_outbox_table_id(stdb, tx, table_id, new_table_id)?;
            }
        }
    }

    log::info!("Database update complete");

    Ok(match plan.manual {
        // continued in `InflightMigration::finish`
        Some(manual_data) => UpdateStep::RunManual(InflightMigration {
            manual_data,
            result: res,
        }),
        None => UpdateStep::Done(res),
    })
}

/// Renames the table `namespace.local` and its indexes to `namespace.dropped.*`,
/// and prefixes their accessor names with `dropped.`,
/// so the migration can read it there while a new table takes its names.
fn move_to_dropped(stdb: &RelationalDB, tx: &mut MutTxId, table_id: TableId) -> anyhow::Result<()> {
    stdb.move_table_aside(tx, table_id, &NamespacePath::root().child(DROPPED))?;
    Ok(())
}

#[derive(Debug)]
pub struct InflightMigration<'def> {
    manual_data: ManualMigrateData<'def>,
    result: UpdateResult,
}

impl InflightMigration<'_> {
    pub fn migration_hash(&self) -> Hash {
        self.manual_data.hash
    }
    pub fn migration_id(&self) -> MigrationId {
        self.manual_data.id
    }
    pub fn migration_name(&self) -> &NamespacedIdentifier {
        &self.manual_data.name
    }

    pub fn finish(
        self,
        stdb: &RelationalDB,
        tx: &mut MutTxId,
        _logger: &dyn UpdateLogger,
    ) -> anyhow::Result<UpdateResult> {
        for (namespace, local) in std::iter::chain(self.manual_data.changed_tables, self.manual_data.removed_tables) {
            let table_name = namespace.child(DROPPED).join(local.clone());
            let table_id = stdb.table_id_from_name_mut(tx, &table_name)?.unwrap();
            stdb.drop_table(tx, table_id)?;
        }
        check_pending_outbox_calls(stdb, tx)?;
        Ok(self.result)
    }
}

/// Fails if a pending IDC call no longer has its outbox row.
///
/// The IDC actor sends each stream's calls in order, reading each from its outbox row,
/// and stops delivering if one is missing. Outbox rows can't be deleted, so a migration
/// that recreates an outbox table must copy every pending call with its message id,
/// and can't remove an outbox table with pending calls.
fn check_pending_outbox_calls(stdb: &RelationalDB, tx: &MutTxId) -> anyhow::Result<()> {
    let streams = stdb
        .iter_mut(tx, ST_OUTBOUND_STREAM_ID)?
        .map(|row| Ok(StOutboundStreamRow::try_from(row?)?))
        .collect::<anyhow::Result<Vec<_>>>()?;
    for stream in streams {
        assert!(stream.ack_prefix < stream.next_seq, "{stream:?}");
        let pending = stream.ack_prefix + 1..stream.next_seq;
        if pending.is_empty() {
            continue;
        }
        let outbox = match tx.schema_for_table(stream.outbox_table_id) {
            Ok(schema) if schema.outbox.is_some() => schema,
            _ => anyhow::bail!(
                "the migration removes an outbox table that still has {} pending calls",
                pending.end - pending.start
            ),
        };
        for seq in pending {
            let msg = stdb
                .outbound_msg_by_stream_seq(tx, stream.stream_id, seq)?
                .with_context(|| format!("IDC stream {} is missing pending sequence {seq}", stream.stream_id))?;
            let msg = StOutboundMsgRow::try_from(msg)?;
            anyhow::ensure!(
                stdb.outbox_row(tx, stream.outbox_table_id, msg.msg_id)?.is_some(),
                "the migration didn't copy pending call {} into the outbox table `{}`; \
                 copy every row of the dropped outbox table, keeping its message id",
                msg.msg_id,
                outbox.table_name,
            );
        }
    }
    Ok(())
}

/// Preserve durable IDC stream state when an outbox table is recreated during migration.
///
/// Destructive table changes allocate a new table id, but `st_outbound_stream`
/// is keyed by the outbox table id and receiver identity. Rewrite those rows to
/// the new table id so existing streams keep their stable stream ids, sequence
/// cursors, and ack prefixes.
fn rewrite_outbound_stream_outbox_table_id(
    stdb: &RelationalDB,
    tx: &mut MutTxId,
    old_table_id: TableId,
    new_table_id: TableId,
) -> anyhow::Result<()> {
    if old_table_id == new_table_id {
        return Ok(());
    }

    let stream_id_index = stdb
        .index_id_from_name_mut(tx, "st_outbound_stream_stream_id_idx_btree")?
        .context("st_outbound_stream stream_id index not found")?;
    let streams = stdb
        .iter_by_col_eq_mut(
            tx,
            ST_OUTBOUND_STREAM_ID,
            StOutboundStreamFields::OutboxTableId,
            &old_table_id.into(),
        )?
        .map(|row| row.and_then(StOutboundStreamRow::try_from))
        .collect::<Result<Vec<_>, _>>()?;

    for mut stream in streams {
        stream.outbox_table_id = new_table_id;
        stdb.update(tx, ST_OUTBOUND_STREAM_ID, stream_id_index, &bsatn::to_vec(&stream)?)?;
    }

    Ok(())
}

/// Creates the table for `table_def` in `stdb`.
pub fn create_table_from_def(
    stdb: &RelationalDB,
    tx: &mut MutTxId,
    module_def: &ModuleDef,
    table_def: &TableDef,
) -> anyhow::Result<()> {
    create_table_from_def_with_prefix(stdb, tx, module_def, table_def, &NamespacePath::root())
}

/// Creates a submodule table in `stdb`, applying the namespace to its canonical name.
/// `name_prefix` is the canonical namespace path the table is mounted under (e.g. `"my_lib."`);
/// aliases use `owning_def`'s accessor path instead (e.g. `"myLib."`).
pub fn create_table_from_def_with_prefix(
    stdb: &RelationalDB,
    tx: &mut MutTxId,
    owning_def: &ModuleDef,
    table_def: &TableDef,
    name_prefix: &NamespacePath,
) -> anyhow::Result<()> {
    let mut schema = TableSchema::from_module_def(owning_def, table_def, (), TableId::SENTINEL);
    if !name_prefix.is_empty() {
        // Store submodule tables under their namespaced *canonical* name, exactly as root
        // tables are stored. The accessor name lives on as a namespaced alias in
        // `st_table_accessor`, qualified by the *accessor* namespace: that is the name
        // module code resolves the table by (`ctx.db.myLib.myTable` looks up `myLib.myTable`).
        // It must not become the host's identity for the table, and it must not be dropped
        // (namespacing it keeps it unique across mounts that share a local name).
        let accessor_prefix = owning_def.accessor_path();
        schema.table_name = TableName::from(name_prefix.join(table_def.name.clone()));
        schema.alias = Some(accessor_prefix.join(table_def.accessor_name.clone()));

        // Apply the namespace to the scheduled reducer/procedure name so the scheduler can
        // resolve it via the namespaced reducer_by_name / procedure_by_name.
        if let Some(schedule) = &mut schema.schedule {
            // `ScheduleSchema::from_module_def` builds this from a `ScheduleDef`'s single
            // `Identifier`, so it has exactly one segment here; take the last rather than
            // asserting, so a nested mount can never panic mid-migration.
            let local_fn = schedule.function_name.local_name().clone();
            schedule.function_name = name_prefix.join(local_fn);
        }

        // Apply the namespace to index canonical names and aliases for global uniqueness.
        for index in &mut schema.indexes {
            index.index_name = name_prefix.join_raw(&index.index_name);
            index.alias = index.alias.as_ref().map(|alias| accessor_prefix.join_raw(alias));
        }

        // Same for constraint and sequence names.
        for constraint in &mut schema.constraints {
            constraint.constraint_name = name_prefix.join_raw(&constraint.constraint_name);
        }
        for sequence in &mut schema.sequences {
            sequence.sequence_name = name_prefix.join_raw(&sequence.sequence_name);
        }
    }
    stdb.create_table(tx, schema)
        .with_context(|| format!("failed to create table {}", name_prefix.join(table_def.name.clone())))?;
    Ok(())
}

/// Creates the table for `view_def` in `stdb`.
pub fn create_table_from_view_def(
    stdb: &RelationalDB,
    tx: &mut MutTxId,
    module_def: &ModuleDef,
    view_def: &ViewDef,
) -> anyhow::Result<()> {
    stdb.create_view(tx, module_def, view_def)
        .with_context(|| format!("failed to create table for view {}", view_def.name))?;
    Ok(())
}

/// Creates the table for a submodule `view_def` in `stdb`, applying the namespace prefix.
/// `name_prefix` is the dot-terminated namespace string (e.g. `"lib."`).
pub fn create_table_from_view_def_with_prefix(
    stdb: &RelationalDB,
    tx: &mut MutTxId,
    owning_def: &ModuleDef,
    view_def: &ViewDef,
    name_prefix: &NamespacePath,
) -> anyhow::Result<()> {
    stdb.create_view_with_prefix(tx, owning_def, view_def, name_prefix)
        .with_context(|| format!("failed to create table for view {}{}", name_prefix, view_def.name))?;
    Ok(())
}

#[cfg(test)]
mod test {
    use std::assert_matches;

    use super::*;
    use crate::relational_db::{
        open_snapshot_repo,
        tests_utils::{begin_mut_tx, insert, TestDB},
    };
    use spacetimedb_datastore::locking_tx_datastore::PendingSchemaChange;
    use spacetimedb_datastore::system_tables::{
        IdentityViaU256, StOutboundStreamRow, StTableAccessorRow, ST_EVENT_TABLE_ID, ST_OUTBOUND_STREAM_ID,
        ST_SCHEDULED_ID, ST_TABLE_ACCESSOR_ID,
    };
    use spacetimedb_lib::{
        db::raw_def::{
            v10::{ExplicitNames, RawMigrationDefV10, RawModuleDefV10Builder, RawModuleDefV10Section, RawSubmoduleV10},
            v9::{btree, direct, RawIndexAlgorithm, RawModuleDefV9Builder, TableAccess},
        },
        hash_value, Identity, ScheduleAt,
    };
    use spacetimedb_primitives::ColId;
    use spacetimedb_sats::{
        product, raw_identifier::RawIdentifier, AlgebraicType, AlgebraicType::U64, ProductType, ProductValue,
    };
    use spacetimedb_schema::auto_migrate::ponder_migrate;

    struct TestLogger;
    impl UpdateLogger for TestLogger {
        fn info(&self, _: &str) {}
    }

    #[test]
    fn rewrite_outbound_stream_outbox_table_id_preserves_stream_state() -> anyhow::Result<()> {
        let stdb = TestDB::durable()?;
        let mut tx = begin_mut_tx(&stdb);
        let old_table_id = TableId(100);
        let new_table_id = TableId(101);

        let stream = StOutboundStreamRow {
            stream_id: 1,
            outbox_table_id: old_table_id,
            target_identity: IdentityViaU256(Identity::ONE),
            next_seq: 7,
            ack_prefix: 3,
        };
        stdb.insert(&mut tx, ST_OUTBOUND_STREAM_ID, &bsatn::to_vec(&stream)?)?;

        rewrite_outbound_stream_outbox_table_id(&stdb, &mut tx, old_table_id, new_table_id)?;

        let rows = stdb
            .iter_mut(&tx, ST_OUTBOUND_STREAM_ID)?
            .map(|row| row.and_then(StOutboundStreamRow::try_from))
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(
            rows,
            [StOutboundStreamRow {
                outbox_table_id: new_table_id,
                ..stream
            }]
        );
        Ok(())
    }

    #[test]
    fn update_db_repro_2761() -> anyhow::Result<()> {
        let auth_ctx = AuthCtx::for_testing();
        let stdb = TestDB::durable()?;

        // Define the old and new modules, the latter with the index on `b`.
        let define_p = |builder: &mut RawModuleDefV9Builder| {
            builder
                .build_table_with_new_type("p", [("x", U64), ("y", U64)], true)
                .with_unique_constraint(0)
                .with_unique_constraint(1)
                .with_index(btree(0), "idx_x")
                .with_index(btree(1), "idx_y")
                .with_access(TableAccess::Public)
                .finish()
        };
        let define_t = |builder: &mut RawModuleDefV9Builder, with_index| {
            let builder = builder
                .build_table_with_new_type("t", [("a", U64), ("b", U64)], true)
                .with_access(TableAccess::Public);

            let builder = if with_index {
                builder.with_index(btree(1), "idx_b")
            } else {
                builder
            };

            builder.finish()
        };
        let module_def = |with_index| -> ModuleDef {
            let mut builder = RawModuleDefV9Builder::new();
            define_p(&mut builder);
            define_t(&mut builder, with_index);
            builder
                .finish()
                .try_into()
                .expect("builder should create a valid database definition")
        };

        let old = module_def(false);
        let new = module_def(true);

        // Create tables for `old`.
        let mut tx = begin_mut_tx(&stdb);
        for def in old.tables() {
            create_table_from_def(&stdb, &mut tx, &old, def)?;
        }

        // Write two rows to `t`
        // that would cause a unique constraint violation if `idx_b` was unique.
        let t_id = stdb
            .table_id_from_name_mut(&tx, "t")?
            .expect("there should be a table with name `t`");
        insert(&stdb, &mut tx, t_id, &product![0u64, 42u64])?;
        insert(&stdb, &mut tx, t_id, &product![1u64, 42u64])?;
        stdb.commit_tx(tx)?;

        // Try to update the db.
        let mut tx = begin_mut_tx(&stdb);
        let plan = ponder_migrate(&old, &new)?;
        let res = update_database(&stdb, &mut tx, auth_ctx, plan, &TestLogger)?;
        assert_matches!(res, UpdateStep::Done(UpdateResult::Success));

        // Expect the schema change.
        let idx_b_id = stdb
            .index_id_from_name(&tx, "t_b_idx_btree")?
            .expect("there should be an index named `idx_b`");
        assert!(matches!(
            tx.pending_schema_changes(),
            [PendingSchemaChange::IndexAdded(tid, iid, None)]
                if *tid == t_id && *iid == idx_b_id
        ));

        Ok(())
    }

    #[test]
    fn update_db_change_index_source_name_updates_lookup_and_persists() -> anyhow::Result<()> {
        let auth_ctx = AuthCtx::for_testing();
        let stdb = TestDB::durable()?;

        fn module_def(table_source_name: &str, index_source_name: &str) -> ModuleDef {
            let mut builder = RawModuleDefV10Builder::new();
            builder
                .build_table_with_new_type(
                    table_source_name.to_owned(),
                    ProductType::from([("id", U64), ("emailAddress", AlgebraicType::String)]),
                    true,
                )
                .with_access(TableAccess::Public)
                .with_index(btree(1), index_source_name.to_owned(), "emailAddress")
                .finish();

            if table_source_name != "users" {
                let mut explicit_names = ExplicitNames::default();
                explicit_names.insert_table(table_source_name.to_owned(), "users");
                builder.add_explicit_names(explicit_names);
            }

            builder
                .finish()
                .try_into()
                .expect("builder should create a valid database definition")
        }

        let old_source_name = "users_emailAddress_idx_btree";
        let new_source_name = "appUsers_emailAddress_idx_btree";
        let old = module_def("users", old_source_name);
        let new = module_def("appUsers", new_source_name);

        let mut tx = begin_mut_tx(&stdb);
        for def in old.tables() {
            create_table_from_def(&stdb, &mut tx, &old, def)?;
        }
        stdb.commit_tx(tx)?;

        let tx = begin_mut_tx(&stdb);
        let table_id = stdb
            .table_id_from_name_mut(&tx, "users")?
            .expect("there should be a table named users");
        let table_schema = stdb.schema_for_table_mut(&tx, table_id)?;
        let index_schema = table_schema
            .indexes
            .first()
            .expect("there should be a single index")
            .clone();
        let canonical_index_name = index_schema.index_name.to_string();
        let index_id = index_schema.index_id;
        assert_eq!(stdb.index_id_from_name_mut(&tx, old_source_name)?, Some(index_id));
        assert_eq!(stdb.index_id_from_name_mut(&tx, new_source_name)?, None);
        assert_eq!(stdb.index_id_from_name_mut(&tx, &canonical_index_name)?, Some(index_id));
        drop(tx);

        let plan = ponder_migrate(&old, &new)?;
        let root = NamespacePath::root();
        let index_name = RawIdentifier::new(canonical_index_name.as_str());
        assert!(
            plan.steps
                .contains(&AutoMigrateStep::ChangeIndexSourceName((&root, &index_name))),
            "plan steps: {:?}",
            plan.steps
        );
        assert!(
            !plan.steps.contains(&AutoMigrateStep::RemoveIndex((&root, &index_name))),
            "plan steps: {:?}",
            plan.steps
        );
        assert!(
            !plan.steps.contains(&AutoMigrateStep::AddIndex((&root, &index_name))),
            "plan steps: {:?}",
            plan.steps
        );
        let mut tx = begin_mut_tx(&stdb);
        let res = update_database(&stdb, &mut tx, auth_ctx, plan, &TestLogger)?;
        assert_matches!(res, UpdateStep::Done(UpdateResult::Success));

        assert_eq!(stdb.index_id_from_name_mut(&tx, old_source_name)?, None);
        assert_eq!(stdb.index_id_from_name_mut(&tx, new_source_name)?, Some(index_id));
        assert_eq!(stdb.index_id_from_name_mut(&tx, &canonical_index_name)?, Some(index_id));
        assert!(
            tx.pending_schema_changes().iter().any(|change| matches!(
                change,
                PendingSchemaChange::IndexAlterSourceName(tid, iid, Some(old_alias))
                    if *tid == table_id && *iid == index_id && old_alias.as_ref() == old_source_name
            )),
            "pending schema changes: {:?}",
            tx.pending_schema_changes()
        );
        stdb.commit_tx(tx)?;

        let stdb = stdb.reopen()?;
        let tx = begin_mut_tx(&stdb);
        assert_eq!(stdb.index_id_from_name_mut(&tx, old_source_name)?, None);
        assert_eq!(stdb.index_id_from_name_mut(&tx, new_source_name)?, Some(index_id));
        assert_eq!(stdb.index_id_from_name_mut(&tx, &canonical_index_name)?, Some(index_id));

        Ok(())
    }

    #[test]
    fn update_db_add_outbox_requires_manual_migration() -> anyhow::Result<()> {
        fn module_def(outbox: bool) -> ModuleDef {
            let mut builder = RawModuleDefV10Builder::new();
            builder
                .build_table_with_new_type(
                    "outbound_pings",
                    ProductType::from([
                        ("msg_id", U64),
                        ("target", AlgebraicType::identity()),
                        ("payload", AlgebraicType::String),
                    ]),
                    true,
                )
                .with_auto_inc_primary_key(0)
                .with_index_no_accessor_name(direct(0), "outbound_pings_msg_id_idx_btree")
                .finish();

            if outbox {
                builder.add_outbox(
                    "outbound_pings",
                    "receive_ping",
                    ColId(1),
                    [ColId(2)],
                    Option::<&str>::None,
                    spacetimedb_lib::hash_bytes(b"test-signature"),
                );
            }

            builder
                .finish()
                .try_into()
                .expect("builder should create a valid database definition")
        }

        let old = module_def(false);
        let new = module_def(true);

        assert!(ponder_migrate(&old, &new).is_err());

        Ok(())
    }

    #[test]
    fn update_db_add_column_and_change_outbox_on_result() -> anyhow::Result<()> {
        let auth_ctx = AuthCtx::for_testing();
        let stdb = TestDB::durable()?;

        fn module_def(with_extra_column: bool, on_result: Option<&'static str>) -> ModuleDef {
            let columns = if with_extra_column {
                ProductType::from([
                    ("msg_id", U64),
                    ("target", AlgebraicType::identity()),
                    ("payload", AlgebraicType::String),
                    ("priority", AlgebraicType::U32),
                ])
            } else {
                ProductType::from([
                    ("msg_id", U64),
                    ("target", AlgebraicType::identity()),
                    ("payload", AlgebraicType::String),
                ])
            };

            let mut builder = RawModuleDefV10Builder::new();
            let table = builder
                .build_table_with_new_type("outbound_pings", columns, true)
                .with_auto_inc_primary_key(0)
                .with_index_no_accessor_name(direct(0), "outbound_pings_msg_id_idx_btree");
            let table = if with_extra_column {
                table.with_default_column_value(3, AlgebraicValue::U32(0))
            } else {
                table
            };
            let row_type = table.finish();

            if let Some(on_result) = on_result {
                builder.add_reducer(
                    on_result,
                    ProductType::from([
                        ("row", row_type.into()),
                        (
                            "result",
                            AlgebraicType::result(AlgebraicType::unit(), AlgebraicType::String),
                        ),
                    ]),
                );
            }
            builder.add_outbox(
                "outbound_pings",
                "receive_ping",
                ColId(1),
                [ColId(2)],
                on_result,
                spacetimedb_lib::hash_bytes(b"test-signature"),
            );

            builder
                .finish()
                .try_into()
                .expect("builder should create a valid database definition")
        }

        let old = module_def(false, None);
        let new = module_def(true, Some("on_ping_result"));
        let root = NamespacePath::root();
        let table_name = Identifier::new_unsafe_assume_valid("outbound_pings".into());

        let mut tx = begin_mut_tx(&stdb);
        for def in old.tables() {
            create_table_from_def(&stdb, &mut tx, &old, def)?;
        }
        stdb.commit_tx(tx)?;

        let plan = ponder_migrate(&old, &new)?;
        assert!(
            plan.steps.contains(&AutoMigrateStep::AddColumns((&root, &table_name))),
            "plan steps: {:?}",
            plan.steps
        );
        assert!(
            plan.steps
                .contains(&AutoMigrateStep::ChangeOutbox((&root, &table_name))),
            "plan steps: {:?}",
            plan.steps
        );

        let mut tx = begin_mut_tx(&stdb);
        let res = update_database(&stdb, &mut tx, auth_ctx, plan, &TestLogger)?;
        assert!(matches!(res, UpdateStep::Done(UpdateResult::RequiresClientDisconnect)));

        let table_id = stdb
            .table_id_from_name_mut(&tx, "outbound_pings")?
            .expect("there should be a table named outbound_pings");
        let schema = stdb.schema_for_table_mut(&tx, table_id)?;
        assert_eq!(schema.columns.len(), 4);
        let outbox = schema.outbox.as_ref().expect("outbox metadata should be present");
        assert_eq!(outbox.on_result_reducer.as_deref(), Some("on_ping_result"));

        let row = bsatn::to_vec(&product![
            0u64,
            IdentityViaU256(Identity::ONE),
            "after-combined-migration",
            1u32
        ])?;
        let (_, _, insert_flags) = stdb.insert(&mut tx, table_id, &row)?;
        assert!(insert_flags.is_outbox_table);

        Ok(())
    }

    /// `outbound_pings(msg_id, target, payload)`, an outbox for `receive_ping(payload)` if `outbox`.
    /// A migration's `dropped` module declares it as a plain table.
    fn outbox_module(payload: AlgebraicType, outbox: bool) -> RawModuleDefV10Builder {
        let mut builder = RawModuleDefV10Builder::new();
        builder
            .build_table_with_new_type(
                "outbound_pings",
                ProductType::from([
                    ("msg_id", U64),
                    ("target", AlgebraicType::identity()),
                    ("payload", payload),
                ]),
                true,
            )
            .with_auto_inc_primary_key(0)
            .with_index_no_accessor_name(direct(0), "outbound_pings_msg_id_idx_btree")
            .finish();
        if outbox {
            builder.add_outbox(
                "outbound_pings",
                "receive_ping",
                ColId(1),
                [ColId(2)],
                Option::<&str>::None,
                spacetimedb_lib::hash_bytes(b"test-signature"),
            );
        }
        builder
    }

    /// Inserts a call into an outbox table, as a reducer does.
    fn insert_outbox_call(
        stdb: &TestDB,
        tx: &mut MutTxId,
        table_id: TableId,
        row: ProductValue,
    ) -> anyhow::Result<StOutboundMsgRow> {
        let (_, row_ref, flags) = stdb.insert(tx, table_id, &bsatn::to_vec(&row)?)?;
        assert!(flags.is_outbox_table);
        let ptr = row_ref.pointer();
        Ok(tx.record_outbox_insert(table_id, ptr)?)
    }

    /// A manual migration that recreates an outbox table keeps its IDC streams and their pending
    /// calls, which the migration copies with their message ids. Leaving one behind fails it.
    #[test]
    fn manual_migration_keeps_pending_outbox_calls() -> anyhow::Result<()> {
        let module_v1: ModuleDef = outbox_module(AlgebraicType::U32, true).finish().try_into()?;
        let module_v2: ModuleDef = {
            let mut b = outbox_module(U64, true);
            b.add_migration(RawMigrationDefV10 {
                schema_hash: hash_value(&module_v1),
                name: "migrate".into(),
                dropped: outbox_module(AlgebraicType::U32, false).finish(),
            });
            b.finish().try_into()?
        };
        let stdb = TestDB::durable()?;
        let target = IdentityViaU256(Identity::ONE);
        let mut tx = begin_mut_tx(&stdb);
        for def in module_v1.tables() {
            create_table_from_def(&stdb, &mut tx, &module_v1, def)?;
        }
        let old_id = stdb
            .table_id_from_name_mut(&tx, "outbound_pings")?
            .expect("outbox should exist");
        let pending = [
            insert_outbox_call(&stdb, &mut tx, old_id, product![0u64, target, 10u32])?,
            insert_outbox_call(&stdb, &mut tx, old_id, product![0u64, target, 11u32])?,
        ];
        stdb.commit_tx(tx)?;
        let stream_id = pending[0].stream_id;
        assert_eq!(
            pending.iter().map(|m| (m.msg_id, m.seq)).collect::<Vec<_>>(),
            [(1, 1), (2, 2)]
        );

        for copy in [false, true] {
            let mut tx = begin_mut_tx(&stdb);
            let plan = ponder_migrate(&module_v1, &module_v2)?;
            let UpdateStep::RunManual(migration) =
                update_database(&stdb, &mut tx, AuthCtx::for_testing(), plan, &TestLogger)?
            else {
                panic!("expected a manual migration");
            };
            let new_id = stdb
                .table_id_from_name_mut(&tx, "outbound_pings")?
                .expect("outbox should exist");
            assert_ne!(new_id, old_id);
            let stream = stdb
                .st_outbound_stream_by_id(&tx, stream_id)?
                .expect("stream should exist");
            assert_eq!(stream.outbox_table_id, new_id);

            if !copy {
                let error = migration.finish(&stdb, &mut tx, &TestLogger).unwrap_err().to_string();
                assert!(error.contains("didn't copy pending call 1"), "{error}");
                let _ = stdb.rollback_mut_tx(tx);
                let tx = begin_mut_tx(&stdb);
                let stream = stdb
                    .st_outbound_stream_by_id(&tx, stream_id)?
                    .expect("stream should exist");
                assert_eq!(stream.outbox_table_id, old_id);
                continue;
            }

            // Copying a call with its message id finds its existing place in the stream.
            for (msg, payload) in pending.iter().zip([10u64, 11]) {
                let copied = insert_outbox_call(&stdb, &mut tx, new_id, product![msg.msg_id, target, payload])?;
                assert_eq!(
                    (copied.stream_id, copied.msg_id, copied.seq),
                    (stream_id, msg.msg_id, msg.seq)
                );
            }
            assert_matches!(
                migration.finish(&stdb, &mut tx, &TestLogger)?,
                UpdateResult::Success | UpdateResult::RequiresClientDisconnect
            );
            let stream = stdb
                .st_outbound_stream_by_id(&tx, stream_id)?
                .expect("stream should exist");
            assert_eq!((stream.ack_prefix, stream.next_seq), (0, 3));
            let row = stdb
                .outbox_row(&tx, new_id, 1)?
                .expect("pending call should be in the new outbox");
            assert_eq!(row.elements[2], AlgebraicValue::U64(10));
            stdb.commit_tx(tx)?;
        }
        Ok(())
    }

    /// Regression test for #3934: removing a primary key annotation and then
    /// re-publishing causes "Primary key mismatch" on the NEXT publish.
    #[test]
    fn update_db_remove_primary_key_issue_3934() -> anyhow::Result<()> {
        let auth_ctx = AuthCtx::for_testing();
        let stdb = TestDB::durable()?;

        // Step 1: Table with a primary key (requires unique constraint + index).
        let module_v1: ModuleDef = {
            let mut builder = RawModuleDefV9Builder::new();
            builder
                .build_table_with_new_type("person", [("name", AlgebraicType::String)], true)
                .with_primary_key(0)
                .with_unique_constraint(0)
                .with_index(btree(0), "person_name_idx")
                .with_access(TableAccess::Public)
                .finish();
            let raw: ModuleDef = builder.finish().try_into().expect("valid module def");
            raw
        };

        // Step 2: Same table, but primary key removed.
        let module_v2: ModuleDef = {
            let mut builder = RawModuleDefV9Builder::new();
            builder
                .build_table_with_new_type("person", [("name", AlgebraicType::String)], true)
                .with_access(TableAccess::Public)
                .finish();
            let raw: ModuleDef = builder.finish().try_into().expect("valid module def");
            raw
        };

        // Step 3: Trivially different module (same as v2, simulates "change anything").
        let module_v3 = {
            let mut builder = RawModuleDefV9Builder::new();
            builder
                .build_table_with_new_type("person", [("name", AlgebraicType::String)], true)
                .with_access(TableAccess::Public)
                .finish();
            builder.add_reducer("noop", spacetimedb_sats::ProductType::unit(), None);
            let raw: ModuleDef = builder.finish().try_into().expect("valid module def");
            raw
        };

        // Publish v1.
        let mut tx = begin_mut_tx(&stdb);
        for def in module_v1.tables() {
            create_table_from_def(&stdb, &mut tx, &module_v1, def)?;
        }
        stdb.commit_tx(tx)?;

        // Migrate v1 → v2 (remove primary key). Should succeed.
        let mut tx = begin_mut_tx(&stdb);
        let plan = ponder_migrate(&module_v1, &module_v2)?;
        let res = update_database(&stdb, &mut tx, auth_ctx.clone(), plan, &TestLogger)?;
        assert_matches!(res, UpdateStep::Done(UpdateResult::Success), "v1 → v2 migration failed");
        stdb.commit_tx(tx)?;

        // Migrate v2 → v3 (trivial change). This is where #3934 crashes.
        let mut tx = begin_mut_tx(&stdb);
        let plan = ponder_migrate(&module_v2, &module_v3)?;
        let res = update_database(&stdb, &mut tx, auth_ctx, plan, &TestLogger)?;
        assert_matches!(
            res,
            UpdateStep::Done(UpdateResult::Success),
            "v2 → v3 migration failed (issue #3934)"
        );
        stdb.commit_tx(tx)?;

        Ok(())
    }

    fn empty_module() -> ModuleDef {
        RawModuleDefV9Builder::new()
            .finish()
            .try_into()
            .expect("empty module should be valid")
    }

    fn single_table_module() -> ModuleDef {
        let mut builder = RawModuleDefV9Builder::new();
        builder
            .build_table_with_new_type("droppable", [("id", U64)], true)
            .with_access(TableAccess::Public)
            .finish();
        builder
            .finish()
            .try_into()
            .expect("should be a valid module definition")
    }

    fn event_table_module(product_type: ProductType) -> ModuleDef {
        let mut builder = RawModuleDefV10Builder::new();
        builder
            .build_table_with_new_type("events", product_type, true)
            .with_event(true)
            .with_access(TableAccess::Public)
            .finish();
        builder
            .finish()
            .try_into()
            .expect("should be a valid module definition")
    }

    fn submodule_table_module(with_sub_objects: bool) -> ModuleDef {
        let mut sub = RawModuleDefV10Builder::new();
        let table = sub.build_table_with_new_type("sessions", ProductType::from([("id", U64)]), true);
        if with_sub_objects {
            table
                .with_index(btree(0), "sessions_id_idx", "sessions_id_idx")
                .with_unique_constraint(0)
                .with_column_sequence(0)
                .finish();
        } else {
            table.finish();
        }
        let mut root = RawModuleDefV10Builder::new().finish();
        root.sections
            .push(RawModuleDefV10Section::Submodules(vec![RawSubmoduleV10 {
                namespace: "lib".to_string(),
                module: sub.finish(),
            }]));
        root.try_into().expect("should be a valid module definition")
    }

    /// A submodule table whose source name differs from its canonical name.
    ///
    /// Under the V10 snake_case policy, source `"FruitBasket"` canonicalizes to
    /// `fruit_basket` while `accessor_name` keeps the raw `FruitBasket`.
    fn submodule_case_converted_module() -> ModuleDef {
        let mut sub = RawModuleDefV10Builder::new();
        sub.build_table_with_new_type("FruitBasket", ProductType::from([("id", U64)]), true)
            .finish();
        let mut root = RawModuleDefV10Builder::new().finish();
        root.sections
            .push(RawModuleDefV10Section::Submodules(vec![RawSubmoduleV10 {
                namespace: "lib".to_string(),
                module: sub.finish(),
            }]));
        root.try_into().expect("should be a valid module definition")
    }

    /// A submodule mounted under a camelCase accessor key, so the canonical namespace
    /// (`my_lib`) differs from the accessor namespace (`myLib`).
    fn submodule_case_converted_namespace_module() -> ModuleDef {
        let mut sub = RawModuleDefV10Builder::new();
        sub.build_table_with_new_type("FruitBasket", ProductType::from([("id", U64)]), true)
            .with_index(btree(0), "basket_id_idx", "basket_id_idx")
            .finish();
        let mut root = RawModuleDefV10Builder::new();
        root.add_submodule("myLib", sub.finish());
        root.finish().try_into().expect("should be a valid module definition")
    }

    /// Table and index aliases must be qualified by the *accessor* namespace, since that is
    /// the name module code resolves them by (`ctx.db.myLib.FruitBasket` looks up
    /// `myLib.FruitBasket`), while the canonical name is qualified by the canonical namespace.
    #[test]
    fn submodule_aliases_use_accessor_namespace() -> anyhow::Result<()> {
        let stdb = TestDB::durable()?;
        let module_def = submodule_case_converted_namespace_module();

        let (prefix, owning_def, table_def) = module_def
            .all_tables_with_prefix()
            .into_iter()
            .next()
            .expect("submodule table should exist");
        assert_eq!(prefix.to_string(), "my_lib.", "canonical namespace");
        assert_eq!(owning_def.accessor_path().to_string(), "myLib.", "accessor namespace");

        let mut tx = begin_mut_tx(&stdb);
        create_table_from_def_with_prefix(&stdb, &mut tx, owning_def, table_def, &prefix)?;

        let table_id = stdb
            .table_id_from_name_mut(&tx, "my_lib.fruit_basket")?
            .expect("table should be stored under its canonical namespace");
        assert!(
            stdb.table_id_from_name_mut(&tx, "myLib.fruit_basket")?.is_none(),
            "the accessor namespace must not qualify the canonical name"
        );
        // The alias resolves through the datastore's name-or-alias lookup, as the module does.
        assert_eq!(
            stdb.table_id_from_name_mut(&tx, "myLib.FruitBasket")?,
            Some(table_id),
            "accessor path + accessor name must resolve to the table"
        );

        let schema = stdb.schema_for_table_mut(&tx, table_id)?;
        assert_eq!(schema.alias.as_deref(), Some("myLib.FruitBasket"));
        let index = schema.indexes.first().expect("index should exist");
        assert!(
            index.index_name.starts_with("my_lib."),
            "index canonical name should be qualified by the canonical namespace: {}",
            index.index_name
        );
        assert_eq!(index.alias.as_deref(), Some("myLib.basket_id_idx"));

        stdb.commit_tx(tx)?;
        Ok(())
    }

    /// Submodule tables must be stored under their namespaced *canonical* name, with the
    /// accessor name kept as a namespaced alias -- exactly as root tables are.
    ///
    /// Storing the accessor name as the canonical name makes the host resolve tables by a
    /// name that only exists for client codegen, and discarding the alias loses the mapping
    /// codegen needs. Neither shows up when accessor == canonical, which is why this uses a
    /// case-converted name.
    #[test]
    fn submodule_table_is_stored_under_canonical_name() -> anyhow::Result<()> {
        let stdb = TestDB::durable()?;
        let module_def = submodule_case_converted_module();

        // Precondition: the two names really do differ, or this test proves nothing.
        let (prefix, owning_def, table_def) = module_def
            .all_tables_with_prefix()
            .into_iter()
            .next()
            .expect("submodule table should exist");
        assert_eq!(&*table_def.name, "fruit_basket", "canonical name");
        assert_eq!(&*table_def.accessor_name, "FruitBasket", "accessor name");

        let mut tx = begin_mut_tx(&stdb);
        create_table_from_def_with_prefix(&stdb, &mut tx, owning_def, table_def, &prefix)?;

        let table_id = stdb
            .table_id_from_name_mut(&tx, "lib.fruit_basket")?
            .expect("submodule table should be stored under its namespaced canonical name");

        // And the accessor name survives as a namespaced alias, so codegen can still resolve it.
        let schema = stdb.schema_for_table_mut(&tx, table_id)?;
        assert_eq!(
            schema.alias.as_deref(),
            Some("lib.FruitBasket"),
            "accessor name should be kept as a namespaced alias, not discarded"
        );

        stdb.commit_tx(tx)?;
        Ok(())
    }

    #[test]
    fn submodule_constraint_and_sequence_migration() -> anyhow::Result<()> {
        let auth_ctx = AuthCtx::for_testing();
        let stdb = TestDB::durable()?;

        let old = submodule_table_module(true);
        let new = submodule_table_module(false);

        let mut tx = begin_mut_tx(&stdb);
        for (prefix, owning_def, def) in old.all_tables_with_prefix() {
            create_table_from_def_with_prefix(&stdb, &mut tx, owning_def, def, &prefix)?;
        }
        stdb.commit_tx(tx)?;

        let mut tx = begin_mut_tx(&stdb);
        let table_id = stdb
            .table_id_from_name_mut(&tx, "lib.sessions")?
            .expect("submodule table should exist");
        let schema = stdb.schema_for_table_mut(&tx, table_id)?;
        assert!(!schema.constraints.is_empty());
        assert!(!schema.sequences.is_empty());
        assert!(
            schema.constraints.iter().all(|c| c.constraint_name.starts_with("lib.")),
            "constraint names should be namespace-prefixed: {:?}",
            schema.constraints
        );
        assert!(
            schema.sequences.iter().all(|s| s.sequence_name.starts_with("lib.")),
            "sequence names should be namespace-prefixed: {:?}",
            schema.sequences
        );

        // Removing the constraint and sequence must resolve them by their prefixed names.
        let plan = ponder_migrate(&old, &new)?;
        let _ = update_database(&stdb, &mut tx, auth_ctx.clone(), plan, &TestLogger)?;

        let schema = stdb.schema_for_table_mut(&tx, table_id)?;
        assert!(schema.constraints.is_empty(), "{:?}", schema.constraints);
        assert!(schema.sequences.is_empty(), "{:?}", schema.sequences);

        // And adding them back must store prefixed names again.
        let plan = ponder_migrate(&new, &old)?;
        let _ = update_database(&stdb, &mut tx, auth_ctx, plan, &TestLogger)?;

        let schema = stdb.schema_for_table_mut(&tx, table_id)?;
        assert!(
            !schema.constraints.is_empty() && schema.constraints.iter().all(|c| c.constraint_name.starts_with("lib.")),
            "{:?}",
            schema.constraints
        );
        assert!(
            !schema.sequences.is_empty() && schema.sequences.iter().all(|s| s.sequence_name.starts_with("lib.")),
            "{:?}",
            schema.sequences
        );

        Ok(())
    }

    fn view_module() -> ModuleDef {
        let mut builder = RawModuleDefV10Builder::new();
        let return_type_ref = builder.add_algebraic_type(
            [],
            "my_view_return_type",
            AlgebraicType::product([("a", AlgebraicType::U64)]),
            true,
        );
        builder.add_view(
            "my_view",
            0,
            true,
            true,
            ProductType::unit(),
            AlgebraicType::array(AlgebraicType::Ref(return_type_ref)),
        );
        builder.add_view_primary_key("my_view", ["a"]);
        builder
            .finish()
            .try_into()
            .expect("should be a valid module definition")
    }

    fn old_view_backing_schema(module_def: &ModuleDef) -> TableSchema {
        let view = module_def.view("my_view").unwrap();
        let mut schema = TableSchema::from_view_def_for_datastore(module_def, view);

        schema.columns.remove(0);
        for (pos, col) in schema.columns.iter_mut().enumerate() {
            col.col_pos = pos.into();
        }
        schema.indexes.clear();
        schema.constraints.clear();
        schema.reset();

        schema
    }

    fn create_backing_table(stdb: &TestDB, schema: TableSchema) -> anyhow::Result<()> {
        let mut tx = begin_mut_tx(stdb);
        stdb.create_table(&mut tx, schema)?;
        stdb.commit_tx(tx)?;
        Ok(())
    }

    #[test]
    fn stale_view_backing_schema_generates_startup_repair_plan() -> anyhow::Result<()> {
        let stdb = TestDB::durable()?;
        let module_def = view_module();
        create_backing_table(&stdb, old_view_backing_schema(&module_def))?;

        let plan = stale_view_backing_table_recreate_plan(&stdb, &module_def)?.expect("expected repair plan");

        let my_view = module_def.view("my_view").expect("view should exist").key();
        assert!(plan.steps.contains(&AutoMigrateStep::RemoveView(my_view)));
        assert!(plan.steps.contains(&AutoMigrateStep::AddView(my_view)));
        assert!(plan.steps.contains(&AutoMigrateStep::DisconnectAllUsers));
        assert!(!plan.steps.contains(&AutoMigrateStep::UpdateView(my_view)));

        Ok(())
    }

    /// A query view over an event table, which validation infers as an event view.
    fn event_view_module() -> ModuleDef {
        use spacetimedb_lib::db::view::QUERY_VIEW_RETURN_TAG;

        let mut builder = RawModuleDefV10Builder::new();
        let hit_ref = builder
            .build_table_with_new_type("hit", ProductType::from([("a", U64)]), true)
            .with_event(true)
            .finish();
        let query = AlgebraicType::product([(QUERY_VIEW_RETURN_TAG, AlgebraicType::Ref(hit_ref))]);
        builder.add_view("my_view", 0, true, true, ProductType::unit(), query);
        builder
            .finish()
            .try_into()
            .expect("should be a valid module definition")
    }

    #[test]
    fn event_flag_mismatch_generates_startup_repair_plan() -> anyhow::Result<()> {
        // (module, stored `is_event`, repair expected)
        for (module_def, stored_is_event, repair) in [
            (event_view_module(), false, true),
            (event_view_module(), true, false),
            (view_module(), true, true),
        ] {
            let view = module_def.view("my_view").unwrap();
            let stdb = TestDB::durable()?;
            let mut schema = TableSchema::from_view_def_for_datastore(&module_def, view);
            schema.is_event = stored_is_event;
            create_backing_table(&stdb, schema)?;

            let plan = stale_view_backing_table_recreate_plan(&stdb, &module_def)?;
            assert_eq!(plan.is_some(), repair, "{plan:#?}");
        }

        Ok(())
    }

    /// The flag is reloaded from `st_view_event` on reopen, so no repair follows.
    #[test]
    fn event_view_reopens_without_startup_repair() -> anyhow::Result<()> {
        let module_def = event_view_module();
        let stdb = TestDB::durable()?;
        let mut tx = begin_mut_tx(&stdb);
        let (_, table_id) = stdb.create_view(&mut tx, &module_def, module_def.view("my_view").unwrap())?;
        stdb.commit_tx(tx)?;

        let stdb = stdb.reopen()?;
        let schema = stdb.with_read_only(Workload::ForTests, |tx| stdb.schema_for_table(tx, table_id))?;
        assert!(schema.is_event);
        let plan = stale_view_backing_table_recreate_plan(&stdb, &module_def)?;
        assert!(plan.is_none(), "{plan:#?}");

        Ok(())
    }

    #[test]
    fn current_view_backing_schema_skips_startup_repair_plan() -> anyhow::Result<()> {
        let stdb = TestDB::durable()?;
        let module_def = view_module();
        let view = module_def.view("my_view").unwrap();
        let backing_schema = TableSchema::from_view_def_for_datastore(&module_def, view);
        create_backing_table(&stdb, backing_schema)?;

        let plan = stale_view_backing_table_recreate_plan(&stdb, &module_def)?;

        assert!(plan.is_none(), "{plan:#?}");

        Ok(())
    }

    enum TakeSnapshot {
        None,
        BeforeAutomigration,
    }

    fn take_snapshot(stdb: &TestDB) -> anyhow::Result<()> {
        let snapshot_repo = open_snapshot_repo(stdb.path().unwrap().snapshots(), Identity::ZERO, 0)?;
        stdb.take_snapshot(snapshot_repo.as_ref())?
            .expect("snapshot should succeed");
        Ok(())
    }

    fn with_snapshotting(manual: bool) -> anyhow::Result<TestDB> {
        Ok(if manual {
            TestDB::durable_without_snapshot_repo()?
        } else {
            TestDB::durable()?
        })
    }

    fn replay_event_table_schema_change(snapshot: TakeSnapshot) -> anyhow::Result<()> {
        let auth_ctx = AuthCtx::for_testing();
        let with_snapshot = matches!(snapshot, TakeSnapshot::BeforeAutomigration);
        let stdb = with_snapshotting(with_snapshot)?;

        let module_v1 = event_table_module(ProductType::from([
            ("old_payload", AlgebraicType::U64),
            ("payload", AlgebraicType::U64),
        ]));
        let module_v2 = event_table_module(ProductType::from([("payload", AlgebraicType::String)]));

        {
            let mut tx = begin_mut_tx(&stdb);
            for def in module_v1.tables() {
                create_table_from_def(&stdb, &mut tx, &module_v1, def)?;
            }
            stdb.commit_tx(tx)?;
        }

        if with_snapshot {
            take_snapshot(&stdb)?;
        }

        {
            let mut tx = begin_mut_tx(&stdb);
            let plan = ponder_migrate(&module_v1, &module_v2)?;
            let res = update_database(&stdb, &mut tx, auth_ctx, plan, &TestLogger)?;
            assert_matches!(res, UpdateStep::Done(UpdateResult::RequiresClientDisconnect));
            stdb.commit_tx(tx)?;
        }

        // Replay commitlog
        let stdb = stdb.reopen()?;
        let table_id = {
            let tx = begin_mut_tx(&stdb);
            let table_id = stdb
                .table_id_from_name_mut(&tx, "events")?
                .expect("`events` table should exist on reopen");
            let schema = stdb.schema_for_table_mut(&tx, table_id)?;

            assert!(schema.is_event);
            assert_eq!(schema.columns.len(), 1);
            assert_eq!(&*schema.columns[0].col_name, "payload");
            assert_eq!(schema.columns[0].col_type, AlgebraicType::String);
            assert_eq!(stdb.table_row_count_mut(&tx, table_id).unwrap_or(0), 0);
            table_id
        };

        // Insert row with the new schema
        let mut tx = begin_mut_tx(&stdb);
        insert(&stdb, &mut tx, table_id, &product!["hello"])?;
        stdb.commit_tx(tx)?;

        Ok(())
    }

    #[test]
    fn replay_event_table_schema_change_no_snapshot() -> anyhow::Result<()> {
        replay_event_table_schema_change(TakeSnapshot::None)
    }

    #[test]
    fn replay_event_table_schema_change_after_snapshot() -> anyhow::Result<()> {
        replay_event_table_schema_change(TakeSnapshot::BeforeAutomigration)
    }

    /// Regression test for replay of a dropped event table.
    ///
    /// Dropping an event table deletes its `st_table`, `st_column` and `st_event_table` rows
    /// in a single transaction. During replay, deletes are applied in ascending table id order,
    /// so the `st_table` row is deleted before the `st_column` rows,
    /// while the `st_event_table` row is still present.
    /// Replay of the `st_column` deletes therefore saw the table as an event table
    /// and tried to refresh its layout via `st_column_changed`,
    /// which failed with `Table with ID ... not found in st_table`,
    /// permanently preventing the database from reopening.
    fn replay_event_table_drop(snapshot: TakeSnapshot) -> anyhow::Result<()> {
        let auth_ctx = AuthCtx::for_testing();
        let with_snapshot = matches!(snapshot, TakeSnapshot::BeforeAutomigration);
        let stdb = with_snapshotting(with_snapshot)?;

        let module_v1 = event_table_module(ProductType::from([("payload", AlgebraicType::U64)]));
        let module_v2 = empty_module();

        // Publish v1 with the event table.
        {
            let mut tx = begin_mut_tx(&stdb);
            for def in module_v1.tables() {
                create_table_from_def(&stdb, &mut tx, &module_v1, def)?;
            }
            stdb.commit_tx(tx)?;
        }

        // Write an event row, so the commitlog also contains an insert into the table.
        {
            let mut tx = begin_mut_tx(&stdb);
            let table_id = stdb
                .table_id_from_name_mut(&tx, "events")?
                .expect("`events` table should exist");
            insert(&stdb, &mut tx, table_id, &product![42u64])?;
            stdb.commit_tx(tx)?;
        }

        if with_snapshot {
            take_snapshot(&stdb)?;
        }

        // Migrate v1 -> v2, dropping the event table.
        {
            let mut tx = begin_mut_tx(&stdb);
            let plan = ponder_migrate(&module_v1, &module_v2)?;
            let res = update_database(&stdb, &mut tx, auth_ctx, plan, &TestLogger)?;
            assert!(
                matches!(res, UpdateStep::Done(UpdateResult::RequiresClientDisconnect)),
                "removing a table should disconnect clients"
            );
            stdb.commit_tx(tx)?;
        }

        // The drop must also remove the table's `st_event_table` row,
        // rather than leaving it orphaned.
        {
            let tx = begin_mut_tx(&stdb);
            assert_eq!(
                stdb.table_row_count_mut(&tx, ST_EVENT_TABLE_ID).unwrap_or(0),
                0,
                "`st_event_table` should not contain rows for dropped tables"
            );
        }

        // Replay the commitlog. Prior to the fix, this failed with
        // `Table with ID ... not found in st_table`
        // while replaying the `st_column` deletes of the dropped event table.
        let stdb = stdb.reopen()?;
        let tx = begin_mut_tx(&stdb);
        assert!(
            stdb.table_id_from_name_mut(&tx, "events")?.is_none(),
            "`events` table should be gone after replaying the drop"
        );
        assert_eq!(
            stdb.table_row_count_mut(&tx, ST_EVENT_TABLE_ID).unwrap_or(0),
            0,
            "`st_event_table` should not contain rows for dropped tables after replay"
        );

        Ok(())
    }

    #[test]
    fn replay_event_table_drop_no_snapshot() -> anyhow::Result<()> {
        replay_event_table_drop(TakeSnapshot::None)
    }

    #[test]
    fn replay_event_table_drop_after_snapshot() -> anyhow::Result<()> {
        replay_event_table_drop(TakeSnapshot::BeforeAutomigration)
    }

    #[test]
    fn remove_empty_table_succeeds() -> anyhow::Result<()> {
        let auth_ctx = AuthCtx::for_testing();
        let stdb = TestDB::durable()?;

        let old = single_table_module();
        let new = empty_module();

        let mut tx = begin_mut_tx(&stdb);
        for def in old.tables() {
            create_table_from_def(&stdb, &mut tx, &old, def)?;
        }
        stdb.commit_tx(tx)?;

        let mut tx = begin_mut_tx(&stdb);
        let plan = ponder_migrate(&old, &new)?;
        let res = update_database(&stdb, &mut tx, auth_ctx, plan, &TestLogger)?;

        assert!(
            matches!(res, UpdateStep::Done(UpdateResult::RequiresClientDisconnect)),
            "removing a table should disconnect clients"
        );
        assert!(stdb.table_id_from_name_mut(&tx, "droppable")?.is_none());
        assert!(
            tx.pending_schema_changes()
                .iter()
                .any(|c| matches!(c, PendingSchemaChange::TableRemoved(..))),
            "dropping a table should produce a TableRemoved pending schema change: {:?}",
            tx.pending_schema_changes()
        );
        Ok(())
    }

    #[test]
    fn remove_nonempty_table_fails() -> anyhow::Result<()> {
        let auth_ctx = AuthCtx::for_testing();
        let stdb = TestDB::durable()?;

        let old = single_table_module();
        let new = empty_module();

        let mut tx = begin_mut_tx(&stdb);
        for def in old.tables() {
            create_table_from_def(&stdb, &mut tx, &old, def)?;
        }
        let table_id = stdb
            .table_id_from_name_mut(&tx, "droppable")?
            .expect("table should exist");
        insert(&stdb, &mut tx, table_id, &product![42u64])?;
        stdb.commit_tx(tx)?;

        let mut tx = begin_mut_tx(&stdb);
        let plan = ponder_migrate(&old, &new)?;
        let result = update_database(&stdb, &mut tx, auth_ctx, plan, &TestLogger);
        let err = result.expect_err("removing a non-empty table should fail");
        assert!(
            err.to_string().contains("table contains data"),
            "error should mention that the table contains data, got: {err}"
        );
        assert!(
            tx.pending_schema_changes().is_empty(),
            "failed migration should leave no pending schema changes: {:?}",
            tx.pending_schema_changes()
        );
        Ok(())
    }

    #[test]
    fn add_sequence_precheck_rejects_existing_column_max_value() -> anyhow::Result<()> {
        let auth_ctx = AuthCtx::for_testing();
        let stdb = TestDB::durable()?;

        let module_v1: ModuleDef = {
            let mut b = RawModuleDefV9Builder::new();
            b.build_table_with_new_type("seq_t", [("id", AlgebraicType::U8)], true)
                .with_access(TableAccess::Public)
                .finish();
            b.finish().try_into().expect("valid module v1")
        };

        let module_v2: ModuleDef = {
            let mut b = RawModuleDefV9Builder::new();
            b.build_table_with_new_type("seq_t", [("id", AlgebraicType::U8)], true)
                .with_column_sequence(0)
                .with_access(TableAccess::Public)
                .finish();
            b.finish().try_into().expect("valid module v2")
        };

        {
            let mut tx = begin_mut_tx(&stdb);
            for def in module_v1.tables() {
                create_table_from_def(&stdb, &mut tx, &module_v1, def)?;
            }
            let table_id = stdb.table_id_from_name_mut(&tx, "seq_t")?.expect("seq_t should exist");
            insert(&stdb, &mut tx, table_id, &product![u8::MAX])?;
            stdb.commit_tx(tx)?;
        }

        let mut tx = begin_mut_tx(&stdb);
        let plan = ponder_migrate(&module_v1, &module_v2)?;
        let err = update_database(&stdb, &mut tx, auth_ctx, plan, &TestLogger)
            .expect_err("adding a sequence over an existing max value should fail");
        assert!(
            err.to_string().contains("already has values in range"),
            "error should mention existing values in range, got: {err}"
        );

        Ok(())
    }

    /// Verifies that `autoinc` sequence survives a schema migration that adds a column,
    /// and is also correctly persisted across database replay.
    ///
    /// Flow:
    /// - Create v1 schema and consume a few sequence values.
    /// - Migrate to v2 (adds a column with a default).
    /// - Ensure next insert continues the sequence (no reset).
    /// - Reopen DB and verify allocation cursor is still preserved.
    #[test]
    fn auto_inc_sequence_survives_add_column_migration() -> anyhow::Result<()> {
        let auth_ctx = AuthCtx::for_testing();
        let stdb = TestDB::durable()?;

        // Define the old module that was before.
        let module_v1: ModuleDef = {
            let mut b = RawModuleDefV9Builder::new();
            b.build_table_with_new_type("seq_t", [("id", AlgebraicType::I64)], true)
                .with_auto_inc_primary_key(0)
                .with_index_no_accessor_name(RawIndexAlgorithm::BTree { columns: 0.into() })
                .with_access(TableAccess::Public)
                .finish();
            b.finish().try_into().expect("valid module v1")
        };

        // Define the module that we're migrating to.
        let module_v2: ModuleDef = {
            let mut b = RawModuleDefV9Builder::new();
            b.build_table_with_new_type(
                "seq_t",
                [("id", AlgebraicType::I64), ("payload", AlgebraicType::U64)],
                true,
            )
            .with_auto_inc_primary_key(0)
            .with_index_no_accessor_name(btree(0))
            .with_access(TableAccess::Public)
            .with_default_column_value(1, product![0u64].into())
            .finish();
            b.finish().try_into().expect("valid module v2")
        };

        // helper to insert + collect sorted ids
        let insert_and_collect_ids = |stdb: &TestDB, payload: AlgebraicValue| -> anyhow::Result<Vec<i64>> {
            let mut tx = begin_mut_tx(stdb);
            let table_id = stdb.table_id_from_name_mut(&tx, "seq_t")?.expect("seq_t should exist");

            insert(stdb, &mut tx, table_id, &payload)?;

            let mut ids = stdb
                .iter_mut(&tx, table_id)?
                .map(|r| r.unwrap().read_col::<i64>(0))
                .collect::<Result<Vec<_>, _>>()?;

            ids.sort();
            stdb.commit_tx(tx)?;
            Ok(ids)
        };

        // Create the old tables and insert two rows
        // that use the auto-inc sequence.
        {
            let mut tx = begin_mut_tx(&stdb);

            for def in module_v1.tables() {
                create_table_from_def(&stdb, &mut tx, &module_v1, def)?;
            }

            let table_id = stdb.table_id_from_name_mut(&tx, "seq_t")?.expect("seq_t should exist");

            insert(&stdb, &mut tx, table_id, &product![0i64])?;
            insert(&stdb, &mut tx, table_id, &product![0i64])?;

            stdb.commit_tx(tx)?;
        }

        // Successfully update the database to the new module.
        {
            let mut tx = begin_mut_tx(&stdb);

            let plan = ponder_migrate(&module_v1, &module_v2)?;
            let res = update_database(&stdb, &mut tx, auth_ctx, plan, &TestLogger)?;

            assert_matches!(
                res,
                UpdateStep::Done(UpdateResult::Success | UpdateResult::RequiresClientDisconnect)
            );

            stdb.commit_tx(tx)?;
        }

        // Check that the new table has reused the sequence
        // from the old table such that the last row has the value 3.
        {
            let ids = insert_and_collect_ids(&stdb, product![0i64, 99u64].into())?;
            assert!(
                ids.iter().last().unwrap() == &3,
                "expected id 3 after migration, got {ids:?}"
            );
        }

        // Check that we can replay.
        let stdb = stdb.reopen()?;

        // After replay, the allocation cursor should be preserved.
        // We only care that the next value is strictly higher than all the previous ones,
        // but we happen to get the value 4 here because we do not perform any sequence allocation batching.
        {
            let ids = insert_and_collect_ids(&stdb, product![0i64, 99u64].into())?;
            assert!(
                ids.iter().last().unwrap() == &4,
                "expected id 4 after reopen, got {ids:?}"
            );
        }

        Ok(())
    }

    /// `t_canonical(id: u64, value)` with accessor `t`, and an index on `id` whose source name
    /// `id` is stored as its alias.
    fn index_accessor_module(value: AlgebraicType) -> RawModuleDefV10Builder {
        let mut b = RawModuleDefV10Builder::new();
        b.build_table_with_new_type("t", ProductType::from([("id", U64), ("value", value)]), true)
            .with_index(btree(0), "id", "by_id")
            .finish();
        let mut explicit_names = ExplicitNames::default();
        explicit_names.insert_table("t", "t_canonical");
        b.add_explicit_names(explicit_names);
        b
    }

    /// A manual migration moves a changed table, its indexes and their accessors under
    /// `dropped`, so the migration can look up either table or index by name or accessor,
    /// and the new table keeps its accessor names after the dropped table is deleted.
    /// A rollback restores the old names.
    #[test]
    fn manual_migration_moves_changed_table_aside() -> anyhow::Result<()> {
        let module_v1: ModuleDef = index_accessor_module(AlgebraicType::U8).finish().try_into()?;
        let module_v2: ModuleDef = {
            let mut b = index_accessor_module(AlgebraicType::U32);
            b.add_migration(RawMigrationDefV10 {
                schema_hash: hash_value(&module_v1),
                name: "migrate".into(),
                dropped: index_accessor_module(AlgebraicType::U8).finish(),
            });
            b.finish().try_into()?
        };
        let stdb = TestDB::durable()?;
        let mut tx = begin_mut_tx(&stdb);
        for def in module_v1.tables() {
            create_table_from_def(&stdb, &mut tx, &module_v1, def)?;
        }
        let old_id = stdb
            .table_id_from_name_mut(&tx, "t_canonical")?
            .expect("t_canonical should exist");
        let old_schema = stdb.schema_for_table_mut(&tx, old_id)?;
        assert_eq!(old_schema.alias.as_deref(), Some("t"));
        let old_index = old_schema.indexes[0].clone();
        assert_eq!(old_index.alias.as_deref(), Some("id"));
        let index_name = old_index.index_name.to_string();
        stdb.commit_tx(tx)?;

        let table_accessors = |tx: &MutTxId| -> anyhow::Result<Vec<String>> {
            stdb.iter_mut(tx, ST_TABLE_ACCESSOR_ID)?
                .map(|r| Ok(StTableAccessorRow::try_from(r?)?.table_name.to_string()))
                .collect()
        };
        assert_eq!(table_accessors(&begin_mut_tx(&stdb))?, ["t_canonical"]);

        for commit in [false, true] {
            let mut tx = begin_mut_tx(&stdb);
            let plan = ponder_migrate(&module_v1, &module_v2)?;
            let UpdateStep::RunManual(migration) =
                update_database(&stdb, &mut tx, AuthCtx::for_testing(), plan, &TestLogger)?
            else {
                panic!("expected a manual migration");
            };
            let new_id = stdb
                .table_id_from_name_mut(&tx, "t_canonical")?
                .expect("t_canonical should exist");
            assert_ne!(new_id, old_id);
            assert_eq!(stdb.table_id_from_name_mut(&tx, "dropped.t_canonical")?, Some(old_id));
            let moved_schema = stdb.schema_for_table_mut(&tx, old_id)?;
            assert_eq!(moved_schema.table_name.to_string(), "dropped.t_canonical");
            assert_eq!(moved_schema.alias.as_deref(), Some("dropped.t"));
            assert_eq!(
                moved_schema.indexes[0].index_name.to_string(),
                format!("dropped.{index_name}")
            );
            assert_eq!(moved_schema.indexes[0].alias.as_deref(), Some("dropped.id"));
            assert_eq!(moved_schema.columns, old_schema.columns);

            // Each table resolves by its accessor: the module looks up `dropped.<accessor>`.
            assert_eq!(tx.table_id_from_name_or_alias("t")?, Some(new_id));
            assert_eq!(tx.table_id_from_name_or_alias("dropped.t")?, Some(old_id));
            assert_eq!(table_accessors(&tx)?.len(), 2);

            // Each table's index resolves to that table's index, and the accessor to the new one.
            let new_index_id = stdb.schema_for_table_mut(&tx, new_id)?.indexes[0].index_id;
            assert_ne!(new_index_id, old_index.index_id);
            assert_eq!(stdb.index_id_from_name_mut(&tx, &index_name)?, Some(new_index_id));
            assert_eq!(
                stdb.index_id_from_name_mut(&tx, &format!("dropped.{index_name}"))?,
                Some(old_index.index_id)
            );
            assert_eq!(tx.index_id_from_name_or_alias("id")?, Some(new_index_id));
            assert_eq!(tx.index_id_from_name_or_alias("dropped.id")?, Some(old_index.index_id));

            if commit {
                assert_matches!(
                    migration.finish(&stdb, &mut tx, &TestLogger)?,
                    UpdateResult::Success | UpdateResult::RequiresClientDisconnect
                );
                assert_eq!(stdb.table_id_from_name_mut(&tx, "dropped.t_canonical")?, None);
                assert_eq!(tx.table_id_from_name_or_alias("dropped.t")?, None);
                assert_eq!(tx.table_id_from_name_or_alias("t")?, Some(new_id));
                assert_eq!(tx.index_id_from_name_or_alias("dropped.id")?, None);
                assert_eq!(tx.index_id_from_name_or_alias("id")?, Some(new_index_id));
                assert_eq!(table_accessors(&tx)?, ["t_canonical"]);
                stdb.commit_tx(tx)?;
            } else {
                let _ = stdb.rollback_mut_tx(tx);
                let tx = begin_mut_tx(&stdb);
                assert_eq!(stdb.table_id_from_name_mut(&tx, "t_canonical")?, Some(old_id));
                assert_eq!(stdb.table_id_from_name_mut(&tx, "dropped.t_canonical")?, None);
                assert_eq!(tx.table_id_from_name_or_alias("dropped.t")?, None);
                assert_eq!(tx.table_id_from_name_or_alias("t")?, Some(old_id));
                let schema = stdb.schema_for_table_mut(&tx, old_id)?;
                assert_eq!(schema, old_schema);
                assert_eq!(tx.index_id_from_name_or_alias("dropped.id")?, None);
                assert_eq!(tx.index_id_from_name_or_alias("id")?, Some(old_index.index_id));
                assert_eq!(table_accessors(&tx)?, ["t_canonical"]);
            }
        }
        Ok(())
    }

    /// A manual migration can't remove an outbox table that still has pending calls, since the
    /// IDC actor would stop delivering its stream. Rolling back restores the table and its calls.
    #[test]
    fn manual_migration_rejects_removing_outbox_with_pending_calls() -> anyhow::Result<()> {
        let other_table = |b: &mut RawModuleDefV10Builder| {
            b.build_table_with_new_type("other", ProductType::from([("x", U64)]), true)
                .finish();
        };
        let module_v1: ModuleDef = {
            let mut b = outbox_module(AlgebraicType::U32, true);
            other_table(&mut b);
            b.finish().try_into()?
        };
        let module_v2: ModuleDef = {
            let mut b = RawModuleDefV10Builder::new();
            other_table(&mut b);
            b.add_migration(RawMigrationDefV10 {
                schema_hash: hash_value(&module_v1),
                name: "migrate".into(),
                dropped: outbox_module(AlgebraicType::U32, false).finish(),
            });
            b.finish().try_into()?
        };
        let stdb = TestDB::durable()?;
        let target = IdentityViaU256(Identity::ONE);
        let mut tx = begin_mut_tx(&stdb);
        for def in module_v1.tables() {
            create_table_from_def(&stdb, &mut tx, &module_v1, def)?;
        }
        let old_id = stdb
            .table_id_from_name_mut(&tx, "outbound_pings")?
            .expect("outbox should exist");
        let pending = insert_outbox_call(&stdb, &mut tx, old_id, product![0u64, target, 10u32])?;
        stdb.commit_tx(tx)?;

        let mut tx = begin_mut_tx(&stdb);
        let plan = ponder_migrate(&module_v1, &module_v2)?;
        let UpdateStep::RunManual(migration) =
            update_database(&stdb, &mut tx, AuthCtx::for_testing(), plan, &TestLogger)?
        else {
            panic!("expected a manual migration");
        };
        // The migration can still read the removed outbox.
        assert_eq!(stdb.table_id_from_name_mut(&tx, "outbound_pings")?, None);
        assert_eq!(
            stdb.table_id_from_name_mut(&tx, "dropped.outbound_pings")?,
            Some(old_id)
        );
        let error = migration.finish(&stdb, &mut tx, &TestLogger).unwrap_err().to_string();
        assert!(
            error.contains("removes an outbox table that still has 1 pending calls"),
            "{error}"
        );
        let _ = stdb.rollback_mut_tx(tx);

        let tx = begin_mut_tx(&stdb);
        assert_eq!(stdb.table_id_from_name_mut(&tx, "outbound_pings")?, Some(old_id));
        assert_eq!(stdb.table_id_from_name_mut(&tx, "dropped.outbound_pings")?, None);
        assert!(stdb.schema_for_table_mut(&tx, old_id)?.outbox.is_some());
        let stream = stdb
            .st_outbound_stream_by_id(&tx, pending.stream_id)?
            .expect("stream should exist");
        assert_eq!(stream.outbox_table_id, old_id);
        let row = stdb
            .outbox_row(&tx, old_id, pending.msg_id)?
            .expect("the pending call should still be in the outbox");
        assert_eq!(row.elements[2], AlgebraicValue::U32(10));
        Ok(())
    }

    /// `ticks(scheduled_id, scheduled_at[, extra: u32])`, scheduled to call `tick` if `scheduled`.
    /// A migration's `dropped` module declares it as a plain table.
    fn scheduled_module(extra: bool, scheduled: bool) -> RawModuleDefV10Builder {
        let mut b = RawModuleDefV10Builder::new();
        let schedule_at = b.add_type::<ScheduleAt>();
        let columns = if extra {
            ProductType::from([
                ("scheduled_id", U64),
                ("scheduled_at", schedule_at),
                ("extra", AlgebraicType::U32),
            ])
        } else {
            ProductType::from([("scheduled_id", U64), ("scheduled_at", schedule_at)])
        };
        let row_type = b
            .build_table_with_new_type("ticks", columns, true)
            .with_auto_inc_primary_key(0)
            .with_index_no_accessor_name(btree(0), "ticks_scheduled_id_idx_btree")
            .finish();
        if scheduled {
            b.add_reducer("tick", ProductType::from([("row", row_type.into())]));
            b.add_schedule("ticks", 1, "tick");
        }
        b
    }

    /// A manual migration that recreates a scheduled table moves the schedule to the new table:
    /// after it, only the new table is scheduled. A rollback keeps the old table's schedule.
    #[test]
    fn manual_migration_moves_schedule_to_new_table() -> anyhow::Result<()> {
        let module_v1: ModuleDef = scheduled_module(false, true).finish().try_into()?;
        let module_v2: ModuleDef = {
            let mut b = scheduled_module(true, true);
            b.add_migration(RawMigrationDefV10 {
                schema_hash: hash_value(&module_v1),
                name: "migrate".into(),
                dropped: scheduled_module(false, false).finish(),
            });
            b.finish().try_into()?
        };
        let stdb = TestDB::durable()?;
        let mut tx = begin_mut_tx(&stdb);
        for def in module_v1.tables() {
            create_table_from_def(&stdb, &mut tx, &module_v1, def)?;
        }
        let old_id = stdb.table_id_from_name_mut(&tx, "ticks")?.expect("ticks should exist");
        let old_schedule = stdb
            .schema_for_table_mut(&tx, old_id)?
            .schedule
            .clone()
            .expect("ticks should be scheduled");
        stdb.commit_tx(tx)?;
        let scheduled_tables =
            |tx: &MutTxId| -> anyhow::Result<usize> { Ok(stdb.iter_mut(tx, ST_SCHEDULED_ID)?.count()) };

        for commit in [false, true] {
            let mut tx = begin_mut_tx(&stdb);
            let plan = ponder_migrate(&module_v1, &module_v2)?;
            let UpdateStep::RunManual(migration) =
                update_database(&stdb, &mut tx, AuthCtx::for_testing(), plan, &TestLogger)?
            else {
                panic!("expected a manual migration");
            };
            let new_id = stdb.table_id_from_name_mut(&tx, "ticks")?.expect("ticks should exist");
            assert_ne!(new_id, old_id);
            let new_schedule = stdb
                .schema_for_table_mut(&tx, new_id)?
                .schedule
                .clone()
                .expect("the new table should be scheduled");
            assert_eq!(new_schedule.table_id, new_id);
            assert_eq!(new_schedule.function_name, old_schedule.function_name);

            if commit {
                assert_matches!(
                    migration.finish(&stdb, &mut tx, &TestLogger)?,
                    UpdateResult::Success | UpdateResult::RequiresClientDisconnect
                );
                assert_eq!(scheduled_tables(&tx)?, 1);
                stdb.commit_tx(tx)?;
            } else {
                let _ = stdb.rollback_mut_tx(tx);
                let tx = begin_mut_tx(&stdb);
                assert_eq!(stdb.table_id_from_name_mut(&tx, "ticks")?, Some(old_id));
                let schema = stdb.schema_for_table_mut(&tx, old_id)?;
                assert_eq!(schema.schedule.as_ref(), Some(&old_schedule));
                assert_eq!(scheduled_tables(&tx)?, 1);
            }
        }
        Ok(())
    }

    /// A migration applies only to the schema whose hash it declares. For any other schema the
    /// plan is an automatic one, which fails if the change needs a manual migration.
    #[test]
    fn manual_migration_applies_only_to_its_schema_hash() -> anyhow::Result<()> {
        let module_v1: ModuleDef = index_accessor_module(AlgebraicType::U8).finish().try_into()?;
        let module_v2 = |schema_hash| -> anyhow::Result<ModuleDef> {
            let mut b = index_accessor_module(AlgebraicType::U32);
            b.add_migration(RawMigrationDefV10 {
                schema_hash,
                name: "migrate".into(),
                dropped: index_accessor_module(AlgebraicType::U8).finish(),
            });
            Ok(b.finish().try_into()?)
        };

        let matching = module_v2(hash_value(&module_v1))?;
        let plan = ponder_migrate(&module_v1, &matching)?;
        let manual = plan.manual.as_ref().expect("the migration should apply");
        assert_eq!(manual.hash, hash_value(&module_v1));
        assert_eq!(manual.changed_tables.len(), 1);

        let mismatched = module_v2(Hash::ZERO)?;
        let error = ponder_migrate(&module_v1, &mismatched)
            .expect_err("a migration for another schema should not apply")
            .to_string();
        assert!(error.contains("requires a manual migration"), "{error}");

        // The hash covers the whole schema, so a migration for the new schema doesn't apply either.
        let for_new_schema = module_v2(hash_value(&module_v2(Hash::ZERO)?))?;
        assert!(ponder_migrate(&module_v1, &for_new_schema).is_err());
        Ok(())
    }

    /// Verifies that a table recreated by a manual migration continues the old table's
    /// `autoinc` sequence, both during the migration and after replay.
    #[test]
    fn auto_inc_sequence_survives_manual_migration() -> anyhow::Result<()> {
        let auth_ctx = AuthCtx::for_testing();
        let stdb = TestDB::durable()?;

        let seq_t = |value_ty: AlgebraicType| {
            let mut b = RawModuleDefV10Builder::new();
            b.build_table_with_new_type(
                "seq_t",
                ProductType::from([("id", AlgebraicType::I64), ("value", value_ty)]),
                true,
            )
            .with_auto_inc_primary_key(0)
            .with_index_no_accessor_name(btree(0), "seq_t_id_idx_btree")
            .with_access(TableAccess::Public)
            .finish();
            b
        };
        let module_v1: ModuleDef = seq_t(AlgebraicType::U8).finish().try_into()?;
        // Changing the type of `value` needs a manual migration, keyed on v1's hash.
        let module_v2: ModuleDef = {
            let mut b = seq_t(AlgebraicType::U64);
            b.add_migration(RawMigrationDefV10 {
                schema_hash: hash_value(&module_v1),
                name: "migrate".into(),
                dropped: seq_t(AlgebraicType::U8).finish(),
            });
            b.finish().try_into()?
        };

        let collect_ids = |stdb: &TestDB, tx: &MutTxId| -> anyhow::Result<Vec<i64>> {
            let table_id = stdb.table_id_from_name_mut(tx, "seq_t")?.expect("seq_t should exist");
            let mut ids = stdb
                .iter_mut(tx, table_id)?
                .map(|r| Ok(r?.read_col::<i64>(0)?))
                .collect::<anyhow::Result<Vec<_>>>()?;
            ids.sort();
            Ok(ids)
        };

        // Insert two rows into v1, which get ids 1 and 2.
        {
            let mut tx = begin_mut_tx(&stdb);
            for def in module_v1.tables() {
                create_table_from_def(&stdb, &mut tx, &module_v1, def)?;
            }
            let table_id = stdb.table_id_from_name_mut(&tx, "seq_t")?.expect("seq_t should exist");
            insert(&stdb, &mut tx, table_id, &product![0i64, 7u8])?;
            insert(&stdb, &mut tx, table_id, &product![0i64, 8u8])?;
            stdb.commit_tx(tx)?;
        }

        // Run the migration, copying the old rows over the way a module would,
        // then insert a fresh row from within the migration.
        {
            let mut tx = begin_mut_tx(&stdb);
            let plan = ponder_migrate(&module_v1, &module_v2)?;
            let UpdateStep::RunManual(migration) = update_database(&stdb, &mut tx, auth_ctx, plan, &TestLogger)? else {
                panic!("expected a manual migration");
            };

            let old_id = stdb
                .table_id_from_name_mut(&tx, "dropped.seq_t")?
                .expect("dropped.seq_t should exist");
            let new_id = stdb.table_id_from_name_mut(&tx, "seq_t")?.expect("seq_t should exist");
            let rows = stdb
                .iter_mut(&tx, old_id)?
                .map(|r| {
                    let r = r?;
                    Ok((r.read_col::<i64>(0)?, r.read_col::<u8>(1)?))
                })
                .collect::<anyhow::Result<Vec<_>>>()?;
            for (id, value) in rows {
                insert(&stdb, &mut tx, new_id, &product![id, value as u64])?;
            }
            insert(&stdb, &mut tx, new_id, &product![0i64, 9u64])?;

            assert_matches!(
                migration.finish(&stdb, &mut tx, &TestLogger)?,
                UpdateResult::Success | UpdateResult::RequiresClientDisconnect
            );
            assert_eq!(collect_ids(&stdb, &tx)?, [1, 2, 3]);
            stdb.commit_tx(tx)?;
        }

        // After replay, the sequence still continues past the old ids.
        let stdb = stdb.reopen()?;
        let mut tx = begin_mut_tx(&stdb);
        let table_id = stdb.table_id_from_name_mut(&tx, "seq_t")?.expect("seq_t should exist");
        insert(&stdb, &mut tx, table_id, &product![0i64, 10u64])?;
        assert_eq!(collect_ids(&stdb, &tx)?, [1, 2, 3, 4]);
        stdb.commit_tx(tx)?;

        Ok(())
    }

    /// `t(id: u64)`, plus `extra: u32` with an `auto_inc` sequence if `extra` is `Some`,
    /// with the given default value if that is `Some` too.
    fn add_auto_inc_column_module(extra: Option<Option<AlgebraicValue>>) -> RawModuleDefV10Builder {
        let mut b = RawModuleDefV10Builder::new();
        let columns = match extra {
            None => ProductType::from([("id", AlgebraicType::U64)]),
            Some(_) => ProductType::from([("id", AlgebraicType::U64), ("extra", AlgebraicType::U32)]),
        };
        let mut table = b
            .build_table_with_new_type("t", columns, true)
            .with_access(TableAccess::Public);
        if let Some(default) = extra {
            table = table.with_column_sequence(1);
            if let Some(default) = default {
                table = table.with_default_column_value(1, default);
            }
        }
        table.finish();
        b
    }

    /// Creates `module`'s tables in `stdb` and inserts `t` rows with ids 1 and 2.
    fn setup_add_auto_inc_column(stdb: &TestDB, module: &ModuleDef) -> anyhow::Result<()> {
        let mut tx = begin_mut_tx(stdb);
        for def in module.tables() {
            create_table_from_def(stdb, &mut tx, module, def)?;
        }
        let table_id = stdb.table_id_from_name_mut(&tx, "t")?.expect("t should exist");
        insert(stdb, &mut tx, table_id, &product![1u64])?;
        insert(stdb, &mut tx, table_id, &product![2u64])?;
        stdb.commit_tx(tx)?;
        Ok(())
    }

    /// Adding an `auto_inc` column without a default needs a manual migration,
    /// which fills it in on the recreated table.
    #[test]
    fn manual_migration_adds_auto_inc_column() -> anyhow::Result<()> {
        let stdb = TestDB::durable()?;
        let module_v1: ModuleDef = add_auto_inc_column_module(None).finish().try_into()?;
        let module_v2: ModuleDef = {
            let mut b = add_auto_inc_column_module(Some(None));
            b.add_migration(RawMigrationDefV10 {
                schema_hash: hash_value(&module_v1),
                name: "migrate".into(),
                dropped: add_auto_inc_column_module(None).finish(),
            });
            b.finish().try_into()?
        };
        setup_add_auto_inc_column(&stdb, &module_v1)?;

        let mut tx = begin_mut_tx(&stdb);
        let plan = ponder_migrate(&module_v1, &module_v2)?;
        let UpdateStep::RunManual(migration) =
            update_database(&stdb, &mut tx, AuthCtx::for_testing(), plan, &TestLogger)?
        else {
            panic!("expected a manual migration");
        };
        let new_id = stdb.table_id_from_name_mut(&tx, "t")?.expect("t should exist");
        for id in [1u64, 2] {
            insert(&stdb, &mut tx, new_id, &product![id, 0u32])?;
        }
        assert_matches!(
            migration.finish(&stdb, &mut tx, &TestLogger)?,
            UpdateResult::Success | UpdateResult::RequiresClientDisconnect
        );

        let mut extras = stdb
            .iter_mut(&tx, new_id)?
            .map(|r| Ok(r?.read_col::<u32>(1)?))
            .collect::<anyhow::Result<Vec<_>>>()?;
        extras.sort();
        assert_eq!(extras, [1, 2]);
        Ok(())
    }

    /// `t(id: u64)`, or `t(id: u64, extra: u32)` with `extra` indexed (uniquely if `unique`).
    fn add_indexed_column_module(extra: Option<bool>) -> RawModuleDefV10Builder {
        let mut b = RawModuleDefV10Builder::new();
        match extra {
            None => {
                b.build_table_with_new_type("t", ProductType::from([("id", AlgebraicType::U64)]), true)
                    .with_access(TableAccess::Public)
                    .finish();
            }
            Some(unique) => {
                let columns = ProductType::from([("id", AlgebraicType::U64), ("extra", AlgebraicType::U32)]);
                let mut table = b
                    .build_table_with_new_type("t", columns, true)
                    .with_access(TableAccess::Public)
                    .with_index_no_accessor_name(btree(1), "t_extra_idx_btree");
                if unique {
                    table = table.with_unique_constraint(1);
                }
                table.finish();
            }
        }
        b
    }

    /// Adding an indexed column without a default needs a manual migration,
    /// whose new table must come with the index.
    #[test]
    fn manual_migration_adds_indexed_column() -> anyhow::Result<()> {
        for unique in [false, true] {
            let stdb = TestDB::durable()?;
            let module_v1: ModuleDef = add_indexed_column_module(None).finish().try_into()?;
            let module_v2: ModuleDef = {
                let mut b = add_indexed_column_module(Some(unique));
                b.add_migration(RawMigrationDefV10 {
                    schema_hash: hash_value(&module_v1),
                    name: "migrate".into(),
                    dropped: add_indexed_column_module(None).finish(),
                });
                b.finish().try_into()?
            };
            setup_add_auto_inc_column(&stdb, &module_v1)?;

            let mut tx = begin_mut_tx(&stdb);
            let plan = ponder_migrate(&module_v1, &module_v2)?;
            let UpdateStep::RunManual(migration) =
                update_database(&stdb, &mut tx, AuthCtx::for_testing(), plan, &TestLogger)?
            else {
                panic!("expected a manual migration");
            };
            let new_id = stdb.table_id_from_name_mut(&tx, "t")?.expect("t should exist");
            for id in [1u64, 2] {
                insert(&stdb, &mut tx, new_id, &product![id, id as u32 * 10])?;
            }
            assert_matches!(
                migration.finish(&stdb, &mut tx, &TestLogger)?,
                UpdateResult::Success | UpdateResult::RequiresClientDisconnect
            );

            let schema = stdb.schema_for_table_mut(&tx, new_id)?;
            assert_eq!(schema.indexes.len(), 1, "{unique}: {:?}", schema.indexes);
            assert_eq!(schema.constraints.len(), unique as usize, "{:?}", schema.constraints);
            let found = stdb
                .iter_by_col_eq_mut(&tx, new_id, 1, &20u32.into())?
                .map(|r| Ok(r?.read_col::<u64>(0)?))
                .collect::<anyhow::Result<Vec<_>>>()?;
            assert_eq!(found, [2]);
        }
        Ok(())
    }

    /// Adding an `auto_inc` column with a default is an automatic migration.
    /// The precheck has to look at the column's values once it exists, i.e. the default.
    #[test]
    fn auto_migration_adds_auto_inc_column_with_default() -> anyhow::Result<()> {
        let module_v1: ModuleDef = add_auto_inc_column_module(None).finish().try_into()?;
        for (default, ok) in [(0u32, true), (5u32, false)] {
            let stdb = TestDB::durable()?;
            let module_v2: ModuleDef = add_auto_inc_column_module(Some(Some(default.into())))
                .finish()
                .try_into()?;
            setup_add_auto_inc_column(&stdb, &module_v1)?;

            let mut tx = begin_mut_tx(&stdb);
            let plan = ponder_migrate(&module_v1, &module_v2)?;
            let res = update_database(&stdb, &mut tx, AuthCtx::for_testing(), plan, &TestLogger);
            if ok {
                assert_matches!(res?, UpdateStep::Done(_));
                let table_id = stdb.table_id_from_name_mut(&tx, "t")?.expect("t should exist");
                insert(&stdb, &mut tx, table_id, &product![3u64, 0u32])?;
            } else {
                let err = res.expect_err("a default in the sequence's range should be rejected");
                assert!(err.to_string().contains("already has values in range"), "{err}");
            }
        }
        Ok(())
    }
}
