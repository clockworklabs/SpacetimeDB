//! Drawing schemas. The only schema code that uses randomness: every draw goes
//! through [`Choices`], and a draw of 0 always picks the simplest option, so a
//! shrunk choice buffer also shrinks the schema.
//!
//! Generation is constraint-first: each step only reads what earlier steps
//! decided, and asks [`TablePlan`] and [`TypePlan`] what is allowed instead
//! of repairing the plan afterwards.

use std::collections::{BTreeMap, BTreeSet};

use super::{
    ColumnId, ColumnPlan, IndexAlgorithm, IndexPlan, SchemaPlan, TableCachePolicy, TableName, TablePlan, TypePlan,
    UniqueConstraintPlan,
};
use crate::harness::Choices;

/// How many fresh identifiers to draw before falling back to a numbered one.
const NAME_ATTEMPTS_MAX: u32 = 16;
/// Widest key a unique constraint or index gets.
const KEY_WIDTH_MAX: usize = 3;

/// Controls the shape of generated schemas. Ranges are inclusive.
#[derive(Debug, Clone)]
pub struct SchemaProfile {
    pub table_count: (u64, u64),
    pub columns: (u64, u64),
    pub primary_key_probability: f64,
    pub auto_inc_probability: f64,
    pub extra_indexes: (u64, u64),
    pub unique_constraints: (u64, u64),
    pub btree_probability: f64,
    pub private_probability: f64,
    /// Weights for each table's cache policy, which decides where its pages may go.
    pub cache_policies: Vec<(u32, TableCachePolicy)>,
}

impl Default for SchemaProfile {
    fn default() -> Self {
        Self {
            table_count: (1, 100),
            columns: (1, 10),
            primary_key_probability: 0.7,
            auto_inc_probability: 0.3,
            extra_indexes: (0, 3),
            unique_constraints: (0, 2),
            btree_probability: 0.7,
            private_probability: 0.1,
            cache_policies: vec![
                (2, TableCachePolicy::RequiredInMemory),
                (3, TableCachePolicy::RequiredOnDisk),
                (5, TableCachePolicy::NoRequirement),
            ],
        }
    }
}

/// Draw a valid schema with at least one auto-increment table.
pub fn generate_schema(choices: &mut Choices, profile: &SchemaProfile) -> SchemaPlan {
    let mut generator = Generator { choices, profile };
    let table_count = generator.count("schema.tables", profile.table_count).max(1);
    let mut tables = BTreeMap::new();
    let mut table_names = BTreeSet::new();
    for _ in 0..table_count {
        let name = format!("tbl_{}", generator.unique_name(&table_names));
        table_names.insert(name.clone());
        tables.insert(TableName::new(name), generator.table());
    }
    ensure_auto_inc_table(&mut tables);
    SchemaPlan::new(tables).expect("the generator only builds plans that pass validation")
}

struct Generator<'a> {
    choices: &'a mut Choices,
    profile: &'a SchemaProfile,
}

impl Generator<'_> {
    fn count(&mut self, label: &'static str, (low, high): (u64, u64)) -> u64 {
        self.choices.range(label, low..=high)
    }

    /// Index into `len` items, which stdlib types as `usize`.
    fn index(&mut self, label: &'static str, len: usize) -> usize {
        self.choices.below(label, len as u64) as usize
    }

    fn table(&mut self) -> TablePlan {
        let columns = self.columns();
        let primary_key = self
            .choices
            .probability("schema.has_primary_key", self.profile.primary_key_probability)
            .then(|| self.column_id("schema.primary_key", columns.len()));

        let mut unique_constraints = Vec::new();
        let mut unique_keys = BTreeSet::new();
        if let Some(primary_key) = primary_key {
            unique_keys.insert(vec![primary_key]);
            unique_constraints.push(UniqueConstraintPlan {
                columns: vec![primary_key],
            });
        }
        for _ in 0..self.count("schema.unique_constraints", self.profile.unique_constraints) {
            if let Some(columns) = self.fresh_key(&columns, &mut unique_keys) {
                unique_constraints.push(UniqueConstraintPlan { columns });
            }
        }

        let sequence = primary_key.filter(|&column| {
            columns[column.index()].ty.can_have_sequence()
                && self
                    .choices
                    .probability("schema.auto_inc", self.profile.auto_inc_probability)
        });

        // Drawn before the indexes, because it decides which algorithms they may use.
        let cache_policy = self
            .choices
            .weighted("schema.cache_policy", &self.profile.cache_policies);
        let mut table = TablePlan {
            columns,
            primary_key,
            indexes: Vec::new(),
            unique_constraints,
            sequence,
            is_public: !self
                .choices
                .probability("schema.private", self.profile.private_probability),
            cache_policy,
        };
        table.indexes = self.indexes(&table, unique_keys);
        table
    }

    fn columns(&mut self) -> Vec<ColumnPlan> {
        let count = self.count("schema.columns", self.profile.columns).max(1);
        let mut names = BTreeSet::new();
        (0..count)
            .map(|_| {
                let name = self.unique_name(&names);
                names.insert(name.clone());
                let ty = TypePlan::ALL[self.index("schema.column_type", TypePlan::ALL.len())];
                ColumnPlan { name, ty }
            })
            .collect()
    }

    /// Every unique key gets a btree index; then extra indexes on fresh keys,
    /// with algorithms the table allows.
    fn indexes(&mut self, table: &TablePlan, unique_keys: BTreeSet<Vec<ColumnId>>) -> Vec<IndexPlan> {
        let mut indexes: Vec<IndexPlan> = unique_keys
            .iter()
            .map(|columns| IndexPlan {
                columns: columns.clone(),
                algorithm: IndexAlgorithm::BTree,
            })
            .collect();
        let mut index_keys = unique_keys;
        for _ in 0..self.count("schema.indexes", self.profile.extra_indexes) {
            let Some(columns) = self.fresh_key(&table.columns, &mut index_keys) else {
                continue;
            };
            let allowed = table.allowed_index_algorithms();
            let algorithm = if allowed.contains(&IndexAlgorithm::Hash)
                && !self.choices.probability("schema.btree", self.profile.btree_probability)
            {
                IndexAlgorithm::Hash
            } else {
                IndexAlgorithm::BTree
            };
            indexes.push(IndexPlan { columns, algorithm });
        }
        indexes
    }

    /// Draw a key of up to [`KEY_WIDTH_MAX`] distinct, sorted columns, or
    /// `None` if that key is already in `taken`.
    fn fresh_key(&mut self, columns: &[ColumnPlan], taken: &mut BTreeSet<Vec<ColumnId>>) -> Option<Vec<ColumnId>> {
        let width = 1 + self.index("schema.key_width", columns.len().min(KEY_WIDTH_MAX));
        let mut key: Vec<ColumnId> = (0..width)
            .map(|_| self.column_id("schema.key_column", columns.len()))
            .collect();
        key.sort();
        key.dedup();
        taken.insert(key.clone()).then_some(key)
    }

    fn column_id(&mut self, label: &'static str, column_count: usize) -> ColumnId {
        let index = self.index(label, column_count);
        ColumnId(u16::try_from(index).expect("tables have fewer than 2^16 columns"))
    }

    /// An identifier not in `taken`. Falls back to numbering after
    /// [`NAME_ATTEMPTS_MAX`] collisions, so the loop is bounded.
    fn unique_name(&mut self, taken: &BTreeSet<String>) -> String {
        let mut name = self.identifier();
        for _ in 0..NAME_ATTEMPTS_MAX {
            if !taken.contains(&name) {
                return name;
            }
            name = self.identifier();
        }
        // At most `taken.len()` of these `taken.len() + 1` names are taken.
        (0..=taken.len())
            .map(|suffix| format!("{name}_{suffix}"))
            .find(|candidate| !taken.contains(candidate))
            .expect("one of `taken.len() + 1` distinct names is free")
    }

    fn identifier(&mut self) -> String {
        const FIRST: &[u8] = b"abcdefghijklmnopqrstuvwxyz_";
        const REST: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789_";
        let len = 4 + self.index("schema.identifier_len", 12);
        let mut identifier = String::with_capacity(len);
        identifier.push(FIRST[self.index("schema.identifier_char", FIRST.len())] as char);
        for _ in 1..len {
            identifier.push(REST[self.index("schema.identifier_char", REST.len())] as char);
        }
        identifier
    }
}

/// The workload needs one auto-increment table. If none was drawn, turn the
/// first table's first column into a `U64` auto-increment primary key.
fn ensure_auto_inc_table(tables: &mut BTreeMap<TableName, TablePlan>) {
    if tables.values().any(|table| table.sequence.is_some()) {
        return;
    }
    let table = tables
        .values_mut()
        .next()
        .expect("generate_schema draws at least one table");
    let id = ColumnId(0);
    table.columns[id.index()].ty = TypePlan::U64;
    table.primary_key = Some(id);
    table.sequence = Some(id);
    if !table
        .unique_constraints
        .iter()
        .any(|constraint| constraint.columns == [id])
    {
        table
            .unique_constraints
            .push(UniqueConstraintPlan { columns: vec![id] });
    }
    if !table.indexes.iter().any(|index| index.columns == [id]) {
        table.indexes.push(IndexPlan {
            columns: vec![id],
            algorithm: IndexAlgorithm::BTree,
        });
    }
}

#[cfg(test)]
mod tests {
    use spacetimedb_lib::RawModuleDef;
    use spacetimedb_schema::def::ModuleDef;

    use super::*;
    use crate::schema::to_raw_def;

    #[test]
    fn generated_schemas_pass_validation_and_the_engine() {
        for seed in 0..300 {
            let mut choices = Choices::seeded(seed);
            // `generate_schema` panics if the plan breaks a rule.
            let plan = generate_schema(&mut choices, &SchemaProfile::default());
            assert!(plan.auto_inc_table().is_some(), "seed {seed}: no auto-increment table");
            if let Err(error) = ModuleDef::try_from(RawModuleDef::V10(to_raw_def(&plan))) {
                panic!("seed {seed}: engine rejected generated schema: {error}");
            }
        }
    }

    #[test]
    fn empty_choice_buffer_gives_the_minimal_schema() {
        let plan = generate_schema(&mut Choices::replay(Vec::new()), &SchemaProfile::default());
        assert_eq!(plan.table_count(), 1);
        let (_, table) = plan.tables().next().unwrap();
        assert_eq!(table.columns.len(), 1);
        assert_eq!(table.sequence, Some(ColumnId(0)));
    }

    #[test]
    fn hash_indexes_only_on_in_memory_tables() {
        for seed in 0..100 {
            let plan = generate_schema(&mut Choices::seeded(seed), &SchemaProfile::default());
            for (_, table) in plan.tables() {
                for index in &table.indexes {
                    assert!(table.allowed_index_algorithms().contains(&index.algorithm));
                }
            }
        }
    }
}
