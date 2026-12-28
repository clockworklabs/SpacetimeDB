//! Generates the skeleton of a manual migration, as TypeScript module code.
//!
//! The output is two files, so that the migration can be generated again without losing the user's work:
//!
//! - One declares the dropped tables of the old schema with `droppedSchema`.
//!   It's generated anew every time, and the user doesn't edit it.
//! - The other, in a directory named after the first, holds a `migrate` function for the user to fill in.
//!   It's only written if it doesn't exist yet.
//!
//! Registering the migration takes the module's schema, as in `spacetimedb.migration(dropped, migrate)`.
//! Neither file can do that: the entry file that exports the schema would import the file that
//! uses it, and the cycle would read the schema before it's initialized. So the first file
//! re-exports `migrate`, which only imports the schema's *type*, and the user registers the
//! migration in their entry file.
//! Unlike the rest of this module, the output is *module* code, not client code.

use super::{ts_string_literal, type_contains_ref, write_type_builder, INDENT};
use crate::code_indenter::{CodeIndenter, Indenter};
use crate::util::type_ref_name;
use crate::{DroppedSchema, MigrationFiles, OutputFile, GENERATED_MIGRATION_MARKER};
use convert_case::{Case, Casing};
use itertools::Itertools;
use spacetimedb_lib::db::raw_def::v9::TableAccess;
use spacetimedb_lib::sats::AlgebraicTypeRef;
use spacetimedb_primitives::{ColId, ColList};
use spacetimedb_schema::def::{ConstraintData, IndexAlgorithm, IndexDef, ModuleDef, TableDef};
use spacetimedb_schema::identifier::Identifier;
use spacetimedb_schema::type_for_generate::{AlgebraicTypeDef, AlgebraicTypeUse};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Deref;

/// The name of the file, in the directory named after the migration, that holds the `migrate` function.
const MIGRATE_MOD: &str = "migrate";

/// The path, from the `migrate` file, of the module's entry file, which exports its schema by default.
///
/// It's right when the migration is in `src/migration`, as `spacetime migrate generate` suggests.
/// The `migrate` file imports it as `"<SCHEMA_PATH><ext>"`.
pub const SCHEMA_PATH: &str = "../../index";

pub(super) fn generate_migration(dropped: &DroppedSchema, ext: &str) -> MigrationFiles {
    let module = dropped.old;
    let hash = dropped.hash.to_hex();
    let mod_name = format!("migration_{}", &hash[..16]);

    let tables = name_rows(module, &dropped.tables);
    let row_types: HashSet<_> = dropped.tables.iter().map(|t| t.product_type_ref).collect();

    // The other types the dropped tables use, which must also be declared in their old shape.
    let mut types = BTreeSet::new();
    for (table, _) in &tables {
        for column in &table.columns {
            collect_type_refs(module, &column.ty_for_generate, &mut types);
        }
    }
    let types = types
        .into_iter()
        .filter(|r| !row_types.contains(r))
        .map(|r| (type_ref_name(module, r), r))
        .collect::<BTreeMap<_, _>>();

    let mut output = CodeIndenter::new(String::new(), INDENT);
    let out = &mut output;

    print_header(out, &hash, &mod_name);
    writeln!(out);
    writeln!(out, "import {{");
    for import in [
        "droppedSchema as __droppedSchema",
        "t as __t",
        "table as __table",
        "type DroppedSchema as __DroppedSchema",
    ] {
        writeln!(out, "{INDENT}{import},");
    }
    writeln!(out, "}} from \"spacetimedb/server\";");
    writeln!(out);
    writeln!(out, "export {{ migrate }} from \"./{mod_name}/{MIGRATE_MOD}{ext}\";");

    // Object and enum types resolve the types of their fields lazily, so their order doesn't matter,
    // but a row reads its columns' types right away, so they must be declared before it.
    for (name, &r) in &types {
        writeln!(out);
        define_type(module, out, name, r);
    }
    let attrs: HashMap<_, _> = tables
        .iter()
        .map(|(table, _)| (&table.name, TableAttrs::new(table)))
        .collect();
    for (table, name) in order_rows(module, &tables, &row_types) {
        writeln!(out);
        define_row(module, out, table, &attrs[&table.name], name);
    }

    writeln!(out);
    if tables.is_empty() {
        writeln!(out, "export const dropped = __droppedSchema(0x{hash}n, {{}});");
    } else {
        writeln!(out, "export const dropped = __droppedSchema(0x{hash}n, {{");
        for (table, name) in &tables {
            define_table(&mut out.indented(1), table, &attrs[&table.name], name);
        }
        writeln!(out, "}});");
    }
    writeln!(out);
    writeln!(
        out,
        "export type Dropped = typeof dropped extends __DroppedSchema<infer S> ? S : never;"
    );

    let mut migrate = CodeIndenter::new(String::new(), INDENT);
    print_migrate_header(&mut migrate, &hash, &mod_name);
    writeln!(migrate);
    writeln!(
        migrate,
        "import type {{ InferSchema, MigrationContext }} from \"spacetimedb/server\";"
    );
    writeln!(migrate, "import type {{ Dropped }} from \"../{mod_name}{ext}\";");
    writeln!(
        migrate,
        "// The schema your module's entry file exports by default. Only its type is imported,"
    );
    writeln!(
        migrate,
        "// so importing it doesn't run the entry file. Correct the path if need be."
    );
    writeln!(migrate, "import type spacetimedb from \"{SCHEMA_PATH}{ext}\";");
    writeln!(migrate);
    define_migrate_fn(&mut migrate, &tables, &dropped.removed);

    MigrationFiles {
        dropped: OutputFile {
            filename: format!("{mod_name}.ts"),
            code: output.into_inner(),
        },
        migrate: OutputFile {
            filename: format!("{mod_name}/{MIGRATE_MOD}.ts"),
            code: migrate.into_inner(),
        },
    }
}

/// Names the row type of each table.
///
/// A row type in a dropped schema can only be the row of one table, since it carries the
/// table's column attributes, so when tables share a row type, the one whose accessor matches
/// the type's name keeps it, and the rest are named after their accessors.
fn name_rows<'a>(module: &ModuleDef, tables: &'a [TableDef]) -> Vec<(&'a TableDef, String)> {
    let pascal = |table: &TableDef| table.accessor_name.deref().to_case(Case::Pascal);
    let mut claimed = HashSet::new();
    // Tables whose accessor matches their row type's name claim it first.
    let (matching, rest): (Vec<&TableDef>, Vec<_>) = tables
        .iter()
        .partition(|t| pascal(t) == type_ref_name(module, t.product_type_ref));
    let mut names: BTreeMap<_, _> = matching
        .into_iter()
        .chain(rest)
        .map(|table| {
            let name = if claimed.insert(table.product_type_ref) {
                type_ref_name(module, table.product_type_ref)
            } else {
                pascal(table)
            };
            (&table.name, name)
        })
        .collect();
    tables
        .iter()
        .map(|table| (table, names.remove(&table.name).unwrap()))
        .collect()
}

/// Orders the rows so that each comes after the rows its columns' types refer to,
/// since a row reads the types of its columns when it's declared.
///
/// A column that refers to one of the `row_types` refers to the row that kept the type's name.
/// Rows that refer to each other in a cycle can't be ordered, and are left in their order.
fn order_rows<'a>(
    module: &ModuleDef,
    tables: &'a [(&'a TableDef, String)],
    row_types: &HashSet<AlgebraicTypeRef>,
) -> Vec<(&'a TableDef, &'a str)> {
    let by_name: HashMap<&str, usize> = tables
        .iter()
        .enumerate()
        .map(|(i, (_, name))| (name.as_str(), i))
        .collect();
    let deps = |i: usize| -> Vec<usize> {
        let mut refs = BTreeSet::new();
        for column in &tables[i].0.columns {
            collect_type_refs(module, &column.ty_for_generate, &mut refs);
        }
        refs.iter()
            .filter(|r| row_types.contains(r))
            .filter_map(|&r| by_name.get(type_ref_name(module, r).as_str()).copied())
            .filter(|&j| j != i)
            .collect()
    };
    fn visit(i: usize, deps: &dyn Fn(usize) -> Vec<usize>, visited: &mut [bool], order: &mut Vec<usize>) {
        if std::mem::replace(&mut visited[i], true) {
            return;
        }
        for j in deps(i) {
            visit(j, deps, visited, order);
        }
        order.push(i);
    }
    let mut visited = vec![false; tables.len()];
    let mut order = Vec::with_capacity(tables.len());
    for i in 0..tables.len() {
        visit(i, &deps, &mut visited, &mut order);
    }
    order.into_iter().map(|i| (tables[i].0, tables[i].1.as_str())).collect()
}

fn print_header(out: &mut Indenter, hash: &str, mod_name: &str) {
    writeln!(
        out,
        "\
{GENERATED_MIGRATION_MARKER} Don't edit this file:
// generating the migration again overwrites it.
//
// A migration from the database schema with hash
// {hash}.
//
// Register it in the file that exports your module's schema, here called `spacetimedb`:
//
//     import * as {mod_name} from \"./migration/{mod_name}\";
//     export const migrate_{short} = spacetimedb.migration({mod_name}.dropped, {mod_name}.migrate);
//
// then fill in `migrate` in `{mod_name}/{MIGRATE_MOD}.ts`, which is yours to edit.
//
// When this module is published to a database with that schema,
// every table that the new schema removes or changes incompatibly is moved under `dropped`,
// and the new tables are created empty. `migrate` then runs, in the same transaction as the rest
// of the update, to copy the rows worth keeping into the new tables. The dropped tables are
// deleted after it returns. If it throws, the publish is aborted and the database is unchanged.
//
// `dropped` declares the old schema of those tables.",
        short = &hash[..16],
    );
}

fn print_migrate_header(out: &mut Indenter, hash: &str, mod_name: &str) {
    writeln!(
        out,
        "\
// The migration from the database schema with hash
// {hash}.
//
// `spacetime migrate generate` wrote this file once, and won't overwrite it.
// The tables it reads from are declared in `../{mod_name}.ts`,
// which is generated anew whenever the migration is."
    );
}

fn define_migrate_fn(out: &mut Indenter, tables: &[(&TableDef, String)], removed: &[Identifier]) {
    writeln!(
        out,
        "\
/**
 * Copies the rows the new schema should keep out of the tables in `ctx.dropped`.
 *
 * Anything not copied is lost once this returns. Throw to abort the publish.
 */"
    );
    let ctx = if tables.is_empty() { "_ctx" } else { "ctx" };
    writeln!(
        out,
        "export function migrate({ctx}: MigrationContext<InferSchema<typeof spacetimedb>, Dropped>): void {{"
    );
    if tables.is_empty() {
        writeln!(out, "{INDENT}// No tables are dropped by this migration.");
        writeln!(out, "}}");
        return;
    }
    let is_removed = |table: &TableDef| removed.contains(&table.name);
    {
        let out = &mut out.indented(1);
        writeln!(out, "// TODO: Copy the rows of each dropped table into the new tables.");
        // Only a changed table has a new version to copy rows into.
        if let Some((example, _)) = tables.iter().find(|(table, _)| !is_removed(table)) {
            let dropped = member("ctx.dropped", &example.accessor_name);
            let db = member("ctx.db", &example.accessor_name);
            writeln!(
                out,
                "\
// For example:
//
//     for (const row of {dropped}.iter()) {{
//       {db}.insert({{ ... }});
//     }}
//"
            );
        }
        writeln!(out, "// Until then, refuse to delete any rows.");
        for (table, _) in tables {
            let message = if is_removed(table) {
                format!(
                    "the new schema removes the `{}` table; delete this check to discard its rows",
                    table.accessor_name
                )
            } else {
                format!("rows of the old `{}` table have not been migrated", table.accessor_name)
            };
            let dropped = member("ctx.dropped", &table.accessor_name);
            writeln!(out, "if ({dropped}.count() !== 0n) {{");
            writeln!(out, "{INDENT}throw new Error({});", ts_string_literal(&message));
            writeln!(out, "}}");
        }
    }
    writeln!(out, "}}");
}

/// Where the indexes and unique constraints of a table are declared.
struct TableAttrs {
    /// The columns that are unique, given `.unique()` or `.primaryKey()`.
    unique_cols: HashSet<ColId>,
    /// The index on each column given `.index(kind)`, by kind.
    column_indexes: BTreeMap<ColId, &'static str>,
    /// The other indexes, which go in the table's `indexes` option.
    table_indexes: Vec<String>,
}

impl TableAttrs {
    fn new(table: &TableDef) -> Self {
        let col_name = |col: ColId| ts_string_literal(&table.columns[col.idx()].accessor_name);
        let unique_cols: HashSet<ColId> = table
            .constraints
            .values()
            .filter_map(|c| match &c.data {
                ConstraintData::Unique(unique) => ColList::from(unique.columns.clone()).as_singleton(),
                _ => None,
            })
            .chain(table.primary_key)
            .collect();

        // `.unique()` and `.primaryKey()` create a btree index on their column,
        // unless the column is given `.index(kind)`, which then creates the only index on it.
        let mut implied_btrees: HashSet<ColId> = unique_cols.clone();
        let mut column_indexes = BTreeMap::new();
        let mut table_indexes = vec![];
        for index in table.indexes.values().sorted_by_key(|index| &index.name) {
            // An index the schema can't express isn't needed to read the table, so leave it out.
            let Some((kind, cols)) = index_kind_and_columns(index) else {
                continue;
            };
            // Indexes added by the automatic migration come from the new schema,
            // so they may refer to columns the old table doesn't have.
            if cols.iter().any(|col| col.idx() >= table.columns.len()) {
                continue;
            }
            if let Some(col) = cols.as_singleton() {
                let col_accessor = &*table.columns[col.idx()].accessor_name;
                if index.accessor_name.as_deref().is_none_or(|a| a == col_accessor) {
                    if kind == "btree" && implied_btrees.remove(&col) {
                        continue;
                    }
                    // A unique column whose btree index is already declared can't take `.index(kind)`,
                    // since that would replace the btree index.
                    let replaces_btree = unique_cols.contains(&col) && !implied_btrees.contains(&col);
                    if !replaces_btree && !column_indexes.contains_key(&col) {
                        column_indexes.insert(col, kind);
                        implied_btrees.remove(&col);
                        continue;
                    }
                }
            }
            let accessor = index.accessor_name.as_deref().map(str::to_owned).unwrap_or_else(|| {
                cols.iter()
                    .map(|col| &*table.columns[col.idx()].accessor_name)
                    .join("_")
            });
            let cols = match index.algorithm {
                IndexAlgorithm::Direct(_) => format!("column: {}", col_name(cols.head().unwrap())),
                _ => format!("columns: [{}]", cols.iter().map(col_name).join(", ")),
            };
            table_indexes.push(format!(
                "{{ accessor: {}, algorithm: \"{kind}\", {cols} }}",
                ts_string_literal(&accessor)
            ));
        }
        Self {
            unique_cols,
            column_indexes,
            table_indexes,
        }
    }
}

/// Declares the row of `table` as `const <name> = __t.row(..)`, with the attributes of its columns.
fn define_row(module: &ModuleDef, out: &mut Indenter, table: &TableDef, attrs: &TableAttrs, name: &str) {
    let auto_inc_cols: HashSet<ColId> = table.sequences.values().map(|s| s.column).collect();

    writeln!(out, "const {name} = __t.row({}, {{", ts_string_literal(name));
    for column in &table.columns {
        let col = column.col_id;
        let mut ty = String::new();
        write_type_builder(module, &mut ty, &column.ty_for_generate).unwrap();
        if table.primary_key == Some(col) {
            ty += ".primaryKey()";
        } else if attrs.unique_cols.contains(&col) {
            ty += ".unique()";
        }
        if auto_inc_cols.contains(&col) {
            ty += ".autoInc()";
        }
        if let Some(kind) = attrs.column_indexes.get(&col) {
            ty += &format!(".index(\"{kind}\")");
        }
        let key = prop_key(&column.accessor_name);
        // A type declared below would be read before it's initialized, so read it once it is.
        if type_contains_ref(&column.ty_for_generate) {
            writeln!(out, "{INDENT}get {key}() {{");
            writeln!(out, "{INDENT}{INDENT}return {ty};");
            writeln!(out, "{INDENT}}},");
        } else {
            writeln!(out, "{INDENT}{key}: {ty},");
        }
    }
    writeln!(out, "}});");
}

/// Declares `table` as an entry of the object passed to `__droppedSchema`.
fn define_table(out: &mut Indenter, table: &TableDef, attrs: &TableAttrs, row: &str) {
    let mut opts = vec![];
    if table.name != table.accessor_name {
        opts.push(format!("name: {}", ts_string_literal(&table.name)));
    }
    if table.table_access == TableAccess::Public {
        opts.push("public: true".into());
    }
    if table.is_event {
        opts.push("event: true".into());
    }
    let indexes = &attrs.table_indexes;

    let key = prop_key(&table.accessor_name);
    let one_line = {
        let mut opts = opts.clone();
        if !indexes.is_empty() {
            opts.push(format!("indexes: [{}]", indexes.join(", ")));
        }
        let opts = if opts.is_empty() {
            "{}".into()
        } else {
            format!("{{ {} }}", opts.join(", "))
        };
        format!("{key}: __table({opts}, {row}),")
    };
    if one_line.len() + INDENT.len() <= 100 {
        writeln!(out, "{one_line}");
        return;
    }
    writeln!(out, "{key}: __table(");
    {
        let out = &mut out.indented(1);
        writeln!(out, "{{");
        for opt in &opts {
            writeln!(out, "{INDENT}{opt},");
        }
        if !indexes.is_empty() {
            writeln!(out, "{INDENT}indexes: [");
            for index in indexes {
                writeln!(out, "{INDENT}{INDENT}{index},");
            }
            writeln!(out, "{INDENT}],");
        }
        writeln!(out, "}},");
        writeln!(out, "{row}");
    }
    writeln!(out, "),");
}

fn index_kind_and_columns(index: &IndexDef) -> Option<(&'static str, ColList)> {
    Some(match &index.algorithm {
        IndexAlgorithm::BTree(algo) => ("btree", algo.columns.clone()),
        IndexAlgorithm::Hash(algo) => ("hash", algo.columns.clone()),
        IndexAlgorithm::Direct(algo) => ("direct", algo.column.into()),
        _ => return None,
    })
}

/// Declares the type `r` as `const <name> = __t.object(..)` or `__t.enum(..)`.
///
/// Field and variant names are kept as they are, since they're how values of the type are read.
fn define_type(module: &ModuleDef, out: &mut Indenter, name: &str, r: AlgebraicTypeRef) {
    let fields = |out: &mut Indenter, fields: &[(Identifier, AlgebraicTypeUse)]| {
        for (field, ty) in fields {
            let key = prop_key(field);
            let mut ty_str = String::new();
            write_type_builder(module, &mut ty_str, ty).unwrap();
            if type_contains_ref(ty) {
                writeln!(out, "{INDENT}get {key}() {{");
                writeln!(out, "{INDENT}{INDENT}return {ty_str};");
                writeln!(out, "{INDENT}}},");
            } else {
                writeln!(out, "{INDENT}{key}: {ty_str},");
            }
        }
    };
    let sats_name = ts_string_literal(name);
    match &module.typespace_for_generate()[r] {
        AlgebraicTypeDef::Product(product) => {
            writeln!(out, "const {name} = __t.object({sats_name}, {{");
            fields(out, &product.elements);
            writeln!(out, "}});");
        }
        AlgebraicTypeDef::Sum(sum) => {
            writeln!(out, "const {name} = __t.enum({sats_name}, {{");
            fields(out, &sum.variants);
            writeln!(out, "}});");
        }
        AlgebraicTypeDef::PlainEnum(plain) => {
            let variants = plain.variants.iter().map(|v| ts_string_literal(v)).join(", ");
            writeln!(out, "const {name} = __t.enum({sats_name}, [{variants}]);");
        }
    }
}

/// Adds every type that `ty` refers to, directly or transitively, to `refs`.
fn collect_type_refs(module: &ModuleDef, ty: &AlgebraicTypeUse, refs: &mut BTreeSet<AlgebraicTypeRef>) {
    match ty {
        AlgebraicTypeUse::Ref(r) => {
            if !refs.insert(*r) {
                return;
            }
            match &module.typespace_for_generate()[*r] {
                AlgebraicTypeDef::Product(product) => {
                    for (_, ty) in product.elements.iter() {
                        collect_type_refs(module, ty, refs);
                    }
                }
                AlgebraicTypeDef::Sum(sum) => {
                    for (_, ty) in sum.variants.iter() {
                        collect_type_refs(module, ty, refs);
                    }
                }
                AlgebraicTypeDef::PlainEnum(_) => {}
            }
        }
        AlgebraicTypeUse::Array(elem) | AlgebraicTypeUse::Option(elem) => collect_type_refs(module, elem, refs),
        AlgebraicTypeUse::Result { ok_ty, err_ty } => {
            collect_type_refs(module, ok_ty, refs);
            collect_type_refs(module, err_ty, refs);
        }
        _ => {}
    }
}

/// Whether `name` can be written bare as a property name or after a `.`.
fn is_js_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '$')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

/// Renders `name` as a key in an object literal, quoting it if need be.
fn prop_key(name: &str) -> String {
    if is_js_identifier(name) {
        name.to_owned()
    } else {
        ts_string_literal(name)
    }
}

/// Renders the property `name` of `object`, as `object.name` or `object["name"]`.
fn member(object: &str, name: &str) -> String {
    if is_js_identifier(name) {
        format!("{object}.{name}")
    } else {
        format!("{object}[{}]", ts_string_literal(name))
    }
}
