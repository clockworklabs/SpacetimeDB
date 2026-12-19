//! Schema data structures.
//! These are used at runtime by the vm to store the schema of the database.
//! They are mirrored in the system tables -- see `spacetimedb_core::db::datastore::system_tables`.
//! Types in this file are not public ABI or API and may be changed at any time; it's the system tables that cannot.

// TODO(1.0): change all the `RawIdentifier`s in this file to `Identifier`.
// This doesn't affect the ABI so can wait until 1.0.

use crate::def::error::{DefType, SchemaError};
use crate::relation::{combine_constraints, Column, DbTable, FieldName, Header};
use crate::table_name::TableName;
use core::mem;
use itertools::Itertools;
use spacetimedb_lib::db::auth::{StAccess, StTableType};
use spacetimedb_lib::db::raw_def::v9::RawSql;
use spacetimedb_lib::db::raw_def::{generate_cols_name, RawConstraintDefV8};
use spacetimedb_lib::Hash as SpacetimeHash;
use spacetimedb_primitives::*;
use spacetimedb_sats::product_value::InvalidFieldError;
use spacetimedb_sats::raw_identifier::{RawIdentifier, RawNamespacedIdentifier};
use spacetimedb_sats::{AlgebraicType, ProductType, ProductTypeElement, WithTypespace};
use std::collections::BTreeMap;
use std::sync::Arc;

use crate::def::{
    ColumnDef, ConstraintData, ConstraintDef, IndexAlgorithm, IndexDef, ModuleDef, ModuleDefLookup, OutboxDef,
    RawModuleDefVersion, ScheduleDef, SequenceDef, TableDef, UniqueConstraintData, ViewColumnDef, ViewDef,
};
use crate::identifier::{Identifier, NamespacePath, NamespacedIdentifier};
use crate::reducer_name::ReducerName;

/// The local part of a stored, possibly namespaced name.
///
/// Names in the database carry the namespace of the module that owns them, so recovering the
/// local name means removing exactly that prefix. Splitting on the last `.` is wrong: a V9
/// index, constraint or sequence name may itself contain dots (see the `wacky_names` test),
/// in which case the final segment is not the local name and the comparison spuriously fails.
fn strip_namespace<'a>(stored: &'a str, namespace: &NamespacePath) -> anyhow::Result<&'a str> {
    namespace
        .strip_from(stored)
        .ok_or_else(|| anyhow::anyhow!("Name `{stored}` is not in the expected namespace `{namespace}`"))
}

/// Helper trait documenting allowing schema entities to be built from a validated `ModuleDef`.
pub trait Schema: Sized {
    /// The `Def` type corresponding to this schema type.
    type Def: ModuleDefLookup;
    /// The `Id` type corresponding to this schema type.
    type Id;
    /// The `Id` type corresponding to the parent of this schema type.
    /// Set to `()` if there is no parent.
    type ParentId;

    /// Construct a schema entity from a validated `ModuleDef`.
    /// Panics if `module_def` does not contain `def`.
    ///
    /// If this schema entity contains children (e.g. if it is a table schema), they should be constructed with
    /// IDs set to `ChildId::SENTINEL`.
    ///
    /// If this schema entity contains `AlgebraicType`s, they should be fully resolved by this function (via
    /// `WithTypespace::resolve_refs`). This means they will no longer contain references to any typespace (and be non-recursive).
    /// This is necessary because the database does not currently attempt to handle typespaces / recursive types.
    fn from_module_def(module_def: &ModuleDef, def: &Self::Def, parent_id: Self::ParentId, id: Self::Id) -> Self;

    /// Check that a schema entity is compatible with a definition.
    fn check_compatible(&self, module_def: &ModuleDef, def: &Self::Def) -> Result<(), anyhow::Error>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewDefInfo {
    pub view_id: ViewId,
    pub is_anonymous: bool,
    /// The view's declared parameters, in position order, as stored in `st_view_param`.
    ///
    /// Types are unresolved: a user-defined parameter type is an [`AlgebraicType::Ref`].
    /// These are not SQL-ready column types.
    /// They are used to check argument counts, and to decide which parameters SQL literals can express.
    pub params: ProductType,
}

impl ViewDefInfo {
    /// Builds [`Self::params`] from a view's parameter columns.
    ///
    /// Both schema paths use this: the one built from a [`ViewDef`] and the one loaded from `st_view_param`,
    /// so a fresh schema and a reloaded one agree.
    pub fn params_from_columns(columns: impl IntoIterator<Item = (RawIdentifier, AlgebraicType)>) -> ProductType {
        columns
            .into_iter()
            .map(|(name, ty)| ProductTypeElement::new_named(ty, name))
            .collect()
    }
}

pub const VIEW_ARG_HASH_COL: ColId = ColId(0);

/// A wrapper around a [`TableSchema`] for views.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableOrViewSchema {
    pub table_id: TableId,
    pub view_info: Option<ViewDefInfo>,
    pub table_name: TableName,
    pub table_access: StAccess,
    inner: Arc<TableSchema>,
}

impl From<Arc<TableSchema>> for TableOrViewSchema {
    fn from(inner: Arc<TableSchema>) -> Self {
        Self {
            table_id: inner.table_id,
            view_info: inner.view_info.clone(),
            table_name: inner.table_name.clone(),
            table_access: inner.table_access,
            inner,
        }
    }
}

impl TableOrViewSchema {
    /// Is this schema that of a view?
    pub fn is_view(&self) -> bool {
        self.view_info.is_some()
    }

    /// Is this schema that of an anonymous view?
    pub fn is_anonymous_view(&self) -> bool {
        self.view_info.as_ref().is_some_and(|view_info| view_info.is_anonymous)
    }

    /// Returns the [`TableSchema`] of the underlying datastore table.
    /// For views, this schema will include the internal `arg_hash` column when present.
    pub fn inner(&self) -> Arc<TableSchema> {
        self.inner.clone()
    }

    /// Returns the public columns of this table.
    ///
    /// The [`ColId`]s in this list do not necessarily correspond to their position in this list.
    /// Rather they correspond to the position of the column in the physical datastore table.
    /// This is important since this method may not return all columns recorded in the datastore.
    /// For views in particular it will not include the internal `arg_hash` column.
    /// Hence columns in this list should be looked up by their [`ColId`] - not their position.
    pub fn public_columns(&self) -> &[ColumnSchema] {
        &self.inner.columns[self.inner.num_private_cols()..]
    }

    /// Check if the `col_name` exist on this [`TableOrViewSchema`]
    pub fn get_column_by_name(&self, col_name: &str) -> Option<&ColumnSchema> {
        self.public_columns().iter().find(|x| &*x.col_name == col_name)
    }

    /// Check if the `col_name` exists on this [`TableOrViewSchema`], prioritizing alias over canonical name.
    pub fn get_column_by_name_or_alias(&self, col_name: &str) -> Option<&ColumnSchema> {
        self.public_columns()
            .iter()
            .find(|col| col.alias.as_deref().is_some_and(|alias| alias == col_name))
            .or_else(|| self.get_column_by_name(col_name))
    }
}

pub use spacetimedb_lib::db::raw_def::v10::TableCachePolicy;

/// A data structure representing the schema of a database table.
///
/// This struct holds information about the table, including its identifier,
/// name, columns, indexes, constraints, sequences, type, and access rights.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableSchema {
    /// The unique identifier of the table within the database.
    pub table_id: TableId,

    /// The name of the table.
    pub table_name: TableName,

    /// The source-level (accessor) name of the table, for client codegen.
    /// Namespaced for submodule tables, matching `table_name`.
    pub alias: Option<NamespacedIdentifier>,

    /// Is this the backing table of a view?
    pub view_info: Option<ViewDefInfo>,

    /// The columns of the table.
    /// The ordering of the columns is significant. Columns are frequently identified by `ColId`, that is, position in this list.
    pub columns: Vec<ColumnSchema>,

    /// The primary key of the table, if present. Must refer to a valid column.
    ///
    /// Currently, there must be a unique constraint and an index corresponding to the primary key.
    /// Eventually, we may remove the requirement for an index.
    ///
    /// The database engine does not actually care about this, but client code generation does.
    pub primary_key: Option<ColId>,

    /// The indexes on the table.
    pub indexes: Vec<IndexSchema>,

    /// The constraints on the table.
    pub constraints: Vec<ConstraintSchema>,

    /// The sequences on the table.
    pub sequences: Vec<SequenceSchema>,

    /// Whether the table was created by a user or by the system.
    pub table_type: StTableType,

    /// The visibility of the table.
    pub table_access: StAccess,

    /// Stored in `st_table_cache_policy` and set when the table is created.
    /// Changing this field alone does not change how the table stores its pages.
    pub cache_policy: TableCachePolicy,

    /// The schedule for the table, if present.
    pub schedule: Option<ScheduleSchema>,

    /// Whether this is an event table.
    pub is_event: bool,

    /// Outbox configuration if this is an outbox table.
    pub outbox: Option<OutboxSchema>,

    /// Cache for `row_type_for_table` in the data store.
    pub row_type: ProductType,
}

/// Converts a list of columns to a table's row type.
pub fn columns_to_row_type(columns: &[ColumnSchema]) -> ProductType {
    ProductType::new(columns.iter().map(ProductTypeElement::from).collect())
}

impl TableSchema {
    /// Create a table schema.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        table_id: TableId,
        table_name: TableName,
        view_info: Option<ViewDefInfo>,
        columns: Vec<ColumnSchema>,
        indexes: Vec<IndexSchema>,
        constraints: Vec<ConstraintSchema>,
        sequences: Vec<SequenceSchema>,
        table_type: StTableType,
        table_access: StAccess,
        schedule: Option<ScheduleSchema>,
        primary_key: Option<ColId>,
        is_event: bool,
        alias: Option<NamespacedIdentifier>,
        outbox: Option<OutboxSchema>,
    ) -> Self {
        Self {
            row_type: columns_to_row_type(&columns),
            table_id,
            table_name,
            view_info,
            columns,
            indexes,
            constraints,
            sequences,
            table_type,
            table_access,
            cache_policy: TableCachePolicy::default(),
            schedule,
            primary_key,
            is_event,
            alias,
            outbox,
        }
    }

    /// Create a `TableSchema` corresponding to a product type.
    /// For use in tests.
    #[cfg(any(test, feature = "test"))]
    pub fn from_product_type(ty: ProductType) -> TableSchema {
        let columns = ty
            .elements
            .iter()
            .enumerate()
            .map(|(col_pos, element)| ColumnSchema {
                table_id: TableId::SENTINEL,
                col_pos: ColId(col_pos as _),
                col_name: element
                    .name
                    .clone()
                    .map(Identifier::new_unsafe_assume_valid)
                    .unwrap_or_else(|| Identifier::for_test(format!("col{col_pos}"))),
                col_type: element.algebraic_type.clone(),
                alias: None,
            })
            .collect();

        TableSchema::new(
            TableId::SENTINEL,
            TableName::for_test("TestTable"),
            None,
            columns,
            vec![],
            vec![],
            vec![],
            StTableType::User,
            StAccess::Public,
            None,
            None,
            false,
            None,
            None,
        )
    }

    /// Is this the backing table for a view?
    pub fn is_view(&self) -> bool {
        self.view_info.is_some()
    }

    /// Is this the backing table for an anonymous view?
    pub fn is_anonymous_view(&self) -> bool {
        self.view_info.as_ref().is_some_and(|view_info| view_info.is_anonymous)
    }

    /// How many private columns does this table have?
    /// Will only be non-zero in the case of views.
    pub fn num_private_cols(&self) -> usize {
        usize::from(self.is_view())
    }

    /// Update the table id of this schema.
    /// For use by the core database engine after assigning a table id.
    pub fn update_table_id(&mut self, id: TableId) {
        self.table_id = id;
        self.columns.iter_mut().for_each(|c| c.table_id = id);
        self.indexes.iter_mut().for_each(|i| i.table_id = id);
        self.constraints.iter_mut().for_each(|c| c.table_id = id);
        self.sequences.iter_mut().for_each(|s| s.table_id = id);
        if let Some(s) = self.schedule.as_mut() {
            s.table_id = id;
        }
    }

    /// Reset all the ids in this schema to sentinel values.
    /// It is useful when cloning a schema to create a new table.
    pub fn reset(&mut self) {
        self.update_table_id(TableId::SENTINEL);
        self.indexes.iter_mut().for_each(|i| i.index_id = IndexId::SENTINEL);
        self.sequences
            .iter_mut()
            .for_each(|i| i.sequence_id = SequenceId::SENTINEL);
        self.constraints
            .iter_mut()
            .for_each(|i| i.constraint_id = ConstraintId::SENTINEL);
        self.row_type = columns_to_row_type(&self.columns);
    }

    /// Convert a table schema into a list of columns.
    pub fn into_columns(self) -> Vec<ColumnSchema> {
        self.columns
    }

    /// Get the columns of the table. Only immutable access to the columns is provided.
    /// The ordering of the columns is significant. Columns are frequently identified by `ColId`, that is, position in this list.
    pub fn columns(&self) -> &[ColumnSchema] {
        &self.columns
    }

    /// How many columns does this table have?
    pub fn num_cols(&self) -> usize {
        self.columns.len()
    }

    /// Extracts all the [Self::indexes], [Self::sequences], and [Self::constraints].
    pub fn take_adjacent_schemas(&mut self) -> (Vec<IndexSchema>, Vec<SequenceSchema>, Vec<ConstraintSchema>) {
        (
            mem::take(&mut self.indexes),
            mem::take(&mut self.sequences),
            mem::take(&mut self.constraints),
        )
    }

    // Crud operation on adjacent schemas

    /// Add OR replace the [SequenceSchema]
    pub fn update_sequence(&mut self, of: SequenceSchema) {
        if let Some(x) = self.sequences.iter_mut().find(|x| x.sequence_id == of.sequence_id) {
            *x = of;
        } else {
            self.sequences.push(of);
        }
    }

    /// Removes the given `sequence_id`
    pub fn remove_sequence(&mut self, sequence_id: SequenceId) -> Option<SequenceSchema> {
        find_remove(&mut self.sequences, |x| x.sequence_id == sequence_id)
    }

    /// Add OR replace the [IndexSchema]
    pub fn update_index(&mut self, of: IndexSchema) {
        if let Some(x) = self.indexes.iter_mut().find(|x| x.index_id == of.index_id) {
            *x = of;
        } else {
            self.indexes.push(of);
        }
    }

    /// Removes the given `index_id`
    pub fn remove_index(&mut self, index_id: IndexId) -> Option<IndexSchema> {
        find_remove(&mut self.indexes, |x| x.index_id == index_id)
    }

    /// Add OR replace the [ConstraintSchema]
    pub fn update_constraint(&mut self, of: ConstraintSchema) {
        if let Some(x) = self
            .constraints
            .iter_mut()
            .find(|x| x.constraint_id == of.constraint_id)
        {
            *x = of;
        } else {
            self.constraints.push(of);
        }
    }

    /// Removes the given `index_id`
    pub fn remove_constraint(&mut self, constraint_id: ConstraintId) -> Option<ConstraintSchema> {
        find_remove(&mut self.constraints, |x| x.constraint_id == constraint_id)
    }

    /// Concatenate the column names from the `columns`
    ///
    /// WARNING: If the `ColId` not exist, is skipped.
    /// TODO(Tyler): This should return an error and not allow this to be constructed
    /// if there is an invalid `ColId`
    pub fn generate_cols_name(&self, columns: &ColList) -> String {
        generate_cols_name(columns, |p| self.get_column(p.idx()).map(|c| &*c.col_name))
    }

    /// Check if the specified `field` exists in this [TableSchema].
    ///
    /// # Warning
    ///
    /// This function ignores the `table_id` when searching for a column.
    pub fn get_column_by_field(&self, field: FieldName) -> Option<&ColumnSchema> {
        self.get_column(field.col.idx())
    }

    /// Look up a list of columns by their positions in the table.
    /// Invalid column positions are permitted.
    pub fn get_columns<'a>(
        &'a self,
        columns: &'a ColList,
    ) -> impl 'a + Iterator<Item = (ColId, Option<&'a ColumnSchema>)> {
        columns.iter().map(|col| (col, self.columns.get(col.idx())))
    }

    /// Get a reference to a column by its position (`pos`) in the table.
    pub fn get_column(&self, pos: usize) -> Option<&ColumnSchema> {
        self.columns.get(pos)
    }

    /// Check if the `col_name` exist on this [TableSchema]
    pub fn get_column_by_name(&self, col_name: &str) -> Option<&ColumnSchema> {
        self.columns.iter().find(|x| &*x.col_name == col_name)
    }

    /// Check if the `col_name` exists on this [TableSchema], prioritizing alias over canonical name.
    pub fn get_column_by_name_or_alias(&self, col_name: &str) -> Option<&ColumnSchema> {
        self.columns
            .iter()
            .find(|col| col.alias.as_deref().is_some_and(|alias| alias == col_name))
            .or_else(|| self.get_column_by_name(col_name))
    }

    /// Check if the `col_name` exist on this [TableSchema]
    ///
    /// Warning: It ignores the `table_name`
    pub fn get_column_id_by_name(&self, col_name: &str) -> Option<ColId> {
        self.columns
            .iter()
            .position(|x| &*x.col_name == col_name)
            .map(|x| x.into())
    }

    /// Check if the `col_name` exists on this [TableSchema], prioritizing alias over canonical name.
    ///
    /// Warning: It ignores the `table_name`.
    pub fn get_column_id_by_name_or_alias(&self, col_name: &str) -> Option<ColId> {
        self.columns
            .iter()
            .position(|col| col.alias.as_deref().is_some_and(|alias| alias == col_name))
            .or_else(|| self.get_column_id_by_name(col_name).map(|id| id.idx()))
            .map(Into::into)
    }

    /// Check whether `name` matches table alias or canonical table name.
    pub fn matches_name_or_alias(&self, name: &str) -> bool {
        self.alias.as_deref().is_some_and(|alias| alias == name) || self.table_name.as_ref() == name
    }

    /// Retrieve the column ids for this index id
    pub fn col_list_for_index_id(&self, index_id: IndexId) -> ColList {
        self.indexes
            .iter()
            .find(|schema| schema.index_id == index_id)
            .map(|schema| schema.index_algorithm.columns())
            .map(|cols| ColList::from_iter(cols.iter()))
            .unwrap_or_else(ColList::empty)
    }

    /// Is there a unique constraint for this set of columns?
    pub fn is_unique(&self, cols: &impl PartialEq<ColList>) -> bool {
        self.constraints
            .iter()
            .filter_map(|cs| cs.data.unique_columns())
            .any(|unique_cols| *cols == **unique_cols)
    }

    /// Project the fields from the supplied `indexes`.
    pub fn project(&self, indexes: impl Iterator<Item = ColId>) -> Result<Vec<&ColumnSchema>, InvalidFieldError> {
        indexes
            .map(|index| self.get_column(index.0 as usize).ok_or_else(|| index.into()))
            .collect()
    }

    /// Utility for project the fields from the supplied `indexes` that is a [ColList],
    /// used for when the list of field indexes have at least one value.
    pub fn project_not_empty(&self, indexes: ColList) -> Result<Vec<&ColumnSchema>, InvalidFieldError> {
        self.project(indexes.iter())
    }

    /// IMPORTANT: Is required to have this cached to avoid a perf drop on datastore operations
    pub fn get_row_type(&self) -> &ProductType {
        &self.row_type
    }

    /// Utility to avoid cloning in `row_type_for_table`
    pub fn into_row_type(self) -> ProductType {
        self.row_type
    }

    /// Iterate over the constraints on sets of columns on this table.
    fn backcompat_constraints_iter(&self) -> impl Iterator<Item = (ColList, Constraints)> + '_ {
        self.constraints
            .iter()
            .map(|x| -> (ColList, Constraints) {
                match &x.data {
                    ConstraintData::Unique(unique) => (unique.columns.clone().into(), Constraints::unique()),
                }
            })
            .chain(self.indexes.iter().map(|x| match &x.index_algorithm {
                IndexAlgorithm::BTree(btree) => (btree.columns.clone(), Constraints::indexed()),
                IndexAlgorithm::Hash(hash) => (hash.columns.clone(), Constraints::indexed()),
                IndexAlgorithm::Direct(direct) => (direct.column.into(), Constraints::indexed()),
            }))
            .chain(
                self.sequences
                    .iter()
                    .map(|x| (col_list![x.col_pos], Constraints::auto_inc())),
            )
            .chain(
                self.primary_key
                    .iter()
                    .map(|x| (col_list![*x], Constraints::primary_key())),
            )
    }

    /// Get backwards-compatible constraints for this table.
    ///
    /// This is closer to how `TableSchema` used to work.
    pub fn backcompat_constraints(&self) -> BTreeMap<ColList, Constraints> {
        combine_constraints(self.backcompat_constraints_iter())
    }

    /// Get backwards-compatible constraints for this table.
    ///
    /// Resolves the constraints per each column. If the column don't have one, auto-generate [Constraints::unset()].
    /// This guarantee all columns can be queried for it constraints.
    pub fn backcompat_column_constraints(&self) -> BTreeMap<ColList, Constraints> {
        let mut result = self.backcompat_constraints();
        for col in &self.columns {
            result.entry(col_list![col.col_pos]).or_insert(Constraints::unset());
        }
        result
    }

    /// Get the column corresponding to the primary key, if any.
    pub fn pk(&self) -> Option<&ColumnSchema> {
        self.primary_key.and_then(|pk| self.get_column(pk.0 as usize))
    }

    /// Verify the definitions of this schema are valid:
    /// - Check all names are not empty
    /// - All columns exists
    /// - Only 1 PK
    /// - Only 1 sequence per column
    /// - Only Btree Indexes
    ///
    /// Deprecated. This will eventually be replaced by the `schema` crate.
    pub fn validated(self) -> Result<Self, Vec<SchemaError>> {
        let mut errors = Vec::new();

        let columns_not_found = self
            .sequences
            .iter()
            .map(|x| (DefType::Sequence, x.sequence_name.clone(), ColList::new(x.col_pos)))
            .chain(self.indexes.iter().map(|x| {
                let cols = x.index_algorithm.columns().to_owned();
                (DefType::Index, x.index_name.clone(), cols)
            }))
            .chain(self.constraints.iter().map(|x| {
                (
                    DefType::Constraint,
                    x.constraint_name.clone(),
                    match &x.data {
                        ConstraintData::Unique(unique) => unique.columns.clone().into(),
                    },
                )
            }))
            .filter_map(|(ty, name, cols)| {
                let mut not_found_iter = self
                    .get_columns(&cols)
                    .filter(|(_, x)| x.is_none())
                    .map(|(col, _)| col)
                    .peekable();

                if not_found_iter.peek().is_none() {
                    None
                } else {
                    Some(SchemaError::ColumnsNotFound {
                        name,
                        table: self.table_name.clone(),
                        columns: not_found_iter.collect(),
                        ty,
                    })
                }
            });

        errors.extend(columns_not_found);

        errors.extend(self.columns.iter().filter_map(|x| {
            if x.col_name.is_empty() {
                Some(SchemaError::EmptyName {
                    table: self.table_name.clone(),
                    ty: DefType::Column,
                    id: x.col_pos.0 as _,
                })
            } else {
                None
            }
        }));

        errors.extend(self.indexes.iter().filter_map(|x| {
            if x.index_name.is_empty() {
                Some(SchemaError::EmptyName {
                    table: self.table_name.clone(),
                    ty: DefType::Index,
                    id: x.index_id.0,
                })
            } else {
                None
            }
        }));
        errors.extend(self.constraints.iter().filter_map(|x| {
            if x.constraint_name.is_empty() {
                Some(SchemaError::EmptyName {
                    table: self.table_name.clone(),
                    ty: DefType::Constraint,
                    id: x.constraint_id.0,
                })
            } else {
                None
            }
        }));

        errors.extend(self.sequences.iter().filter_map(|x| {
            if x.sequence_name.is_empty() {
                Some(SchemaError::EmptyName {
                    table: self.table_name.clone(),
                    ty: DefType::Sequence,
                    id: x.sequence_id.0,
                })
            } else {
                None
            }
        }));

        // Verify we don't have more than 1 auto_inc for the same column
        if let Some(err) = self
            .sequences
            .iter()
            .group_by(|&seq| seq.col_pos)
            .into_iter()
            .find_map(|(key, group)| {
                let count = group.count();
                if count > 1 {
                    Some(SchemaError::OneAutoInc {
                        table: self.table_name.clone(),
                        field: self.columns[key.idx()].col_name.clone(),
                    })
                } else {
                    None
                }
            })
        {
            errors.push(err);
        }

        if errors.is_empty() {
            Ok(self)
        } else {
            Err(errors)
        }
    }

    /// The C# and Rust SDKs are inconsistent about whether v8 column defs store resolved or unresolved algebraic types.
    /// This method works around this problem by copying the column types from the module def into the table schema.
    /// It can be removed once v8 is removed, since v9 will reject modules with an inconsistency like this.
    pub fn janky_fix_column_defs(&mut self, module_def: &ModuleDef) {
        // `janky_fix_column_defs` only runs for v8 modules, which have no submodules,
        // so the table is at the root.
        let full_name: NamespacedIdentifier = self.table_name.clone().into();
        let local_name = full_name.local_name().clone();
        for col in &mut self.columns {
            let def: &ColumnDef = module_def.lookup((&local_name, &col.col_name)).unwrap();
            col.col_type = def.ty.clone();
        }
        let root = NamespacePath::root();
        let table_def: &TableDef = module_def.expect_lookup((&root, &local_name));
        self.row_type = module_def.typespace()[table_def.product_type_ref]
            .as_product()
            .unwrap()
            .clone();
    }

    /// Normalize a `TableSchema`.
    /// The result is semantically equivalent, but may have reordered indexes, constraints, or sequences.
    /// Columns will not be reordered.
    pub fn normalize(&mut self) {
        self.indexes.sort_by(|a, b| a.index_name.cmp(&b.index_name));
        self.constraints
            .sort_by(|a, b| a.constraint_name.cmp(&b.constraint_name));
        self.sequences.sort_by(|a, b| a.sequence_name.cmp(&b.sequence_name));
    }
}

/// Removes and returns the first element satisfying `predicate` in `vec`.
fn find_remove<T>(vec: &mut Vec<T>, predicate: impl Fn(&T) -> bool) -> Option<T> {
    let pos = vec.iter().position(predicate)?;
    Some(vec.remove(pos))
}

/// Like `assert_eq!` for `anyhow`, but `$msg` is just a string, not a format string.
macro_rules! ensure_eq {
    ($a:expr, $b:expr, $msg:expr) => {
        if $a != $b {
            anyhow::bail!(
                "{0}: expected {1} == {2}:\n   {1}: {3:?}\n   {2}: {4:?}",
                $msg,
                stringify!($a),
                stringify!($b),
                $a,
                $b
            );
        }
    };
}

/// Returns the list of [`ColumnSchema`]s for a certain list of [`ColumnDef`]s.
pub fn column_schemas_from_defs(module_def: &ModuleDef, columns: &[ColumnDef], table_id: TableId) -> Vec<ColumnSchema> {
    columns
        .iter()
        .enumerate()
        .map(|(col_pos, def)| ColumnSchema::from_module_def(module_def, def, (), (table_id, col_pos.into())))
        .collect()
}

impl TableSchema {
    /// Generates a [`TableSchema`] for the purpose of client codegen.
    ///
    /// This is the schema defined in the module.
    /// It does not have any internal columns like the schema for the datastore.
    /// See [`Self::from_view_def_for_datastore`] for more details.
    pub fn from_view_def_for_codegen(module_def: &ModuleDef, view_def: &ViewDef) -> Self {
        module_def.expect_contains(view_def);

        let ViewDef {
            name,
            is_public,
            is_event,
            primary_key,
            return_columns,
            ..
        } = view_def;

        let columns = return_columns
            .iter()
            .map(|def| ColumnSchema::from_view_column_def(module_def, def))
            .enumerate()
            .map(|(i, schema)| (ColId::from(i), schema))
            .map(|(col_pos, schema)| ColumnSchema { col_pos, ..schema })
            .collect();
        let view_primary_key = (module_def.raw_module_def_version() == RawModuleDefVersion::V10)
            .then_some(*primary_key)
            .flatten();

        let table_access = if *is_public {
            StAccess::Public
        } else {
            StAccess::Private
        };

        TableSchema::new(
            TableId::SENTINEL,
            TableName::new(name.clone()),
            None,
            columns,
            vec![],
            vec![],
            vec![],
            StTableType::User,
            table_access,
            None,
            view_primary_key,
            *is_event,
            None,
            None,
        )
    }

    /// Generate a [`TableSchema`] for the purpose of materializing in the datastore.
    ///
    /// Note, every view is materialized by default. For example:
    /// ```rust,ignore
    /// #[table]
    /// pub struct MyTable {
    ///     a: u32,
    ///     b: u32,
    /// }
    ///
    /// #[view(accessor = my_view, public)]
    /// fn my_view(ctx: &ViewContext, x: u32, y: u32) -> Vec<MyTable> { ... }
    ///
    /// #[view(accessor = my_anonymous_view, public)]
    /// fn my_anonymous_view(ctx: &AnonymousViewContext) -> Vec<MyTable> { ... }
    ///
    /// #[view(accessor = my_parameterized_anonymous_view, public)]
    /// fn my_parameterized_anonymous_view(ctx: &AnonymousViewContext, x: u32, y: u32) -> Vec<MyTable> { ... }
    /// ```
    ///
    /// The above views are materialized with the following schema:
    ///
    /// my_view:
    ///
    /// | arg_hash | a   | b   |
    /// |----------|-----|-----|
    /// | u256     | u32 | u32 |
    ///
    /// my_anonymous_view:
    ///
    /// | arg_hash | a   | b   |
    /// |----------|-----|-----|
    /// | u256     | u32 | u32 |
    ///
    /// my_parameterized_anonymous_view:
    ///
    /// | arg_hash | a   | b   |
    /// |----------|-----|-----|
    /// | u256     | u32 | u32 |
    ///
    /// Note, `arg_hash` is an internal column not defined by the module.
    pub fn from_view_def_for_datastore(module_def: &ModuleDef, view_def: &ViewDef) -> Self {
        module_def.expect_contains(view_def);

        let ViewDef {
            name,
            is_public,
            is_event,
            is_anonymous,
            primary_key,
            return_columns,
            param_columns,
            accessor_name,
            ..
        } = view_def;

        let mut columns = Vec::with_capacity(return_columns.len() + 1);
        columns.push(ColumnSchema {
            table_id: TableId::SENTINEL,
            col_pos: VIEW_ARG_HASH_COL,
            col_name: Identifier::new_unsafe_assume_valid("arg_hash".into()),
            col_type: AlgebraicType::U256,
            alias: None,
        });

        columns.extend(
            return_columns
                .iter()
                .map(|def| ColumnSchema::from_view_column_def(module_def, def))
                .enumerate()
                .map(|(i, schema)| (ColId::from(1 + i), schema))
                .map(|(col_pos, schema)| ColumnSchema { col_pos, ..schema }),
        );

        let make_index_name = |col_list: &ColList| {
            let cols_name = generate_cols_name(col_list, |col| columns.get(col.idx()).map(|col| &*col.col_name));
            RawIdentifier::new(format!("{name}_{cols_name}_idx_btree"))
        };

        let make_constraint_name = |col_list: &ColList| {
            let cols_name = generate_cols_name(col_list, |col| columns.get(col.idx()).map(|col| &*col.col_name));
            RawIdentifier::new(format!("{name}_{cols_name}_key"))
        };

        let arg_hash_cols = col_list![VIEW_ARG_HASH_COL];
        let mut indexes = vec![IndexSchema {
            index_id: IndexId::SENTINEL,
            table_id: TableId::SENTINEL,
            index_name: make_index_name(&arg_hash_cols).into(),
            index_algorithm: IndexAlgorithm::BTree(arg_hash_cols.into()),
            alias: None,
        }];

        let mut constraints = vec![];
        let view_primary_key = (module_def.raw_module_def_version() == RawModuleDefVersion::V10)
            .then_some(primary_key.map(|pk| ColId::from(1 + pk.idx())))
            .flatten();

        if let Some(pk_col) = view_primary_key {
            let cols = col_list![VIEW_ARG_HASH_COL, pk_col];
            constraints.push(ConstraintSchema {
                table_id: TableId::SENTINEL,
                constraint_id: ConstraintId::SENTINEL,
                constraint_name: make_constraint_name(&cols).into(),
                data: ConstraintData::Unique(UniqueConstraintData {
                    columns: ColSet::from(cols.clone()),
                }),
            });
            indexes.push(IndexSchema {
                index_id: IndexId::SENTINEL,
                table_id: TableId::SENTINEL,
                index_name: make_index_name(&cols).into(),
                index_algorithm: IndexAlgorithm::BTree(cols.into()),
                alias: None,
            });
        }

        let table_access = if *is_public {
            StAccess::Public
        } else {
            StAccess::Private
        };

        let view_info = ViewDefInfo {
            view_id: ViewId::SENTINEL,
            is_anonymous: *is_anonymous,
            params: ViewDefInfo::params_from_columns(
                param_columns
                    .iter()
                    .map(|col| (col.name.clone().into(), col.ty.clone())),
            ),
        };

        TableSchema::new(
            TableId::SENTINEL,
            TableName::new(name.clone()),
            Some(view_info),
            columns,
            indexes,
            constraints,
            vec![],
            StTableType::User,
            table_access,
            None,
            None,
            *is_event,
            Some(accessor_name.clone().into()),
            None,
        )
    }
}

impl Schema for TableSchema {
    type Def = TableDef;
    type Id = TableId;
    type ParentId = ();

    // N.B. This implementation gives all children ID 0 (the auto-inc sentinel value.)
    fn from_module_def(
        module_def: &ModuleDef,
        def: &Self::Def,
        _parent_id: Self::ParentId,
        table_id: Self::Id,
    ) -> Self {
        module_def.expect_contains(def);

        let TableDef {
            name,
            product_type_ref: _,
            primary_key,
            columns,
            indexes,
            constraints,
            sequences,
            schedule,
            table_type,
            table_access,
            is_event,
            accessor_name,
            outbox,
            ..
        } = def;

        let columns = column_schemas_from_defs(module_def, columns, table_id);

        // note: these Ids are fixed up somewhere else, so we can just use 0 here...
        // but it would be nice to pass the correct values into this method.
        let indexes = indexes
            .values()
            .map(|def| IndexSchema::from_module_def(module_def, def, table_id, IndexId::SENTINEL))
            .collect();

        let sequences = sequences
            .values()
            .map(|def| SequenceSchema::from_module_def(module_def, def, table_id, SequenceId::SENTINEL))
            .collect();

        let constraints = constraints
            .values()
            .map(|def| ConstraintSchema::from_module_def(module_def, def, table_id, ConstraintId::SENTINEL))
            .collect();

        let schedule = schedule
            .as_ref()
            .map(|schedule| ScheduleSchema::from_module_def(module_def, schedule, table_id, ScheduleId::SENTINEL));

        let outbox = outbox.as_ref().map(|outbox| OutboxSchema {
            remote_reducer: outbox.remote_reducer.clone(),
            target_column: outbox.target_column,
            arg_columns: outbox.arg_columns.clone(),
            on_result_reducer: outbox.on_result_reducer.clone(),
            signature_hash: outbox.signature_hash,
        });

        let mut schema = TableSchema::new(
            table_id,
            TableName::new(name.clone()),
            None,
            columns,
            indexes,
            constraints,
            sequences,
            (*table_type).into(),
            (*table_access).into(),
            schedule,
            *primary_key,
            *is_event,
            Some(accessor_name.clone().into()),
            outbox,
        );
        schema.cache_policy = def.cache_policy;
        schema
    }

    fn check_compatible(&self, module_def: &ModuleDef, def: &Self::Def) -> Result<(), anyhow::Error> {
        // Both root and submodule tables are stored under their canonical name, qualified by
        // the namespace their module is mounted under. Check the whole thing, not just the
        // last segment: a table in `lib` must not validate against a root def of the same name.
        ensure_eq!(
            strip_namespace(&self.table_name, &def.namespace)?,
            &def.name[..],
            "Table name mismatch"
        );
        ensure_eq!(self.primary_key, def.primary_key, "Primary key mismatch");
        ensure_eq!(self.cache_policy, def.cache_policy, "Cache policy mismatch");
        let def_table_access: StAccess = (def.table_access).into();
        ensure_eq!(self.table_access, def_table_access, "Table access mismatch");
        let def_table_type: StTableType = (def.table_type).into();
        ensure_eq!(self.table_type, def_table_type, "Table type mismatch");

        for col in &self.columns {
            let col_def = def
                .columns
                .get(col.col_pos.0 as usize)
                .ok_or_else(|| anyhow::anyhow!("Column {} not found in definition", col.col_pos.0))?;
            col.check_compatible(module_def, col_def)?;
        }
        ensure_eq!(self.columns.len(), def.columns.len(), "Column count mismatch");

        // Index names in the DB are prefixed for submodule tables (e.g. "lib.library_table_id_idx_btree"),
        // but `def.indexes` is keyed by the local name.
        for index in &self.indexes {
            let index_def = def
                .indexes
                .get(strip_namespace(&index.index_name, &def.namespace)?)
                .ok_or_else(|| anyhow::anyhow!("Index {} not found in definition", index.index_id.0))?;
            index.check_compatible(module_def, index_def)?;
        }
        ensure_eq!(self.indexes.len(), def.indexes.len(), "Index count mismatch");

        // Like index names, constraint names are namespaced in the DB for submodule tables.
        for constraint in &self.constraints {
            let constraint_def = def
                .constraints
                .get(strip_namespace(&constraint.constraint_name, &def.namespace)?)
                .ok_or_else(|| anyhow::anyhow!("Constraint {} not found in definition", constraint.constraint_id.0))?;
            constraint.check_compatible(module_def, constraint_def)?;
        }
        ensure_eq!(
            self.constraints.len(),
            def.constraints.len(),
            "Constraint count mismatch"
        );

        // Like index names, sequence names are namespaced in the DB for submodule tables.
        for sequence in &self.sequences {
            let sequence_def = def
                .sequences
                .get(strip_namespace(&sequence.sequence_name, &def.namespace)?)
                .ok_or_else(|| anyhow::anyhow!("Sequence {} not found in definition", sequence.sequence_id.0))?;
            sequence.check_compatible(module_def, sequence_def)?;
        }
        ensure_eq!(self.sequences.len(), def.sequences.len(), "Sequence count mismatch");

        if let Some(schedule) = &self.schedule {
            let schedule_def = def
                .schedule
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("Schedule not found in definition"))?;
            schedule.check_compatible(module_def, schedule_def)?;
        }
        ensure_eq!(
            self.schedule.is_some(),
            def.schedule.is_some(),
            "Schedule presence mismatch"
        );

        if let Some(outbox) = &self.outbox {
            let outbox_def = def
                .outbox
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("Outbox not found in definition"))?;
            outbox.check_compatible(outbox_def)?;
        }
        ensure_eq!(self.outbox.is_some(), def.outbox.is_some(), "Outbox presence mismatch");
        Ok(())
    }
}

impl From<&TableSchema> for ProductType {
    fn from(value: &TableSchema) -> Self {
        value.row_type.clone()
    }
}

impl From<&TableSchema> for DbTable {
    fn from(value: &TableSchema) -> Self {
        DbTable::new(
            Arc::new(value.into()),
            value.table_id,
            value.table_type,
            value.table_access,
        )
    }
}

impl From<&TableSchema> for Header {
    fn from(value: &TableSchema) -> Self {
        let fields = value
            .columns
            .iter()
            .map(|x| Column::new(FieldName::new(value.table_id, x.col_pos), x.col_type.clone()))
            .collect();

        Header::new(
            value.table_id,
            value.table_name.clone(),
            fields,
            value.backcompat_constraints(),
        )
    }
}

impl From<TableSchema> for Header {
    fn from(schema: TableSchema) -> Self {
        // TODO: optimize.
        Header::from(&schema)
    }
}

/// A struct representing the schema of a database column.
#[derive(Debug, Clone, PartialEq, Eq, Ord, PartialOrd)]
pub struct ColumnSchema {
    /// The ID of the table this column is attached to.
    pub table_id: TableId,
    /// The position of the column within the table.
    pub col_pos: ColId,
    /// The name of the column. Unique within the table.
    pub col_name: Identifier,

    pub alias: Option<Identifier>,
    /// The type of the column. This will never contain any `AlgebraicTypeRef`s,
    /// that is, it will be resolved.
    pub col_type: AlgebraicType,
}

impl spacetimedb_memory_usage::MemoryUsage for ColumnSchema {
    fn heap_usage(&self) -> usize {
        let Self {
            table_id,
            col_pos,
            col_name,
            col_type,
            ..
        } = self;
        table_id.heap_usage() + col_pos.heap_usage() + col_name.heap_usage() + col_type.heap_usage()
    }
}

impl ColumnSchema {
    #[cfg(any(test, feature = "test"))]
    pub fn for_test(pos: impl Into<ColId>, name: impl AsRef<str>, ty: AlgebraicType) -> Self {
        Self {
            table_id: TableId::SENTINEL,
            col_pos: pos.into(),
            col_name: Identifier::for_test(name),
            col_type: ty,
            alias: None,
        }
    }

    fn from_view_column_def(module_def: &ModuleDef, def: &ViewColumnDef) -> Self {
        let col_type = WithTypespace::new(module_def.typespace(), &def.ty)
            .resolve_refs()
            .expect("validated module should have all types resolve");
        ColumnSchema {
            table_id: TableId::SENTINEL,
            col_pos: def.col_id,
            col_name: def.name.clone(),
            col_type,
            alias: Some(def.accessor_name.clone()),
        }
    }
}

impl Schema for ColumnSchema {
    type Def = ColumnDef;
    type ParentId = ();
    // This is not like the other ID types: it's a tuple of the table ID and the column position.
    // A `ColId` alone does NOT suffice to identify a column!
    type Id = (TableId, ColId);

    fn from_module_def(
        module_def: &ModuleDef,
        def: &ColumnDef,
        _parent_id: (),
        (table_id, col_pos): (TableId, ColId),
    ) -> Self {
        let col_type = WithTypespace::new(module_def.typespace(), &def.ty)
            .resolve_refs()
            .expect("validated module should have all types resolve");
        ColumnSchema {
            table_id,
            col_pos,
            col_name: def.name.clone(),
            col_type,
            alias: Some(def.accessor_name.clone()),
        }
    }

    fn check_compatible(&self, module_def: &ModuleDef, def: &Self::Def) -> Result<(), anyhow::Error> {
        ensure_eq!(&self.col_name[..], &def.name[..], "Column name mismatch");
        let resolved_def_ty = WithTypespace::new(module_def.typespace(), &def.ty).resolve_refs()?;
        ensure_eq!(self.col_type, resolved_def_ty, "Column type mismatch");
        ensure_eq!(self.col_pos, def.col_id, "Column ID mismatch");
        Ok(())
    }
}

impl From<&ColumnSchema> for ProductTypeElement {
    fn from(value: &ColumnSchema) -> Self {
        Self {
            name: Some(value.col_name.clone().into()),
            algebraic_type: value.col_type.clone(),
        }
    }
}

impl From<ColumnSchema> for Column {
    fn from(schema: ColumnSchema) -> Self {
        Column {
            field: FieldName {
                table: schema.table_id,
                col: schema.col_pos,
            },
            algebraic_type: schema.col_type,
        }
    }
}

/// Contextualizes a reference to a [ColumnSchema] with the name of the table the column is attached to.
#[derive(Debug, Clone)]
pub struct ColumnSchemaRef<'a> {
    /// The column we are referring to.
    pub column: &'a ColumnSchema,
    /// The name of the table the column is attached to.
    pub table_name: &'a RawIdentifier,
}

impl From<ColumnSchemaRef<'_>> for ProductTypeElement {
    fn from(value: ColumnSchemaRef) -> Self {
        ProductTypeElement::new(
            value.column.col_type.clone(),
            Some(value.column.col_name.clone().into()),
        )
    }
}

/// Represents a schema definition for a database sequence.
///
/// Previous versions of this definition exposed options `start`, `min_value`, `max_value` and `increment`.
/// SpacetimeDB never exercised these options in any useful way,
/// and supporting them caused considerable implementation burden,
/// so we chose to remove them.
/// All sequences start at some arbitrary nonnegative value near zero,
/// have the range of the non-negative `i128`s,
/// and increment by 1.
/// Raw defs still have these values, but we reject any def that uses values other than the defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequenceSchema {
    /// The unique identifier for the sequence within a database.
    pub sequence_id: SequenceId,
    /// The name of the sequence. Namespaced for submodule tables.
    /// Deprecated. In the future, sequences will be identified by col_pos.
    pub sequence_name: RawNamespacedIdentifier,
    /// The ID of the table associated with the sequence.
    pub table_id: TableId,
    /// The position of the column associated with this sequence.
    pub col_pos: ColId,
    /// The starting point for this schema, i.e. the first value from it.
    ///
    /// For user-defined sequences, this will be [`Self::START`].
    /// For system-defiend sequences, it will be a higher value,
    /// as we reserve a range of values in system-defined sequences for IDs of future system-defined rows.
    pub start: i128,
}

impl spacetimedb_memory_usage::MemoryUsage for SequenceSchema {
    fn heap_usage(&self) -> usize {
        let Self {
            sequence_id,
            sequence_name,
            table_id,
            col_pos,
            start,
        } = self;
        sequence_id.heap_usage()
            + sequence_name.heap_usage()
            + table_id.heap_usage()
            + col_pos.heap_usage()
            + start.heap_usage()
    }
}

impl SequenceSchema {
    /// Value to fill into the `increment` field of `StSequenceRow`.
    ///
    /// All sequences increment by 1.
    pub const INCREMENT: i128 = SequenceDef::INCREMENT;
    /// Value to fill into the `start` field of `StSequenceRow`.
    ///
    /// User-defined sequences start at 1.
    const START: i128 = 1;
    /// Value to fill into the `min_value` field of `StSequenceRow`.
    ///
    /// All sequences have a minimum value the same as their start, which is 1.
    pub const MIN_VALUE: i128 = Self::START;
    /// Value to fill into the `max_value` field of `StSequenceRow`.
    ///
    /// All sequences have a max value of the largest representable value.
    pub const MAX_VALUE: i128 = i128::MAX;
}

impl Schema for SequenceSchema {
    type Def = SequenceDef;
    type Id = SequenceId;
    type ParentId = TableId;

    fn from_module_def(module_def: &ModuleDef, def: &Self::Def, parent_id: Self::ParentId, id: Self::Id) -> Self {
        module_def.expect_contains(def);

        SequenceSchema {
            sequence_id: id,
            sequence_name: def.name.clone().into(),
            table_id: parent_id,
            col_pos: def.column,
            start: Self::START,
        }
    }

    fn check_compatible(&self, _module_def: &ModuleDef, def: &Self::Def) -> Result<(), anyhow::Error> {
        // Sequence names are namespaced in the DB for submodule tables; def.name is local.
        ensure_eq!(
            strip_namespace(&self.sequence_name, &def.namespace)?,
            &def.name[..],
            "Sequence name mismatch"
        );
        ensure_eq!(self.col_pos, def.column, "Sequence column mismatch");
        Ok(())
    }
}

/// Marks a table as a timer table for a scheduled reducer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleSchema {
    /// The identifier of the table.
    pub table_id: TableId,

    /// The identifier of the schedule.
    pub schedule_id: ScheduleId,

    /// The name of the schedule.
    pub schedule_name: Identifier,

    /// The name of the reducer or procedure to call.
    ///
    /// Namespaced for submodule tables (e.g. `"lib.library_scheduled_procedure"`),
    /// since that is how the scheduler resolves it.
    pub function_name: NamespacedIdentifier,

    /// The column containing the `ScheduleAt` enum.
    pub at_column: ColId,
}

impl ScheduleSchema {
    #[cfg(any(test, feature = "test"))]
    pub fn for_test(name: impl AsRef<str>, function: impl AsRef<str>, at: impl Into<ColId>) -> Self {
        Self {
            table_id: TableId::SENTINEL,
            schedule_id: ScheduleId::SENTINEL,
            schedule_name: Identifier::for_test(name.as_ref()),
            function_name: Identifier::for_test(function.as_ref()).into(),
            at_column: at.into(),
        }
    }
}

impl Schema for ScheduleSchema {
    type Def = ScheduleDef;

    type Id = ScheduleId;

    type ParentId = TableId;

    fn from_module_def(module_def: &ModuleDef, def: &Self::Def, parent_id: Self::ParentId, id: Self::Id) -> Self {
        module_def.expect_contains(def);

        ScheduleSchema {
            table_id: parent_id,
            schedule_id: id,
            schedule_name: def.name.clone(),
            function_name: def.function_name.clone().into(),
            at_column: def.at_column,
            // Ignore def.at_column and id_column. Those are recovered at runtime.
        }
    }

    fn check_compatible(&self, _module_def: &ModuleDef, def: &Self::Def) -> Result<(), anyhow::Error> {
        ensure_eq!(&self.schedule_name[..], &def.name[..], "Schedule name mismatch");
        // For submodule tables the stored function name is namespaced
        // (e.g. `"lib.library_scheduled_procedure"`) while `def.function_name` is local.
        ensure_eq!(
            strip_namespace(&self.function_name, &def.namespace)?,
            &def.function_name[..],
            "Schedule function name mismatch"
        );
        Ok(())
    }
}

/// Marks a table as an outbox table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxSchema {
    /// The reducer to invoke on the target database.
    pub remote_reducer: ReducerName,
    /// Column containing the receiver database identity.
    pub target_column: ColId,
    /// Columns to encode as reducer arguments, in receiver parameter order.
    pub arg_columns: Vec<ColId>,
    /// Local reducer to invoke with the remote result before acknowledging this stream.
    pub on_result_reducer: Option<ReducerName>,
    /// Hash of the receiver reducer signature as seen by the sender bindings.
    pub signature_hash: SpacetimeHash,
}

impl OutboxSchema {
    fn check_compatible(&self, def: &OutboxDef) -> Result<(), anyhow::Error> {
        ensure_eq!(
            &self.remote_reducer,
            &def.remote_reducer,
            "Outbox remote reducer mismatch"
        );
        ensure_eq!(self.target_column, def.target_column, "Outbox target column mismatch");
        ensure_eq!(&self.arg_columns, &def.arg_columns, "Outbox arg columns mismatch");
        ensure_eq!(
            &self.on_result_reducer,
            &def.on_result_reducer,
            "Outbox on_result reducer mismatch"
        );
        ensure_eq!(
            &self.signature_hash,
            &def.signature_hash,
            "Outbox signature hash mismatch"
        );
        Ok(())
    }
}

/// A struct representing the schema of a database index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexSchema {
    /// The unique ID of the index within the schema.
    pub index_id: IndexId,
    /// The ID of the table associated with the index.
    pub table_id: TableId,
    /// The name of the index. This should not be assumed to follow any particular format.
    /// Unique within the database. Namespaced for submodule tables.
    pub index_name: RawNamespacedIdentifier,

    pub alias: Option<RawNamespacedIdentifier>,
    /// The data for the schema.
    pub index_algorithm: IndexAlgorithm,
}

impl spacetimedb_memory_usage::MemoryUsage for IndexSchema {
    fn heap_usage(&self) -> usize {
        let Self {
            index_id,
            table_id,
            index_name,
            index_algorithm,
            alias: _,
        } = self;
        index_id.heap_usage() + table_id.heap_usage() + index_name.heap_usage() + index_algorithm.heap_usage()
    }
}

impl IndexSchema {
    pub fn for_test(name: impl AsRef<str>, algo: impl Into<IndexAlgorithm>) -> Self {
        Self {
            index_id: IndexId::SENTINEL,
            table_id: TableId::SENTINEL,
            index_name: RawNamespacedIdentifier::new(name.as_ref()),
            index_algorithm: algo.into(),
            alias: None,
        }
    }
}

impl Schema for IndexSchema {
    type Def = IndexDef;
    type Id = IndexId;
    type ParentId = TableId;

    fn from_module_def(module_def: &ModuleDef, def: &Self::Def, parent_id: Self::ParentId, id: Self::Id) -> Self {
        module_def.expect_contains(def);

        let index_algorithm = def.algorithm.clone();
        IndexSchema {
            index_id: id,
            table_id: parent_id,
            index_name: def.name.clone().into(),
            index_algorithm,
            alias: Some(def.source_name.clone().into()),
        }
    }

    fn check_compatible(&self, _module_def: &ModuleDef, def: &Self::Def) -> Result<(), anyhow::Error> {
        // Index names are namespaced in the DB for submodule tables; def.name is local.
        ensure_eq!(
            strip_namespace(&self.index_name, &def.namespace)?,
            &def.name[..],
            "Index name mismatch"
        );
        ensure_eq!(&self.index_algorithm, &def.algorithm, "Index algorithm mismatch");
        Ok(())
    }
}

/// A struct representing the schema of a database constraint.
///
/// This struct holds information about a database constraint, including its unique identifier,
/// name, the table it belongs to, and the columns it is associated with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConstraintSchema {
    /// The ID of the table the constraint applies to.
    pub table_id: TableId,
    /// The unique ID of the constraint within the database.
    pub constraint_id: ConstraintId,
    /// The name of the constraint.
    pub constraint_name: RawNamespacedIdentifier,
    /// The data for the constraint.
    pub data: ConstraintData, // this reuses the type from Def, which is fine, neither of `schema` nor `def` are ABI modules.
}

impl spacetimedb_memory_usage::MemoryUsage for ConstraintSchema {
    fn heap_usage(&self) -> usize {
        let Self {
            table_id,
            constraint_id,
            constraint_name,
            data,
        } = self;
        table_id.heap_usage() + constraint_id.heap_usage() + constraint_name.heap_usage() + data.heap_usage()
    }
}

impl ConstraintSchema {
    pub fn unique_for_test(name: impl AsRef<str>, cols: impl Into<ColSet>) -> Self {
        Self {
            table_id: TableId::SENTINEL,
            constraint_id: ConstraintId::SENTINEL,
            constraint_name: RawNamespacedIdentifier::new(name.as_ref()),
            data: ConstraintData::Unique(UniqueConstraintData { columns: cols.into() }),
        }
    }

    /// Constructs a `ConstraintSchema` from a given `ConstraintDef` and table identifier.
    ///
    /// # Parameters
    ///
    /// * `table_id`: Identifier of the table to which the constraint belongs.
    /// * `constraint`: The `ConstraintDef` containing constraint information.
    #[deprecated(note = "Use TableSchema::from_module_def instead")]
    pub fn from_def(table_id: TableId, constraint: RawConstraintDefV8) -> Option<Self> {
        if constraint.constraints.has_unique() {
            Some(ConstraintSchema {
                constraint_id: ConstraintId::SENTINEL, // Set to 0 as it may be assigned later.
                constraint_name: RawNamespacedIdentifier::new(constraint.constraint_name.trim()),
                table_id,
                data: ConstraintData::Unique(UniqueConstraintData {
                    columns: constraint.columns.into(),
                }),
            })
        } else {
            None
        }
    }
}

impl Schema for ConstraintSchema {
    type Def = ConstraintDef;
    type Id = ConstraintId;
    type ParentId = TableId;

    fn from_module_def(module_def: &ModuleDef, def: &Self::Def, parent_id: Self::ParentId, id: Self::Id) -> Self {
        module_def.expect_contains(def);

        ConstraintSchema {
            constraint_id: id,
            constraint_name: def.name.clone().into(),
            table_id: parent_id,
            data: def.data.clone(),
        }
    }

    fn check_compatible(&self, _module_def: &ModuleDef, def: &Self::Def) -> Result<(), anyhow::Error> {
        // Constraint names are namespaced in the DB for submodule tables; def.name is local.
        ensure_eq!(
            strip_namespace(&self.constraint_name, &def.namespace)?,
            &def.name[..],
            "Constraint name mismatch"
        );
        ensure_eq!(&self.data, &def.data, "Constraint data mismatch");
        Ok(())
    }
}

/// A struct representing the schema of a row-level security policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowLevelSecuritySchema {
    pub table_id: TableId,
    pub sql: RawSql,
}

#[cfg(test)]
mod tests {
    use super::*;
    use spacetimedb_lib::db::raw_def::v10::{RawModuleDefV10Builder, RawModuleDefV10Section, RawSubmoduleV10};
    use spacetimedb_sats::AlgebraicType;

    fn module_with_table() -> ModuleDef {
        let mut builder = RawModuleDefV10Builder::new();
        builder
            .build_table_with_new_type("MyTable", ProductType::from([("id", AlgebraicType::U64)]), true)
            .finish();
        builder
            .finish()
            .try_into()
            .expect("should be a valid module definition")
    }

    /// The same table, mounted in a `lib` submodule.
    fn module_with_submodule_table() -> ModuleDef {
        let mut sub = RawModuleDefV10Builder::new();
        sub.build_table_with_new_type("MyTable", ProductType::from([("id", AlgebraicType::U64)]), true)
            .finish();
        let mut root = RawModuleDefV10Builder::new().finish();
        root.sections
            .push(RawModuleDefV10Section::Submodules(vec![RawSubmoduleV10 {
                namespace: "lib".to_string(),
                module: sub.finish(),
            }]));
        root.try_into().expect("should be a valid module definition")
    }

    #[test]
    fn check_compatible_table_name() {
        let def = module_with_table();
        let table_def = def.tables().next().expect("table should exist");
        assert_eq!(&table_def.name[..], "my_table");
        assert_eq!(&table_def.accessor_name[..], "MyTable");

        let mut schema = TableSchema::from_module_def(&def, table_def, (), TableId::SENTINEL);
        assert!(schema.check_compatible(&def, table_def).is_ok());

        // A root table must match the def's canonical name exactly.
        schema.table_name = TableName::for_test("MyTable");
        assert!(schema.check_compatible(&def, table_def).is_err());
        schema.table_name = TableName::for_test("other");
        assert!(schema.check_compatible(&def, table_def).is_err());

        // A namespaced name does not match a def mounted at the root.
        schema.table_name = TableName::for_test("lib.my_table");
        assert!(schema.check_compatible(&def, table_def).is_err());
    }

    /// A submodule table is stored under its namespace-qualified canonical name, and must be
    /// checked against the namespace its def is actually mounted under.
    #[test]
    fn check_compatible_submodule_table_name() {
        let def = module_with_submodule_table();
        let (prefix, owning, table_def) = def
            .all_tables_with_prefix()
            .into_iter()
            .next()
            .expect("submodule table should exist");
        assert_eq!(&table_def.name[..], "my_table");
        assert_eq!(&table_def.accessor_name[..], "MyTable");

        // `from_module_def` yields local names; the engine qualifies them when it creates the
        // table (see `create_table_from_def_with_prefix`), so do the same here.
        let mut schema = TableSchema::from_module_def(owning, table_def, (), TableId::SENTINEL);
        schema.table_name = TableName::from(prefix.join(table_def.name.clone()));
        for index in &mut schema.indexes {
            index.index_name = prefix.join_raw(&index.index_name);
        }
        for constraint in &mut schema.constraints {
            constraint.constraint_name = prefix.join_raw(&constraint.constraint_name);
        }
        for sequence in &mut schema.sequences {
            sequence.sequence_name = prefix.join_raw(&sequence.sequence_name);
        }
        assert!(schema.check_compatible(owning, table_def).is_ok());

        // The accessor name is an alias, never an identity.
        schema.table_name = TableName::for_test("lib.MyTable");
        assert!(schema.check_compatible(owning, table_def).is_err());
        // Nor does the bare canonical name match a def mounted in `lib`.
        schema.table_name = TableName::for_test("my_table");
        assert!(schema.check_compatible(owning, table_def).is_err());
        // Nor a different namespace.
        schema.table_name = TableName::for_test("other.my_table");
        assert!(schema.check_compatible(owning, table_def).is_err());
    }

    #[test]
    fn view_schemas_carry_is_event() {
        use spacetimedb_lib::db::raw_def::v9::btree;
        use spacetimedb_lib::db::view::QUERY_VIEW_RETURN_TAG;

        let mut builder = RawModuleDefV10Builder::new();
        let row = ProductType::from([("id", AlgebraicType::U64)]);
        let hit_ref = builder
            .build_table_with_new_type("hit", row.clone(), true)
            .with_event(true)
            .with_unique_constraint(ColId(0))
            .with_primary_key(0)
            .with_index_no_accessor_name(btree(0), "hit_id")
            .finish();
        let counter_ref = builder.build_table_with_new_type("counter", row, true).finish();
        let query_of = |row_ref| AlgebraicType::product([(QUERY_VIEW_RETURN_TAG, AlgebraicType::Ref(row_ref))]);
        builder.add_view("hits", 0, true, true, ProductType::unit(), query_of(hit_ref));
        builder.add_view("counters", 1, true, true, ProductType::unit(), query_of(counter_ref));
        let def: ModuleDef = builder
            .finish()
            .try_into()
            .expect("should be a valid module definition");

        for (view_name, is_event) in [("hits", true), ("counters", false)] {
            let view = def.view(view_name).expect("view should exist");
            assert_eq!(view.is_event, is_event);
            assert_eq!(TableDef::from(view.clone()).is_event, is_event);
            assert_eq!(TableSchema::from_view_def_for_codegen(&def, view).is_event, is_event);
            assert_eq!(TableSchema::from_view_def_for_datastore(&def, view).is_event, is_event);
        }

        // An event view keeps its inherited key as a unique `(arg_hash, key)` constraint.
        let hits = TableSchema::from_view_def_for_datastore(&def, def.view("hits").unwrap());
        let key = ColSet::from(col_list![VIEW_ARG_HASH_COL, ColId(1)]);
        assert!(hits.constraints.iter().any(|c| c.data.unique_columns() == Some(&key)));
    }
}
