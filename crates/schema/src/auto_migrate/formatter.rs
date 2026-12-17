//! This module provides enhanced functionality for rendering automatic migration plans to strings.

use std::io;

use super::{ManualMigrateData, MigratePlan};
use crate::schema::TableCachePolicy;
use crate::{
    auto_migrate::AutoMigrateStep,
    def::{
        ConstraintData, ConstraintDef, FunctionKind, IndexDef, ModuleDef, ModuleItemKey, ScheduleDef, SequenceDef,
        TableDef, ViewDef,
    },
    identifier::{Identifier, NamespacePath, NamespacedIdentifier},
};
use itertools::Itertools;
use spacetimedb_lib::db::raw_def::v9::{RawRowLevelSecurityDefV9, TableAccess, TableType};
use spacetimedb_primitives::ColId;
use spacetimedb_sats::hash::Hash;
use spacetimedb_sats::raw_identifier::RawIdentifier;
use spacetimedb_sats::{AlgebraicType, AlgebraicValue, WithTypespace};
use thiserror::Error;

pub fn format_plan<F: MigrationFormatter>(f: &mut F, plan: &MigratePlan) -> Result<(), FormattingErrors> {
    f.format_header()?;

    if let Some(manual) = &plan.manual {
        let manual_info = extract_manual_migration_info(manual, plan)?;
        f.format_manual_migration(&manual_info)?;
    }

    for step in &plan.steps {
        format_step(f, step, plan)?;
    }

    Ok(())
}

/// The joined, qualified form of a `(namespace, name)` key.
///
/// Built on demand: this is display output, so the allocation is incidental.
fn joined<N: Clone + Into<Identifier>>((namespace, name): (&NamespacePath, &N)) -> NamespacedIdentifier {
    namespace.join(name.clone().into())
}

fn format_step<F: MigrationFormatter>(
    f: &mut F,
    step: &AutoMigrateStep,
    plan: &super::MigratePlan,
) -> Result<(), FormattingErrors> {
    match step {
        AutoMigrateStep::AddView(view) => {
            let view_info = extract_view_info(*view, plan.new)?;
            f.format_view(&view_info, Action::Created)
        }
        AutoMigrateStep::RemoveView(view) => {
            let view_info = extract_view_info(*view, plan.old)?;
            f.format_view(&view_info, Action::Removed)
        }
        // This means the body of the view may have been updated.
        // So we must recompute it and send any updates to clients.
        // No need to include this step in the formatted plan.
        AutoMigrateStep::UpdateView(_) => Ok(()),
        AutoMigrateStep::RemoveTable(t) => f.format_remove_table(&joined(*t)),
        AutoMigrateStep::AddTable(t) => {
            let table_info = extract_table_info(*t, plan)?;
            f.format_add_table(&table_info)
        }
        AutoMigrateStep::AddIndex(index) => {
            let index_info = extract_index_info(*index, plan.new)?;
            f.format_index(&index_info, Action::Created)
        }
        AutoMigrateStep::RemoveIndex(index) => {
            let index_info = extract_index_info(*index, plan.old)?;
            f.format_index(&index_info, Action::Removed)
        }
        AutoMigrateStep::ChangeIndexSourceName(index) => {
            let index_info = extract_index_info(*index, plan.new)?;
            f.format_index(&index_info, Action::Changed)
        }
        AutoMigrateStep::ChangeTableAccessorName(table) => {
            let table_info = extract_table_info(*table, plan)?;
            f.format_change_table_accessor_name(table_info.name.as_ref())
        }
        AutoMigrateStep::ChangeColumnAccessorName(table, col) => {
            f.format_change_column_accessor_name(&joined(*table), col)
        }
        AutoMigrateStep::RemoveConstraint(constraint) => {
            let constraint_info = extract_constraint_info(*constraint, plan.old)?;
            f.format_constraint(&constraint_info, Action::Removed)
        }
        AutoMigrateStep::AddConstraint(constraint) => {
            let constraint_info = extract_constraint_info(*constraint, plan.new)?;
            f.format_constraint(&constraint_info, Action::Created)
        }
        AutoMigrateStep::AddSequence(sequence) => {
            let sequence_info = extract_sequence_info(*sequence, plan.new)?;
            f.format_sequence(&sequence_info, Action::Created)
        }
        AutoMigrateStep::RemoveSequence(sequence) => {
            let sequence_info = extract_sequence_info(*sequence, plan.old)?;
            f.format_sequence(&sequence_info, Action::Removed)
        }
        AutoMigrateStep::ChangeAccess(table) => {
            let access_info = extract_access_change_info(*table, plan)?;
            f.format_change_access(&access_info)
        }
        AutoMigrateStep::ChangePrimaryKey(table) => {
            let name = joined(*table);
            let not_found = || FormattingErrors::TableNotFound { table: (&*name).into() };
            let (_, old_table) = plan.old.find_table(*table).ok_or_else(not_found)?;
            let (_, new_table) = plan.new.find_table(*table).ok_or_else(not_found)?;
            f.format_change_primary_key(&name, old_table.primary_key, new_table.primary_key)
        }
        AutoMigrateStep::ChangeOutbox(_) => Ok(()),
        AutoMigrateStep::ChangeCachePolicy(table) => {
            let name = joined(*table);
            let not_found = || FormattingErrors::TableNotFound { table: (&*name).into() };
            let (_, old_table) = plan.old.find_table(*table).ok_or_else(not_found)?;
            let (_, new_table) = plan.new.find_table(*table).ok_or_else(not_found)?;
            f.format_change_cache_policy(&name, old_table.cache_policy, new_table.cache_policy)
        }
        AutoMigrateStep::AddSchedule(schedule) => {
            let schedule_info = extract_schedule_info(*schedule, plan.new)?;
            f.format_schedule(&schedule_info, Action::Created)
        }
        AutoMigrateStep::RemoveSchedule(schedule) => {
            let schedule_info = extract_schedule_info(*schedule, plan.old)?;
            f.format_schedule(&schedule_info, Action::Removed)
        }
        AutoMigrateStep::AddRowLevelSecurity(rls) => {
            if let Some(rls_info) = extract_rls_info(rls, plan)? {
                f.format_rls(&rls_info, Action::Created)?;
            }
            Ok(())
        }
        AutoMigrateStep::RemoveRowLevelSecurity(rls) => {
            if let Some(rls_info) = extract_rls_info(rls, plan)? {
                f.format_rls(&rls_info, Action::Removed)?;
            }
            Ok(())
        }
        AutoMigrateStep::ChangeColumns(table) => {
            let column_changes = extract_column_changes(*table, plan)?;
            f.format_change_columns(&column_changes)
        }
        AutoMigrateStep::AddColumns(table) => {
            // FIXME: It looks (pgoldman 2026-06-10) like `super::auto_migrate_table` will emit only `AddColumns`
            // in the case where a table has both new columns and changed columns.
            // As such, we probably need to call `extract_column_changes` here too.
            let new_columns = extract_new_columns(*table, plan)?;
            f.format_add_columns(&new_columns)
        }
        AutoMigrateStep::DisconnectAllUsers => f.format_disconnect_warning(),

        // TODO(format-event-table-reschema): I (pgoldman 2026-06-10) didn't have time to meaningfully format event table reschemas,
        // so for now we're just printing the table name.
        AutoMigrateStep::ReschemaEventTable(table) => f.format_event_table_reschema(&joined(*table)),
    }?;

    Ok(())
}

#[derive(Error, Debug)]
pub enum FormattingErrors {
    #[error("Table not found: {table}")]
    TableNotFound { table: Box<str> },
    #[error("View not found: {view}")]
    ViewNotFound { view: Box<str> },
    #[error("Index not found")]
    IndexNotFound,
    #[error("Constraint not found")]
    ConstraintNotFound,
    #[error("Sequence not found")]
    SequenceNotFound,
    #[error("Schedule not found")]
    ScheduleNotFound,
    #[error("Type resolution failed")]
    TypeResolution,
    #[error("Column not found")]
    ColumnNotFound,
    #[error("IO error: {0}")]
    IO(#[from] std::io::Error),
}

/// Action types for database operations
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Created,
    Removed,
    Changed,
}

/// Trait for formatting migration steps
/// This trait defines methods for formatting various components of a migration plan.
/// It allows for different implementations, such as ANSI formatting or plain text formatting.
pub trait MigrationFormatter {
    fn format_header(&mut self) -> io::Result<()>;
    fn format_add_table(&mut self, table_info: &TableInfo) -> io::Result<()>;
    fn format_remove_table(&mut self, table_name: &NamespacedIdentifier) -> io::Result<()>;
    fn format_view(&mut self, view_info: &ViewInfo, action: Action) -> io::Result<()>;
    fn format_index(&mut self, index_info: &IndexInfo, action: Action) -> io::Result<()>;
    fn format_constraint(&mut self, constraint_info: &ConstraintInfo, action: Action) -> io::Result<()>;
    fn format_sequence(&mut self, sequence_info: &SequenceInfo, action: Action) -> io::Result<()>;
    fn format_change_access(&mut self, access_info: &AccessChangeInfo) -> io::Result<()>;
    fn format_change_cache_policy(
        &mut self,
        table_name: &NamespacedIdentifier,
        old: TableCachePolicy,
        new: TableCachePolicy,
    ) -> io::Result<()>;
    fn format_change_primary_key(
        &mut self,
        table_name: &NamespacedIdentifier,
        old_pk: Option<ColId>,
        new_pk: Option<ColId>,
    ) -> io::Result<()>;
    fn format_schedule(&mut self, schedule_info: &ScheduleInfo, action: Action) -> io::Result<()>;
    fn format_rls(&mut self, rls_info: &RlsInfo, action: Action) -> io::Result<()>;
    fn format_change_columns(&mut self, column_changes: &ColumnChanges) -> io::Result<()>;
    fn format_add_columns(&mut self, new_columns: &NewColumns) -> io::Result<()>;
    fn format_change_table_accessor_name(&mut self, table_name: &str) -> io::Result<()>;
    fn format_change_column_accessor_name(
        &mut self,
        table_name: &NamespacedIdentifier,
        col_name: &str,
    ) -> io::Result<()>;
    fn format_disconnect_warning(&mut self) -> io::Result<()>;
    // TODO(format-event-table-reschema): I (pgoldman 2026-06-10) didn't have time to meaningfully format event table reschemas,
    // so for now we're just printing the table name.
    fn format_event_table_reschema(&mut self, table_name: &NamespacedIdentifier) -> io::Result<()>;
    fn format_manual_migration(&mut self, manual_info: &ManualMigrationInfo) -> io::Result<()>;
}

#[derive(Debug, Clone, PartialEq)]
pub struct TableInfo {
    pub name: NamespacedIdentifier,
    pub is_system: bool,
    pub access: TableAccess,
    pub columns: Vec<ColumnInfo>,
    pub constraints: Vec<ConstraintInfo>,
    pub indexes: Vec<IndexInfo>,
    pub sequences: Vec<SequenceInfo>,
    pub schedule: Option<ScheduleInfo>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ViewInfo {
    pub name: NamespacedIdentifier,
    pub params: Vec<ViewParamInfo>,
    pub columns: Vec<ViewColumnInfo>,
    pub is_anonymous: bool,
    pub is_event: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ViewColumnInfo {
    pub name: Identifier,
    pub type_name: AlgebraicType,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ViewParamInfo {
    pub name: Identifier,
    pub type_name: AlgebraicType,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ColumnInfo {
    pub name: Identifier,
    pub type_name: AlgebraicType,
    pub default_value: Option<AlgebraicValue>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConstraintInfo {
    /// The constraint's own name. Table-relative (not namespaced) when reported as
    /// part of a [`TableInfo`]; the full namespaced name otherwise.
    pub name: RawIdentifier,
    pub columns: Vec<Identifier>,
    pub table_name: NamespacedIdentifier,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IndexInfo {
    /// The index's own name. Table-relative (not namespaced) when reported as
    /// part of a [`TableInfo`]; the full namespaced name otherwise.
    pub name: RawIdentifier,
    pub columns: Vec<Identifier>,
    pub table_name: NamespacedIdentifier,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SequenceInfo {
    /// The sequence's own name. Table-relative (not namespaced) when reported as
    /// part of a [`TableInfo`]; the full namespaced name otherwise.
    pub name: RawIdentifier,
    pub column_name: Identifier,
    pub table_name: NamespacedIdentifier,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AccessChangeInfo {
    pub table_name: NamespacedIdentifier,
    pub new_access: TableAccess,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScheduleInfo {
    pub table_name: NamespacedIdentifier,
    pub function_name: Identifier,
    pub function_kind: FunctionKind,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RlsInfo {
    pub policy: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ColumnChanges {
    pub table_name: NamespacedIdentifier,
    pub changes: Vec<ColumnChange>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ColumnChange {
    Renamed {
        old_name: Identifier,
        new_name: Identifier,
    },
    /// `name` is a column, or a path into one, like `contents.Variant.field`.
    TypeChanged {
        name: String,
        old_type: AlgebraicType,
        new_type: AlgebraicType,
    },
    Added {
        name: String,
        type_name: AlgebraicType,
    },
    Removed {
        name: String,
        type_name: AlgebraicType,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct ManualMigrationInfo {
    /// The hash of the old schema, which selected this migration.
    pub schema_hash: Hash,
    /// The tables the migration recreates, with how their columns change.
    pub changed_tables: Vec<ColumnChanges>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NewColumns {
    pub table_name: NamespacedIdentifier,
    pub columns: Vec<ColumnInfo>,
}

fn extract_table_info(
    key: ModuleItemKey<'_, TableDef>,
    plan: &super::MigratePlan,
) -> Result<TableInfo, FormattingErrors> {
    let (owning_def, table_def) = plan
        .new
        .find_table(key)
        .ok_or_else(|| FormattingErrors::TableNotFound {
            table: (&*joined(key)).into(),
        })?;

    let columns = table_def
        .columns
        .iter()
        .map(|column| {
            let type_name = WithTypespace::new(owning_def.typespace(), &column.ty)
                .resolve_refs()
                .map_err(|_| FormattingErrors::TypeResolution)?;
            Ok(ColumnInfo {
                name: column.name.clone(),
                type_name,
                default_value: column.default_value.clone(),
            })
        })
        .collect::<Result<Vec<_>, FormattingErrors>>()?;

    let constraints = table_def
        .constraints
        .values()
        .sorted_by_key(|c| c.name.clone())
        .map(|constraint| {
            let ConstraintData::Unique(unique) = &constraint.data;
            Ok(ConstraintInfo {
                name: constraint.name.clone(),
                columns: unique
                    .columns
                    .iter()
                    .map(|col_id| {
                        let column = table_def.get_column(col_id).ok_or(FormattingErrors::ColumnNotFound)?;
                        Ok(column.name.clone())
                    })
                    .collect::<Result<Vec<_>, FormattingErrors>>()?,
                table_name: joined(key),
            })
        })
        .collect::<Result<Vec<_>, FormattingErrors>>()?;

    let indexes = table_def
        .indexes
        .values()
        .sorted_by_key(|c| c.name.clone())
        .map(|index| {
            let columns = index
                .algorithm
                .columns()
                .iter()
                .map(|col_id| {
                    let column = table_def.get_column(col_id).ok_or(FormattingErrors::ColumnNotFound)?;
                    Ok(column.name.clone())
                })
                .collect::<Result<Vec<_>, FormattingErrors>>()?;

            Ok(IndexInfo {
                name: index.name.clone(),
                columns,
                table_name: joined(key),
            })
        })
        .collect::<Result<Vec<_>, FormattingErrors>>()?;

    let sequences = table_def
        .sequences
        .values()
        .sorted_by_key(|c| c.name.clone())
        .map(|sequence| {
            let column = table_def
                .get_column(sequence.column)
                .ok_or(FormattingErrors::ColumnNotFound)?;
            Ok(SequenceInfo {
                name: sequence.name.clone(),
                column_name: column.name.clone(),
                table_name: joined(key),
            })
        })
        .collect::<Result<Vec<_>, FormattingErrors>>()?;

    let schedule = table_def.schedule.as_ref().map(|schedule| ScheduleInfo {
        table_name: joined(key),
        function_name: schedule.function_name.clone(),
        function_kind: schedule.function_kind,
    });

    Ok(TableInfo {
        name: joined(key),
        is_system: table_def.table_type == TableType::System,
        access: table_def.table_access,
        columns,
        constraints,
        indexes,
        sequences,
        schedule,
    })
}

fn extract_view_info(key: ModuleItemKey<'_, ViewDef>, module_def: &ModuleDef) -> Result<ViewInfo, FormattingErrors> {
    let (owning_def, view_def) = module_def
        .find_view(key)
        .ok_or_else(|| FormattingErrors::ViewNotFound {
            view: (&*joined(key)).into(),
        })?;

    let name = joined(key);
    let is_anonymous = view_def.is_anonymous;
    let is_event = view_def.is_event;

    let params = view_def
        .param_columns
        .iter()
        .map(|column| {
            let type_name = WithTypespace::new(owning_def.typespace(), &column.ty)
                .resolve_refs()
                .map_err(|_| FormattingErrors::TypeResolution)?;
            Ok(ViewParamInfo {
                name: column.name.clone(),
                type_name,
            })
        })
        .collect::<Result<Vec<_>, FormattingErrors>>()?;

    let columns = view_def
        .return_columns
        .iter()
        .map(|column| {
            let type_name = WithTypespace::new(owning_def.typespace(), &column.ty)
                .resolve_refs()
                .map_err(|_| FormattingErrors::TypeResolution)?;
            Ok(ViewColumnInfo {
                name: column.name.clone(),
                type_name,
            })
        })
        .collect::<Result<Vec<_>, FormattingErrors>>()?;

    Ok(ViewInfo {
        name,
        params,
        columns,
        is_anonymous,
        is_event,
    })
}

fn extract_index_info(key: ModuleItemKey<'_, IndexDef>, module_def: &ModuleDef) -> Result<IndexInfo, FormattingErrors> {
    let (namespace, name) = key;
    let (_, table_def) = module_def
        .find_storing_table(namespace, name)
        .ok_or(FormattingErrors::IndexNotFound)?;
    let index_def: &IndexDef = module_def.lookup(key).ok_or(FormattingErrors::IndexNotFound)?;

    let columns = index_def
        .algorithm
        .columns()
        .iter()
        .map(|col_id| {
            let column = table_def.get_column(col_id).ok_or(FormattingErrors::ColumnNotFound)?;
            Ok(column.name.clone())
        })
        .collect::<Result<Vec<_>, FormattingErrors>>()?;

    Ok(IndexInfo {
        name: index_def.name.clone(),
        columns,
        table_name: namespace.join(table_def.name.clone()),
    })
}

fn extract_constraint_info(
    key: ModuleItemKey<'_, ConstraintDef>,
    module_def: &ModuleDef,
) -> Result<ConstraintInfo, FormattingErrors> {
    let (namespace, name) = key;
    let (_, table_def) = module_def
        .find_storing_table(namespace, name)
        .ok_or(FormattingErrors::ConstraintNotFound)?;
    let constraint_def: &ConstraintDef = module_def.lookup(key).ok_or(FormattingErrors::ConstraintNotFound)?;

    let ConstraintData::Unique(unique_constraint_data) = &constraint_def.data;
    let columns = unique_constraint_data
        .columns
        .iter()
        .map(|col_id| {
            let column = table_def.get_column(col_id).ok_or(FormattingErrors::ColumnNotFound)?;
            Ok(column.name.clone())
        })
        .collect::<Result<Vec<_>, FormattingErrors>>()?;

    Ok(ConstraintInfo {
        name: constraint_def.name.clone(),
        columns,
        table_name: namespace.join(table_def.name.clone()),
    })
}

fn extract_sequence_info(
    key: ModuleItemKey<'_, SequenceDef>,
    module_def: &ModuleDef,
) -> Result<SequenceInfo, FormattingErrors> {
    let (namespace, name) = key;
    let (_, table_def) = module_def
        .find_storing_table(namespace, name)
        .ok_or(FormattingErrors::SequenceNotFound)?;
    let sequence_def: &SequenceDef = module_def.lookup(key).ok_or(FormattingErrors::SequenceNotFound)?;

    let column = table_def
        .get_column(sequence_def.column)
        .ok_or(FormattingErrors::ColumnNotFound)?;

    Ok(SequenceInfo {
        name: sequence_def.name.clone(),
        column_name: column.name.clone(),
        table_name: namespace.join(table_def.name.clone()),
    })
}

fn extract_access_change_info(
    key: ModuleItemKey<'_, TableDef>,
    plan: &super::MigratePlan,
) -> Result<AccessChangeInfo, FormattingErrors> {
    let (_, table_def) = plan
        .new
        .find_table(key)
        .ok_or_else(|| FormattingErrors::TableNotFound {
            table: (&*joined(key)).into(),
        })?;

    Ok(AccessChangeInfo {
        table_name: joined(key),
        new_access: table_def.table_access,
    })
}

fn extract_schedule_info(
    schedule_name: ModuleItemKey<'_, ScheduleDef>,
    module_def: &ModuleDef,
) -> Result<ScheduleInfo, FormattingErrors> {
    // Schedules are keyed by their own name; the table they annotate is the one that stores them.
    let (namespace, name) = schedule_name;
    let schedule_def: &ScheduleDef = module_def
        .lookup(schedule_name)
        .ok_or(FormattingErrors::ScheduleNotFound)?;
    let (_, table_def) = module_def
        .find_storing_table(namespace, name.as_raw())
        .ok_or(FormattingErrors::ScheduleNotFound)?;

    Ok(ScheduleInfo {
        table_name: namespace.join(table_def.name.clone()),
        function_name: schedule_def.function_name.clone(),
        function_kind: schedule_def.function_kind,
    })
}

fn extract_rls_info(
    rls: ModuleItemKey<'_, RawRowLevelSecurityDefV9>,
    plan: &super::MigratePlan,
) -> Result<Option<RlsInfo>, FormattingErrors> {
    let in_old = plan.old.row_level_security().any(|r| r.sql == *rls);
    let in_new = plan.new.row_level_security().any(|r| r.sql == *rls);
    // Skip if policy is unchanged (present in both old and new).
    if in_old == in_new {
        return Ok(None);
    }

    Ok(Some(RlsInfo {
        policy: rls.to_string(),
    }))
}

fn extract_column_changes(
    key: ModuleItemKey<'_, TableDef>,
    plan: &super::MigratePlan,
) -> Result<ColumnChanges, FormattingErrors> {
    let (old_owning, old_table) = plan
        .old
        .find_table(key)
        .ok_or_else(|| FormattingErrors::TableNotFound {
            table: (&*joined(key)).into(),
        })?;
    let (new_owning, new_table) = plan
        .new
        .find_table(key)
        .ok_or_else(|| FormattingErrors::TableNotFound {
            table: (&*joined(key)).into(),
        })?;

    let mut changes = Vec::new();

    // Find modified columns
    for new_col in &new_table.columns {
        if let Some(old_col) = old_table.columns.iter().find(|c| c.col_id == new_col.col_id) {
            if old_col.name != new_col.name {
                changes.push(ColumnChange::Renamed {
                    old_name: old_col.name.clone(),
                    new_name: new_col.name.clone(),
                });
            }
            if old_col.ty != new_col.ty {
                let old_type = WithTypespace::new(old_owning.typespace(), &old_col.ty)
                    .resolve_refs()
                    .map_err(|_| FormattingErrors::TypeResolution)?;
                let new_type = WithTypespace::new(new_owning.typespace(), &new_col.ty)
                    .resolve_refs()
                    .map_err(|_| FormattingErrors::TypeResolution)?;
                changes.push(ColumnChange::TypeChanged {
                    name: new_col.name.to_string(),
                    old_type,
                    new_type,
                });
            }
        }
    }

    Ok(ColumnChanges {
        table_name: joined(key),
        changes,
    })
}

fn extract_new_columns(
    key: ModuleItemKey<'_, TableDef>,
    plan: &super::MigratePlan,
) -> Result<NewColumns, FormattingErrors> {
    let (new_owning, table_def) = plan
        .new
        .find_table(key)
        .ok_or_else(|| FormattingErrors::TableNotFound {
            table: (&*joined(key)).into(),
        })?;
    let (_, old_table_def) = plan
        .old
        .find_table(key)
        .ok_or_else(|| FormattingErrors::TableNotFound {
            table: (&*joined(key)).into(),
        })?;

    let mut new_columns = Vec::new();
    for column in &table_def.columns {
        if !old_table_def.columns.iter().any(|c| c.col_id == column.col_id) {
            let type_name = WithTypespace::new(new_owning.typespace(), &column.ty)
                .resolve_refs()
                .map_err(|_| FormattingErrors::TypeResolution)?;
            new_columns.push(ColumnInfo {
                name: column.name.clone(),
                type_name,
                default_value: column.default_value.clone(),
            });
        }
    }

    Ok(NewColumns {
        table_name: joined(key),
        columns: new_columns,
    })
}

fn extract_manual_migration_info(
    manual: &ManualMigrateData<'_>,
    plan: &super::MigratePlan,
) -> Result<ManualMigrationInfo, FormattingErrors> {
    let changed_tables = manual
        .changed_tables
        .iter()
        .map(|&table| extract_recreated_columns(table, plan))
        .collect::<Result<Vec<_>, FormattingErrors>>()?;

    Ok(ManualMigrationInfo {
        schema_hash: manual.hash,
        changed_tables,
    })
}

/// Unlike `extract_column_changes`, this matches columns by name,
/// since a recreated table may reorder, add or remove them.
fn extract_recreated_columns(
    key: ModuleItemKey<'_, TableDef>,
    plan: &super::MigratePlan,
) -> Result<ColumnChanges, FormattingErrors> {
    let not_found = || FormattingErrors::TableNotFound {
        table: (&*joined(key)).into(),
    };
    let (old_owning, old_table) = plan.old.find_table(key).ok_or_else(not_found)?;
    let (new_owning, new_table) = plan.new.find_table(key).ok_or_else(not_found)?;
    let resolve = |owning: &ModuleDef, ty: &AlgebraicType| {
        WithTypespace::new(owning.typespace(), ty)
            .resolve_refs()
            .map_err(|_| FormattingErrors::TypeResolution)
    };
    let old_columns = old_table
        .columns
        .iter()
        .map(|c| Ok((c.name.to_string(), resolve(old_owning, &c.ty)?)))
        .collect::<Result<Vec<_>, FormattingErrors>>()?;
    let new_columns = new_table
        .columns
        .iter()
        .map(|c| Ok((c.name.to_string(), resolve(new_owning, &c.ty)?)))
        .collect::<Result<Vec<_>, FormattingErrors>>()?;

    let mut changes = Vec::new();
    diff_members("", &old_columns, &new_columns, &mut changes);

    Ok(ColumnChanges {
        table_name: joined(key),
        changes,
    })
}

/// Pushes the changes between two lists of named members (columns, fields or variants),
/// matching members by name.
fn diff_members(
    prefix: &str,
    old: &[(String, AlgebraicType)],
    new: &[(String, AlgebraicType)],
    changes: &mut Vec<ColumnChange>,
) {
    for (name, new_ty) in new {
        let path = format!("{prefix}{name}");
        match old.iter().find(|(old_name, _)| old_name == name) {
            Some((_, old_ty)) => diff_types(path, old_ty, new_ty, changes),
            None => changes.push(ColumnChange::Added {
                name: path,
                type_name: new_ty.clone(),
            }),
        }
    }
    for (name, old_ty) in old {
        if !new.iter().any(|(new_name, _)| new_name == name) {
            changes.push(ColumnChange::Removed {
                name: format!("{prefix}{name}"),
                type_name: old_ty.clone(),
            });
        }
    }
}

/// Pushes the innermost changes between two resolved types,
/// so a change deep inside a large type doesn't print the whole type.
fn diff_types(path: String, old: &AlgebraicType, new: &AlgebraicType, changes: &mut Vec<ColumnChange>) {
    if old == new {
        return;
    }
    let found = changes.len();
    match (old, new) {
        (AlgebraicType::Product(old_ty), AlgebraicType::Product(new_ty)) => {
            let members = |ty: &spacetimedb_sats::ProductType| {
                let elements = ty.elements.iter().enumerate();
                elements
                    .map(|(i, e)| (member_name(e.name.as_deref(), i), e.algebraic_type.clone()))
                    .collect::<Vec<_>>()
            };
            diff_members(&format!("{path}."), &members(old_ty), &members(new_ty), changes);
        }
        (AlgebraicType::Sum(old_ty), AlgebraicType::Sum(new_ty)) => {
            let members = |ty: &spacetimedb_sats::SumType| {
                let variants = ty.variants.iter().enumerate();
                variants
                    .map(|(i, v)| (member_name(v.name.as_deref(), i), v.algebraic_type.clone()))
                    .collect::<Vec<_>>()
            };
            diff_members(&format!("{path}."), &members(old_ty), &members(new_ty), changes);
        }
        (AlgebraicType::Array(old_ty), AlgebraicType::Array(new_ty)) => {
            diff_types(format!("{path}[]"), &old_ty.elem_ty, &new_ty.elem_ty, changes);
        }
        _ => {}
    }
    // Nothing differed member by member, e.g. members were reordered, so report the whole type.
    if changes.len() == found {
        changes.push(ColumnChange::TypeChanged {
            name: path,
            old_type: old.clone(),
            new_type: new.clone(),
        });
    }
}

fn member_name(name: Option<&str>, index: usize) -> String {
    name.map_or_else(|| index.to_string(), str::to_owned)
}
