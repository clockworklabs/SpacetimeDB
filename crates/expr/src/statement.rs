use std::sync::Arc;

use spacetimedb_lib::{identity::AuthCtx, st_var::StVarValue, AlgebraicType, AlgebraicValue, ProductValue};
use spacetimedb_primitives::{ColId, TableId};
use spacetimedb_sats::raw_identifier::RawNamespacedIdentifier;
use spacetimedb_schema::schema::{ColumnSchema, TableOrViewSchema};
use spacetimedb_schema::table_name::TableName;
use spacetimedb_sql_parser::{
    ast::{
        sql::{SqlAst, SqlDelete, SqlInsert, SqlSelect, SqlSet, SqlShow, SqlUpdate},
        BinOp, SqlIdent, SqlLiteral,
    },
    parser::sql::parse_sql,
};
use thiserror::Error;

use crate::{
    check::{expect_select_all_view_calls, Relvars},
    errors::{DmlOnView, InvalidLiteral},
    expr::{FieldProject, ProjectList, RelExpr, Relvar},
    type_limit,
};

use super::{
    check::{SchemaView, TypeChecker, TypingResult},
    errors::{InsertFieldsError, InsertValuesError, TypingError, UnexpectedType, Unresolved},
    expr::Expr,
    parse, parse_num, type_expr, type_proj, type_select, StatementCtx, StatementSource,
};

pub enum Statement {
    Select(ProjectList),
    DML(DML),
}

pub enum DML {
    Insert(TableInsert),
    Update(TableUpdate),
    Delete(TableDelete),
}

impl DML {
    /// Returns the schema of the table on which this mutation applies
    pub fn table_schema(&self) -> &TableOrViewSchema {
        match self {
            Self::Insert(insert) => &insert.table,
            Self::Delete(delete) => &delete.table,
            Self::Update(update) => &update.table,
        }
    }

    /// Returns the id of the table on which this mutation applies
    pub fn table_id(&self) -> TableId {
        self.table_schema().table_id
    }

    /// Returns the name of the table on which this mutation applies
    pub fn table_name(&self) -> &TableName {
        &self.table_schema().table_name
    }
}

pub struct TableInsert {
    pub table: Arc<TableOrViewSchema>,
    pub rows: Box<[ProductValue]>,
}

pub struct TableDelete {
    pub table: Arc<TableOrViewSchema>,
    pub alias: RawNamespacedIdentifier,
    pub filter: Option<Expr>,
}

pub struct TableUpdate {
    pub table: Arc<TableOrViewSchema>,
    pub alias: RawNamespacedIdentifier,
    pub columns: Box<[(ColId, AlgebraicValue)]>,
    pub filter: Option<Expr>,
}

pub struct SetVar {
    pub name: String,
    pub value: AlgebraicValue,
}

pub struct ShowVar {
    pub name: String,
}

/// Type check an INSERT statement
pub fn type_insert(insert: SqlInsert, tx: &impl SchemaView) -> TypingResult<TableInsert> {
    let SqlInsert {
        table: SqlIdent(table_name),
        fields,
        values,
    } = insert;

    let schema = tx
        .schema(&table_name)
        .ok_or_else(|| Unresolved::table(&table_name))
        .map_err(TypingError::from)?;
    let table_name = &schema.table_name;

    if schema.is_view() {
        return Err(TypingError::DmlOnView(DmlOnView {
            view_name: table_name.clone(),
        }));
    }

    // Expect n fields
    let n = schema.public_columns().len();
    if fields.len() != schema.public_columns().len() {
        return Err(TypingError::from(InsertFieldsError {
            table: table_name.clone(),
            nfields: fields.len(),
            ncols: schema.public_columns().len(),
        }));
    }

    let mut rows = Vec::new();
    for row in values.0 {
        // Expect each row to have n values
        if row.len() != n {
            return Err(TypingError::from(InsertValuesError {
                table: table_name.clone(),
                values: row.len(),
                fields: n,
            }));
        }
        let mut values = Vec::new();
        for (value, ty) in row.into_iter().zip(
            schema
                .as_ref()
                .public_columns()
                .iter()
                .map(|ColumnSchema { col_type, .. }| col_type),
        ) {
            match (value, ty) {
                (SqlLiteral::Null, _) if ty.is_unit() => {
                    values.push(AlgebraicValue::unit())
                }
                (SqlLiteral::Null, _) if ty.is_option() => {
                    values.push(AlgebraicValue::OptionNone())
                }
                (SqlLiteral::Null, _) => {
                    return Err(UnexpectedType::new(ty, &AlgebraicType::unit()).into());
                }
                (SqlLiteral::Bool(v), AlgebraicType::Bool) => {
                    values.push(AlgebraicValue::Bool(v));
                }
                (SqlLiteral::Str(v), AlgebraicType::String) => {
                    values.push(AlgebraicValue::String(v));
                }
                (SqlLiteral::Bool(_), _) => {
                    return Err(UnexpectedType::new(&AlgebraicType::Bool, ty).into());
                }
                (SqlLiteral::Str(_), _) => {
                    return Err(UnexpectedType::new(&AlgebraicType::String, ty).into());
                }
                (SqlLiteral::Hex(v), ty) => {
                    values.push(parse(&v, ty).map_err(|_| InvalidLiteral::new(v.into_string(), ty))?);
                }
                (SqlLiteral::Num(v), ty) => {
                    values.push(parse_num(&v, ty).map_err(|_| InvalidLiteral::new(v.into_string(), ty))?);
                }
            }
        }
        rows.push(ProductValue::from(values));
    }
    let into = schema;
    let rows = rows.into_boxed_slice();
    Ok(TableInsert { table: into, rows })
}

/// Type check a DELETE statement
pub fn type_delete(delete: SqlDelete, tx: &impl SchemaView) -> TypingResult<TableDelete> {
    let SqlDelete {
        table: SqlIdent(query_table_name),
        filter,
    } = delete;
    let from = tx
        .schema(&query_table_name)
        .ok_or_else(|| Unresolved::table(&query_table_name))
        .map_err(TypingError::from)?;
    let table_name = &from.table_name;

    if from.is_view() {
        return Err(TypingError::DmlOnView(DmlOnView {
            view_name: table_name.clone(),
        }));
    }
    let mut vars = Relvars::default();
    vars.insert(query_table_name.clone(), from.clone());
    let expr = filter
        .map(|expr| type_expr(&vars, expr, Some(&AlgebraicType::Bool)))
        .transpose()?;
    Ok(TableDelete {
        table: from,
        alias: query_table_name,
        filter: expr,
    })
}

/// Type check an UPDATE statement
pub fn type_update(update: SqlUpdate, tx: &impl SchemaView) -> TypingResult<TableUpdate> {
    let SqlUpdate {
        table: SqlIdent(query_table_name),
        assignments,
        filter,
    } = update;
    let schema = tx
        .schema(&query_table_name)
        .ok_or_else(|| Unresolved::table(&query_table_name))
        .map_err(TypingError::from)?;
    let table_name = &schema.table_name;

    if schema.is_view() {
        return Err(TypingError::DmlOnView(DmlOnView {
            view_name: table_name.clone(),
        }));
    }
    let mut values = Vec::new();
    for SqlSet(SqlIdent(field), lit) in assignments {
        let ColumnSchema {
            col_pos: col_id,
            col_type: ty,
            ..
        } = schema
            .as_ref()
            .get_column_by_name_or_alias(&field)
            .ok_or_else(|| Unresolved::field(table_name.clone(), &field))?;
        match (lit, ty) {
            (SqlLiteral::Null, _) if ty.is_unit() => {
                values.push((*col_id, AlgebraicValue::unit()));
            }
            (SqlLiteral::Null, _) if ty.is_option() => {
                values.push((*col_id, AlgebraicValue::OptionNone()));
            }
            (SqlLiteral::Null, _) => {
                return Err(UnexpectedType::new(ty, &AlgebraicType::unit()).into());
            }
            (SqlLiteral::Bool(v), AlgebraicType::Bool) => {
                values.push((*col_id, AlgebraicValue::Bool(v)));
            }
            (SqlLiteral::Str(v), AlgebraicType::String) => {
                values.push((*col_id, AlgebraicValue::String(v)));
            }
            (SqlLiteral::Bool(_), _) => {
                return Err(UnexpectedType::new(&AlgebraicType::Bool, ty).into());
            }
            (SqlLiteral::Str(_), _) => {
                return Err(UnexpectedType::new(&AlgebraicType::String, ty).into());
            }
            (SqlLiteral::Hex(v), ty) => {
                values.push((
                    *col_id,
                    parse(&v, ty).map_err(|_| InvalidLiteral::new(v.into_string(), ty))?,
                ));
            }
            (SqlLiteral::Num(v), ty) => {
                values.push((
                    *col_id,
                    parse_num(&v, ty).map_err(|_| InvalidLiteral::new(v.into_string(), ty))?,
                ));
            }
        }
    }
    let mut vars = Relvars::default();
    vars.insert(query_table_name.clone(), schema.clone());
    let values = values.into_boxed_slice();
    let filter = filter
        .map(|expr| type_expr(&vars, expr, Some(&AlgebraicType::Bool)))
        .transpose()?;
    Ok(TableUpdate {
        table: schema,
        alias: query_table_name,
        columns: values,
        filter,
    })
}

#[derive(Error, Debug)]
#[error("{name} is not a valid system variable")]
pub struct InvalidVar {
    pub name: RawNamespacedIdentifier,
}

const VAR_ROW_LIMIT: &str = "row_limit";

fn is_var_valid(var: &str) -> bool {
    var == VAR_ROW_LIMIT
}

const ST_VAR_NAME: &str = "st_var";
const VALUE_COLUMN: &str = "value";

/// The concept of `SET` only exists in the ast.
/// We translate it here to an `INSERT` on the `st_var` system table.
/// That is:
///
/// ```sql
/// SET var TO ...
/// ```
///
/// is rewritten as
///
/// ```sql
/// INSERT INTO st_var (name, value) VALUES ('var', ...)
/// ```
pub fn type_and_rewrite_set(set: SqlSet, tx: &impl SchemaView) -> TypingResult<TableInsert> {
    let SqlSet(SqlIdent(var_name), lit) = set;
    if !is_var_valid(&var_name) {
        return Err(InvalidVar { name: var_name }.into());
    }

    match lit {
        SqlLiteral::Null => Err(UnexpectedType::new(&AlgebraicType::U64, &AlgebraicType::unit()).into()),
        SqlLiteral::Bool(_) => Err(UnexpectedType::new(&AlgebraicType::U64, &AlgebraicType::Bool).into()),
        SqlLiteral::Str(_) => Err(UnexpectedType::new(&AlgebraicType::U64, &AlgebraicType::String).into()),
        SqlLiteral::Hex(_) => Err(UnexpectedType::new(&AlgebraicType::U64, &AlgebraicType::bytes()).into()),
        SqlLiteral::Num(n) => {
            let table = tx.schema(ST_VAR_NAME).ok_or_else(|| Unresolved::table(ST_VAR_NAME))?;
            let var_name = AlgebraicValue::String(var_name.as_ref().into());
            let sum_value = StVarValue::try_from_primitive(
                parse(&n, &AlgebraicType::U64)
                    .map_err(|_| InvalidLiteral::new(n.clone().into_string(), &AlgebraicType::U64))?,
            )
            .map_err(|_| InvalidLiteral::new(n.into_string(), &AlgebraicType::U64))?
            .into();
            Ok(TableInsert {
                table,
                rows: Box::new([ProductValue::from_iter([var_name, sum_value])]),
            })
        }
    }
}

/// The concept of `SHOW` only exists in the ast.
/// We translate it here to a `SELECT` on the `st_var` system table.
/// That is:
///
/// ```sql
/// SHOW var
/// ```
///
/// is rewritten as
///
/// ```sql
/// SELECT value FROM st_var WHERE name = 'var'
/// ```
pub fn type_and_rewrite_show(show: SqlShow, tx: &impl SchemaView) -> TypingResult<ProjectList> {
    let SqlShow(SqlIdent(var_name)) = show;
    if !is_var_valid(&var_name) {
        return Err(InvalidVar { name: var_name }.into());
    }

    let table_schema = tx.schema(ST_VAR_NAME).ok_or_else(|| Unresolved::table(ST_VAR_NAME))?;
    let table_name = &table_schema.table_name;

    let value_col_ty = table_schema
        .as_ref()
        .get_column_by_name(VALUE_COLUMN)
        .map(|ColumnSchema { col_type, .. }| col_type)
        .ok_or_else(|| Unresolved::field(table_name.clone(), VALUE_COLUMN))?;

    // -------------------------------------------
    // SELECT value FROM st_var WHERE name = 'var'
    //                                ^^^^
    // -------------------------------------------
    let var_name_field = Expr::Field(FieldProject {
        table: table_name.clone().into(),
        // TODO: Avoid hard coding the field position.
        // See `StVarFields` for the schema of `st_var`.
        field: 0,
        ty: AlgebraicType::String,
    });

    // -------------------------------------------
    // SELECT value FROM st_var WHERE name = 'var'
    //                                        ^^^
    // -------------------------------------------
    let var_name_value = Expr::Value(AlgebraicValue::String(var_name.as_ref().into()), AlgebraicType::String);

    // -------------------------------------------
    // SELECT value FROM st_var WHERE name = 'var'
    //        ^^^^^
    // -------------------------------------------
    let column_list = vec![(
        VALUE_COLUMN.into(),
        FieldProject {
            table: table_name.clone().into(),
            // TODO: Avoid hard coding the field position.
            // See `StVarFields` for the schema of `st_var`.
            field: 1,
            ty: value_col_ty.clone(),
        },
    )];

    // -------------------------------------------
    // SELECT value FROM st_var WHERE name = 'var'
    //                   ^^^^^^
    // -------------------------------------------
    let relvar = RelExpr::RelVar(Relvar {
        schema: table_schema.clone(),
        alias: table_name.clone().into(),
        delta: None,
        view_args: None,
    });

    let filter = Expr::BinOp(
        // -------------------------------------------
        // SELECT value FROM st_var WHERE name = 'var'
        //                                    ^^^
        // -------------------------------------------
        BinOp::Eq,
        Box::new(var_name_field),
        Box::new(var_name_value),
    );

    Ok(ProjectList::List(
        vec![RelExpr::Select(Box::new(relvar), filter)],
        column_list,
    ))
}

/// Type-checker for regular `SQL` queries
struct SqlChecker;

impl TypeChecker for SqlChecker {
    type Ast = SqlSelect;
    type Set = SqlSelect;

    fn type_ast(ast: Self::Ast, tx: &impl SchemaView) -> TypingResult<ProjectList> {
        expect_select_all_view_calls(Self::type_set(ast, &mut Relvars::default(), tx)?)
    }

    fn type_set(ast: Self::Set, vars: &mut Relvars, tx: &impl SchemaView) -> TypingResult<ProjectList> {
        match ast {
            SqlSelect {
                project,
                from,
                filter: None,
                limit: None,
            } => type_proj(Self::type_from(from, vars, tx)?, project, vars),
            SqlSelect {
                project,
                from,
                filter: None,
                limit: Some(n),
            } => type_limit(type_proj(Self::type_from(from, vars, tx)?, project, vars)?, &n),
            SqlSelect {
                project,
                from,
                filter: Some(expr),
                limit: None,
            } => type_proj(
                type_select(Self::type_from(from, vars, tx)?, expr, vars)?,
                project,
                vars,
            ),
            SqlSelect {
                project,
                from,
                filter: Some(expr),
                limit: Some(n),
            } => type_limit(
                type_proj(
                    type_select(Self::type_from(from, vars, tx)?, expr, vars)?,
                    project,
                    vars,
                )?,
                &n,
            ),
        }
    }
}

pub fn parse_and_type_sql(sql: &str, tx: &impl SchemaView, _auth: &AuthCtx) -> TypingResult<Statement> {
    match parse_sql(sql)? {
        SqlAst::Select(ast) => Ok(Statement::Select(SqlChecker::type_ast(ast, tx)?)),
        SqlAst::Insert(insert) => Ok(Statement::DML(DML::Insert(type_insert(insert, tx)?))),
        SqlAst::Delete(delete) => Ok(Statement::DML(DML::Delete(type_delete(delete, tx)?))),
        SqlAst::Update(update) => Ok(Statement::DML(DML::Update(type_update(update, tx)?))),
        SqlAst::Set(set) => Ok(Statement::DML(DML::Insert(type_and_rewrite_set(set, tx)?))),
        SqlAst::Show(show) => Ok(Statement::Select(type_and_rewrite_show(show, tx)?)),
    }
}

/// Parse and type check a *general* query into a [StatementCtx].
pub fn compile_sql_stmt<'a>(sql: &'a str, tx: &impl SchemaView, auth: &AuthCtx) -> TypingResult<StatementCtx<'a>> {
    let statement = parse_and_type_sql(sql, tx, auth)?;
    Ok(StatementCtx {
        statement,
        sql,
        source: StatementSource::Query,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::Statement;
    use crate::ast::LogOp;
    use crate::check::{
        test_utils::{build_module_def, build_module_def_with_views, SchemaViewer},
        Relvars, SchemaView, TypingResult,
    };
    use crate::errors::{InvalidViewArgs, TypingError};
    use crate::type_expr;
    use spacetimedb::TableId;
    use spacetimedb_lib::db::raw_def::v9::RawModuleDefV9Builder;
    use spacetimedb_lib::{identity::AuthCtx, AlgebraicType, ProductType};
    use spacetimedb_sats::raw_identifier::RawIdentifier;
    use spacetimedb_schema::def::ModuleDef;
    use spacetimedb_schema::schema::{TableOrViewSchema, TableSchema};
    use spacetimedb_sql_parser::ast::{SqlExpr, SqlLiteral};

    fn module_def() -> ModuleDef {
        build_module_def(vec![
            (
                "t",
                ProductType::from([
                    ("u32", AlgebraicType::U32),
                    ("f32", AlgebraicType::F32),
                    ("str", AlgebraicType::String),
                    ("arr", AlgebraicType::array(AlgebraicType::String)),
                ]),
            ),
            (
                "s",
                ProductType::from([
                    ("id", AlgebraicType::identity()),
                    ("u32", AlgebraicType::U32),
                    ("arr", AlgebraicType::array(AlgebraicType::String)),
                    ("bytes", AlgebraicType::bytes()),
                ]),
            ),
        ])
    }

    /// A wrapper around [super::parse_and_type_sql] that takes a dummy [AuthCtx]
    fn parse_and_type_sql(sql: &str, tx: &impl SchemaView) -> TypingResult<Statement> {
        super::parse_and_type_sql(sql, tx, &AuthCtx::for_testing())
    }

    #[test]
    fn valid() {
        let tx = SchemaViewer(module_def());

        for sql in [
            "select str from t",
            "select str, arr from t",
            "select t.str, arr from t",
            "select * from t limit 5",
        ] {
            let result = parse_and_type_sql(sql, &tx);
            assert!(result.is_ok());
        }
    }

    #[test]
    fn invalid() {
        let tx = SchemaViewer(module_def());

        for sql in [
            // Unqualified columns in a join
            "select id, str from s join t",
            // Wrong type for limit
            "select * from t limit '5'",
            // Unqualified name in join expression
            "select t.* from t join s on t.u32 = s.u32 where bytes = 0xABCD",
        ] {
            let result = parse_and_type_sql(sql, &tx);
            assert!(result.is_err());
        }
    }

    /// Manually build the AST for a recursive query,
    /// because we limit the length of the query to prevent stack overflow on parsing.
    /// Exercise the limit [`recursion::MAX_RECURSION_TYP_EXPR`]
    #[test]
    fn typing_recursion() {
        let build_query = |total, sep: char| {
            let mut expr = SqlExpr::Lit(SqlLiteral::Bool(true));
            for _ in 1..total {
                let next = SqlExpr::Log(
                    Box::new(SqlExpr::Lit(SqlLiteral::Bool(true))),
                    Box::new(SqlExpr::Lit(SqlLiteral::Bool(false))),
                    LogOp::And,
                );
                expr = SqlExpr::Log(Box::new(expr), Box::new(next), LogOp::And);
            }
            type_expr(&Relvars::default(), expr, Some(&AlgebraicType::Bool))
                .map_err(|e| e.to_string().split(sep).next().unwrap_or_default().to_string())
        };
        assert_eq!(build_query(2_501, ','), Err("Recursion limit exceeded".to_string()));

        assert!(build_query(2_500, ',').is_ok());
    }

    /// A view called with args can only be queried as `SELECT * FROM v(...)`,
    /// while a view without params can be queried like a table.
    #[test]
    fn view_calls() {
        let row = || ProductType::from([("x", AlgebraicType::U32)]);
        let tx = SchemaViewer(build_module_def_with_views(
            vec![("t", ProductType::from([("u32", AlgebraicType::U32)]))],
            vec![
                ("v", ProductType::from([("id", AlgebraicType::U32)]), row()),
                ("p", ProductType::unit(), row()),
            ],
        ));

        for sql in [
            "select * from v(42)",
            "select x.* from v(42) as x",
            "select * from p where x = 1",
            "select x from p",
            "select * from p limit 5",
            "select count(*) as n from p",
            "select t.* from t join p on t.u32 = p.x",
        ] {
            let result = parse_and_type_sql(sql, &tx);
            assert!(result.is_ok(), "{sql}: {:?}", result.err());
        }

        for sql in [
            "select * from v(42) where x = 1",
            "select x from v(42)",
            "select count(*) as n from v(42)",
            "select * from v(42) limit 1",
        ] {
            let result = parse_and_type_sql(sql, &tx);
            assert!(
                matches!(
                    result,
                    Err(TypingError::ViewArgs(InvalidViewArgs::UnsupportedQuery { .. }))
                ),
                "{sql}: {:?}",
                result.err()
            );
        }
    }

    #[test]
    fn views() {
        struct SchemaViewer {
            module_def: ModuleDef,
        }

        impl SchemaViewer {
            fn schema_for_view(&self, name: &str) -> Option<Arc<TableOrViewSchema>> {
                self.module_def
                    .view(name)
                    .map(|def| TableSchema::from_view_def_for_datastore(&self.module_def, def))
                    .map(Arc::new)
                    .map(TableOrViewSchema::from)
                    .map(Arc::new)
            }
        }

        impl SchemaView for SchemaViewer {
            fn table_id(&self, _: &str) -> Option<TableId> {
                None
            }

            fn schema(&self, name: &str) -> Option<Arc<TableOrViewSchema>> {
                self.schema_for_view(name)
            }

            fn schema_for_table(&self, _: TableId) -> Option<Arc<TableOrViewSchema>> {
                self.schema_for_view("v")
            }

            fn rls_rules_for_table(&self, _: TableId) -> anyhow::Result<Vec<Box<str>>> {
                Ok(vec![])
            }
        }

        fn build_view_def(
            builder: &mut RawModuleDefV9Builder,
            name: &str,
            columns: impl Into<ProductType>,
            is_anonymous: bool,
        ) {
            let name = RawIdentifier::new(name);
            let product_type = AlgebraicType::from(columns.into());
            let type_ref = builder.add_algebraic_type([], name.clone(), product_type, true);
            let return_type = AlgebraicType::array(AlgebraicType::Ref(type_ref));
            builder.add_view(name, 0, true, is_anonymous, ProductType::unit(), return_type);
        }

        let mut builder = RawModuleDefV9Builder::new();
        build_view_def(&mut builder, "v", [("a", AlgebraicType::String)], true);
        let module_def: ModuleDef = builder.finish().try_into().expect("failed to generate module def");

        let tx = SchemaViewer { module_def };

        struct TestCase {
            sql: &'static str,
            msg: &'static str,
        }

        for TestCase { sql, msg } in [
            TestCase {
                sql: "select a from v",
                msg: "Column projection on view",
            },
            TestCase {
                sql: "select * from v where a = 'hello'",
                msg: "Column selection on view",
            },
        ] {
            let result = parse_and_type_sql(sql, &tx);
            assert!(result.is_ok(), "{msg}");
        }

        for TestCase { sql, msg } in [
            TestCase {
                sql: "select b from v",
                msg: "`v` does not have a column named `b`",
            },
            TestCase {
                sql: "select sender from v",
                msg: "`v` does not have a column named `sender`",
            },
            TestCase {
                sql: "select arg_id from v",
                msg: "`v` does not have a column named `arg_id`",
            },
        ] {
            let result = parse_and_type_sql(sql, &tx);
            assert!(result.is_err(), "{msg}");
        }
    }
}
