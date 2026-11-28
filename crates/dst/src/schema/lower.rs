//! The bridge from schema plans to the engine's module definition. The only
//! code that touches the raw module definition builder.

use spacetimedb_lib::db::raw_def::v10::{CaseConversionPolicy, RawModuleDefV10, RawModuleDefV10Builder};
use spacetimedb_lib::db::raw_def::v9::{RawIndexAlgorithm, TableAccess, TableType};
use spacetimedb_primitives::{ColId, ColList};
use spacetimedb_sats::{ProductType, ProductTypeElement};

use super::{ColumnId, IndexAlgorithm, SchemaPlan, TableName, TablePlan};

pub fn to_raw_def(schema: &SchemaPlan) -> RawModuleDefV10 {
    let mut builder = RawModuleDefV10Builder::new();
    builder.set_case_conversion_policy(CaseConversionPolicy::None);
    for (name, table) in schema.tables() {
        lower_table(&mut builder, name, table);
        builder.add_table_cache_policy(name.to_string(), table.cache_policy);
    }
    builder.finish()
}

fn column_list(columns: &[ColumnId]) -> ColList {
    columns.iter().map(|column| ColId(column.0)).collect()
}

fn lower_table(builder: &mut RawModuleDefV10Builder, name: &TableName, table: &TablePlan) {
    let product_type = ProductType {
        elements: table
            .columns
            .iter()
            .map(|column| ProductTypeElement {
                name: Some(column.name.clone().into()),
                algebraic_type: column.ty.to_algebraic(),
            })
            .collect(),
    };

    let mut lowered = builder
        .build_table_with_new_type(name.to_string(), product_type, true)
        .with_type(TableType::User)
        .with_access(if table.is_public {
            TableAccess::Public
        } else {
            TableAccess::Private
        });

    if let Some(primary_key) = table.primary_key {
        lowered = lowered.with_primary_key(ColId(primary_key.0));
    }
    for constraint in &table.unique_constraints {
        lowered = lowered.with_unique_constraint(column_list(&constraint.columns));
    }
    for index in &table.indexes {
        let columns = column_list(&index.columns);
        let algorithm = match index.algorithm {
            IndexAlgorithm::BTree => RawIndexAlgorithm::BTree { columns },
            IndexAlgorithm::Hash => RawIndexAlgorithm::Hash { columns },
        };
        let column_names: Vec<&str> = index
            .columns
            .iter()
            .map(|&column| table.column(column).name.as_str())
            .collect();
        lowered = lowered.with_index_no_accessor_name(algorithm, format!("{name}_{}_idx", column_names.join("_")));
    }
    if let Some(sequence) = table.sequence {
        lowered = lowered.with_column_sequence(ColId(sequence.0));
    }
    lowered.finish();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::tests::{single_table_plan, valid_table};
    use crate::schema::{ColumnPlan, TypePlan};

    #[test]
    fn lowers_a_table_with_keys_and_sequence() {
        let mut table = valid_table();
        table.columns.push(ColumnPlan {
            name: "score".into(),
            ty: TypePlan::I64,
        });
        table.sequence = Some(ColumnId(0));
        let raw = to_raw_def(&single_table_plan(table).unwrap());

        assert!(raw.typespace().is_some());
        let tables = raw.tables().unwrap();
        assert_eq!(tables.len(), 1);
        let lowered = &tables[0];
        assert_eq!(lowered.source_name.as_ref(), "items");
        assert_eq!(lowered.table_type, TableType::User);
        assert_eq!(lowered.table_access, TableAccess::Public);
        assert_eq!(lowered.primary_key.len(), 1);
        assert_eq!(lowered.indexes.len(), 1);
        assert_eq!(lowered.sequences.len(), 1);
    }
}
