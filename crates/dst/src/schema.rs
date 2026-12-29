//! Schema plans: what a generated schema is, and the rules every plan obeys.
//!
//! A [`SchemaPlan`] is the single source of truth for a run's schema: the
//! model, the workload and the engine module definition all read it. Plans are
//! pure data. Randomness lives in [`generate`], the engine bridge in [`lower`],
//! and per-type facts in [`types`].
//!
//! Every plan is validated when it is built, so code holding a `SchemaPlan`
//! can rely on its rules instead of re-checking them.

mod generate;
mod lower;
mod types;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

pub use spacetimedb_lib::db::raw_def::v10::TableCachePolicy;

pub use self::generate::{generate_schema, SchemaProfile};
pub use self::lower::to_raw_def;
pub use self::types::TypePlan;

/// A table's name, which is also its stable identity: tables are looked up by
/// name, so adding or removing tables never shifts the others.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TableName(String);

impl TableName {
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TableName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Position of a column within its table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ColumnId(pub u16);

impl ColumnId {
    /// Index into a row or into [`TablePlan::columns`], which stdlib types as `usize`.
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexAlgorithm {
    BTree,
    Hash,
}

#[derive(Debug, Clone)]
pub struct ColumnPlan {
    pub name: String,
    pub ty: TypePlan,
}

#[derive(Debug, Clone)]
pub struct IndexPlan {
    pub columns: Vec<ColumnId>,
    pub algorithm: IndexAlgorithm,
}

#[derive(Debug, Clone)]
pub struct UniqueConstraintPlan {
    pub columns: Vec<ColumnId>,
}

#[derive(Debug, Clone)]
pub struct TablePlan {
    pub columns: Vec<ColumnPlan>,
    pub primary_key: Option<ColumnId>,
    pub indexes: Vec<IndexPlan>,
    pub unique_constraints: Vec<UniqueConstraintPlan>,
    /// Column filled by an auto-increment sequence.
    pub sequence: Option<ColumnId>,
    pub is_public: bool,
    /// Whether pages and blobs may leave memory, and to which tiers.
    pub cache_policy: TableCachePolicy,
}

impl TablePlan {
    pub fn column(&self, column: ColumnId) -> &ColumnPlan {
        &self.columns[column.index()]
    }

    /// Index algorithms this table may use. Tables whose data can leave
    /// memory support only btree indexes.
    pub fn allowed_index_algorithms(&self) -> &'static [IndexAlgorithm] {
        match self.cache_policy {
            TableCachePolicy::RequiredInMemory => &[IndexAlgorithm::BTree, IndexAlgorithm::Hash],
            TableCachePolicy::RequiredOnDisk | TableCachePolicy::NoRequirement => &[IndexAlgorithm::BTree],
        }
    }
}

/// A validated schema. Build one with [`SchemaPlan::new`].
#[derive(Debug, Clone)]
pub struct SchemaPlan {
    tables: BTreeMap<TableName, TablePlan>,
}

impl SchemaPlan {
    /// Build a plan, checking every schema rule.
    pub fn new(tables: BTreeMap<TableName, TablePlan>) -> Result<Self, PlanError> {
        let plan = Self { tables };
        plan.validate()?;
        Ok(plan)
    }

    /// Tables in name order, which is the same on every run.
    pub fn tables(&self) -> impl ExactSizeIterator<Item = (&TableName, &TablePlan)> {
        self.tables.iter()
    }

    pub fn table(&self, name: &TableName) -> &TablePlan {
        self.tables.get(name).expect("table names come from this plan")
    }

    /// The table at `index` in name order. Lets workloads pick a table by a drawn number.
    pub fn table_at(&self, index: usize) -> &TableName {
        self.tables.keys().nth(index).expect("index is below the table count")
    }

    pub fn table_count(&self) -> usize {
        self.tables.len()
    }

    /// The first table, in name order, with an auto-increment sequence.
    pub fn auto_inc_table(&self) -> Option<&TableName> {
        self.tables
            .iter()
            .find(|(_, table)| table.sequence.is_some())
            .map(|(name, _)| name)
    }

    /// This plan with `table` moved to `policy`, if the table's indexes allow it.
    pub fn with_cache_policy(&self, table: &TableName, policy: TableCachePolicy) -> Result<Self, PlanError> {
        let mut tables = self.tables.clone();
        tables
            .get_mut(table)
            .expect("table names come from this plan")
            .cache_policy = policy;
        Self::new(tables)
    }

    /// Check every schema rule. [`SchemaPlan::new`] calls this, so a plan
    /// that exists is valid; call it again after editing a plan's tables.
    pub fn validate(&self) -> Result<(), PlanError> {
        if self.tables.is_empty() {
            return Err(PlanError::NoTables);
        }
        for (name, table) in &self.tables {
            validate_table(name, table)?;
        }
        Ok(())
    }
}

/// A broken schema rule. One variant per rule, so failures name the rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanError {
    NoTables,
    NoColumns {
        table: TableName,
    },
    DuplicateColumnName {
        table: TableName,
        column: String,
    },
    MissingColumn {
        table: TableName,
        column: ColumnId,
    },
    EmptyKey {
        table: TableName,
    },
    DuplicateKey {
        table: TableName,
        columns: Vec<ColumnId>,
    },
    PrimaryKeyWithoutUniqueConstraint {
        table: TableName,
    },
    UniqueConstraintWithoutIndex {
        table: TableName,
        columns: Vec<ColumnId>,
    },
    TypeNotIndexable {
        table: TableName,
        column: ColumnId,
    },
    TypeNotUnique {
        table: TableName,
        column: ColumnId,
    },
    SequenceOnUnsupportedType {
        table: TableName,
        column: ColumnId,
    },
    IndexAlgorithmNotAllowed {
        table: TableName,
        algorithm: IndexAlgorithm,
    },
}

impl fmt::Display for PlanError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "invalid schema plan: {self:?}")
    }
}

impl std::error::Error for PlanError {}

fn validate_table(name: &TableName, table: &TablePlan) -> Result<(), PlanError> {
    let table_name = || name.clone();
    if table.columns.is_empty() {
        return Err(PlanError::NoColumns { table: table_name() });
    }

    let mut column_names = BTreeSet::new();
    for column in &table.columns {
        if !column_names.insert(column.name.as_str()) {
            return Err(PlanError::DuplicateColumnName {
                table: table_name(),
                column: column.name.clone(),
            });
        }
    }

    let exists = |column: ColumnId| -> Result<(), PlanError> {
        if column.index() < table.columns.len() {
            return Ok(());
        }
        Err(PlanError::MissingColumn {
            table: table_name(),
            column,
        })
    };
    // Keys are compared as sets: unique constraints and indexes may not repeat one.
    let check_key = |columns: &[ColumnId], seen: &mut BTreeSet<Vec<ColumnId>>| -> Result<(), PlanError> {
        if columns.is_empty() {
            return Err(PlanError::EmptyKey { table: table_name() });
        }
        columns.iter().try_for_each(|&column| exists(column))?;
        let mut key = columns.to_vec();
        key.sort();
        key.dedup();
        if key.len() != columns.len() || !seen.insert(key) {
            return Err(PlanError::DuplicateKey {
                table: table_name(),
                columns: columns.to_vec(),
            });
        }
        Ok(())
    };

    let mut unique_keys = BTreeSet::new();
    for constraint in &table.unique_constraints {
        check_key(&constraint.columns, &mut unique_keys)?;
        for &column in &constraint.columns {
            if !table.column(column).ty.can_be_unique() {
                return Err(PlanError::TypeNotUnique {
                    table: table_name(),
                    column,
                });
            }
        }
    }

    let mut index_keys = BTreeSet::new();
    for index in &table.indexes {
        check_key(&index.columns, &mut index_keys)?;
        if !table.allowed_index_algorithms().contains(&index.algorithm) {
            return Err(PlanError::IndexAlgorithmNotAllowed {
                table: table_name(),
                algorithm: index.algorithm,
            });
        }
        for &column in &index.columns {
            if !table.column(column).ty.can_index() {
                return Err(PlanError::TypeNotIndexable {
                    table: table_name(),
                    column,
                });
            }
        }
    }

    // Every unique constraint is enforced through an index on the same columns.
    for key in &unique_keys {
        if !index_keys.contains(key) {
            return Err(PlanError::UniqueConstraintWithoutIndex {
                table: table_name(),
                columns: key.clone(),
            });
        }
    }

    if let Some(primary_key) = table.primary_key {
        exists(primary_key)?;
        if !unique_keys.contains(&vec![primary_key]) {
            return Err(PlanError::PrimaryKeyWithoutUniqueConstraint { table: table_name() });
        }
    }

    if let Some(column) = table.sequence {
        exists(column)?;
        if !table.column(column).ty.can_have_sequence() {
            return Err(PlanError::SequenceOnUnsupportedType {
                table: table_name(),
                column,
            });
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// One valid table: `id` (primary key, unique, btree) and `payload`.
    pub(crate) fn valid_table() -> TablePlan {
        TablePlan {
            columns: vec![
                ColumnPlan {
                    name: "id".into(),
                    ty: TypePlan::U64,
                },
                ColumnPlan {
                    name: "payload".into(),
                    ty: TypePlan::U64,
                },
            ],
            primary_key: Some(ColumnId(0)),
            indexes: vec![IndexPlan {
                columns: vec![ColumnId(0)],
                algorithm: IndexAlgorithm::BTree,
            }],
            unique_constraints: vec![UniqueConstraintPlan {
                columns: vec![ColumnId(0)],
            }],
            sequence: None,
            is_public: true,
            cache_policy: TableCachePolicy::RequiredInMemory,
        }
    }

    pub(crate) fn single_table_plan(table: TablePlan) -> Result<SchemaPlan, PlanError> {
        SchemaPlan::new(BTreeMap::from([(TableName::new("items"), table)]))
    }

    fn rejects(edit: impl FnOnce(&mut TablePlan)) -> PlanError {
        let mut table = valid_table();
        edit(&mut table);
        single_table_plan(table).expect_err("the edit breaks a rule")
    }

    #[test]
    fn valid_plan_passes() {
        single_table_plan(valid_table()).unwrap();
    }

    #[test]
    fn empty_schema_is_rejected() {
        assert_eq!(SchemaPlan::new(BTreeMap::new()).unwrap_err(), PlanError::NoTables);
    }

    #[test]
    fn each_rule_is_enforced() {
        let table = || TableName::new("items");
        assert_eq!(rejects(|t| t.columns.clear()), PlanError::NoColumns { table: table() });
        assert!(matches!(
            rejects(|t| t.columns[1].name = "id".into()),
            PlanError::DuplicateColumnName { .. }
        ));
        assert!(matches!(
            rejects(|t| t.primary_key = Some(ColumnId(9))),
            PlanError::MissingColumn { .. }
        ));
        assert_eq!(
            rejects(|t| t.indexes[0].columns.clear()),
            PlanError::EmptyKey { table: table() }
        );
        assert!(matches!(
            rejects(|t| t.indexes.push(t.indexes[0].clone())),
            PlanError::DuplicateKey { .. }
        ));
        assert_eq!(
            rejects(|t| t.unique_constraints.clear()),
            PlanError::PrimaryKeyWithoutUniqueConstraint { table: table() }
        );
        assert!(matches!(
            rejects(|t| t.indexes.clear()),
            PlanError::UniqueConstraintWithoutIndex { .. }
        ));
        assert!(matches!(
            rejects(|t| {
                t.columns[1].ty = TypePlan::String;
                t.sequence = Some(ColumnId(1));
            }),
            PlanError::SequenceOnUnsupportedType { .. }
        ));
        assert!(matches!(
            rejects(|t| {
                t.cache_policy = TableCachePolicy::NoRequirement;
                t.indexes.push(IndexPlan {
                    columns: vec![ColumnId(1)],
                    algorithm: IndexAlgorithm::Hash,
                });
            }),
            PlanError::IndexAlgorithmNotAllowed { .. }
        ));
    }

    #[test]
    fn tables_are_found_by_name_in_name_order() {
        let plan = SchemaPlan::new(BTreeMap::from([
            (TableName::new("b"), valid_table()),
            (
                TableName::new("a"),
                TablePlan {
                    sequence: Some(ColumnId(0)),
                    ..valid_table()
                },
            ),
        ]))
        .unwrap();
        assert_eq!(plan.table_at(0), &TableName::new("a"));
        assert_eq!(plan.auto_inc_table(), Some(&TableName::new("a")));
        assert_eq!(plan.table_count(), 2);
    }
}
