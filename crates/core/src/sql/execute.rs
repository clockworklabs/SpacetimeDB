use std::sync::Arc;
use std::time::Duration;

use crate::db::sql::ast::SchemaViewer;
use crate::energy::FunctionBudget;
use crate::error::DBError;
use crate::host::module_host::{
    DatabaseUpdate, EventStatus, ModuleEvent, ModuleFunctionCall, RefInstance, ViewCallResult, ViewOutcome,
    WasmInstance,
};
use crate::host::{ArgsTuple, ModuleHost};
use crate::subscription::module_subscription_actor::{commit_and_broadcast_event, ModuleSubscriptions};
use crate::subscription::module_subscription_manager::TransactionOffset;
use crate::subscription::tx::DeltaTx;
use anyhow::anyhow;
use spacetimedb_datastore::execution_context::Workload;
use spacetimedb_datastore::traits::IsolationLevel;
use spacetimedb_engine::relational_db::RelationalDB;
use spacetimedb_expr::statement::Statement;
use spacetimedb_lib::identity::AuthCtx;
use spacetimedb_lib::metrics::ExecutionMetrics;
use spacetimedb_lib::Timestamp;
use spacetimedb_lib::{AlgebraicType, ProductType, ProductValue};
use spacetimedb_query::estimation::{check_row_limit, estimate_rows_scanned};
use spacetimedb_query::{compile_sql_stmt, execute_dml_stmt, execute_select_stmt};
use spacetimedb_sats::raw_identifier::RawIdentifier;
use tokio::sync::oneshot;

pub struct StmtResult {
    pub schema: ProductType,
    pub rows: Vec<ProductValue>,
}

#[derive(Debug)]
pub struct SqlResult {
    /// The offset of the SQL operation's transaction.
    ///
    /// Used to determine visibility of the transaction wrt the durability
    /// requirements requested by the caller.
    pub tx_offset: TransactionOffset,
    pub rows: Vec<ProductValue>,
    /// These metrics will be reported via `report_tx_metrics`.
    /// They should not be reported separately to avoid double counting.
    pub metrics: ExecutionMetrics,
}

/// Run the `SQL` string using the `auth` credentials
///
/// If a `ModuleHost` is provided, the SQL query is executed via the module host,
/// meaning the module’s core is used to run the statement.
/// If no module host is provided, the SQL query is executed on the current thread.
pub async fn run(
    db: Arc<RelationalDB>,
    sql_text: String,
    auth: AuthCtx,
    subs: Option<ModuleSubscriptions>,
    module: Option<ModuleHost>,
    head: &mut Vec<(RawIdentifier, AlgebraicType)>,
) -> Result<SqlResult, DBError> {
    match module {
        Some(module) => module.call_sql(db, sql_text, auth, subs, head).await,
        None => run_inner::<crate::host::wasmtime::WasmtimeInstance>(None, db, sql_text, auth, subs, head).map(|x| x.0),
    }
}

/// Run the `SQL` string using the provided `WasmInstance` and `ModuleDef`
///
/// The query will always be executed on the module's thread.
pub(crate) fn run_with_instance<I: WasmInstance>(
    instance: &mut RefInstance<I>,
    db: Arc<RelationalDB>,
    sql_text: String,
    auth: AuthCtx,
    subs: Option<ModuleSubscriptions>,
    head: &mut Vec<(RawIdentifier, AlgebraicType)>,
) -> Result<(SqlResult, bool), DBError> {
    run_inner::<I>(Some(instance), db, sql_text, auth, subs, head)
}

fn run_inner<I: WasmInstance>(
    instance: Option<&mut RefInstance<I>>,
    db: Arc<RelationalDB>,
    sql_text: String,
    auth: AuthCtx,
    subs: Option<ModuleSubscriptions>,
    head: &mut Vec<(RawIdentifier, AlgebraicType)>,
) -> Result<(SqlResult, bool), DBError> {
    // We parse the sql statement in a mutable transaction.
    // If it turns out to be a query, we downgrade the tx.
    let (tx, stmt) = db.with_auto_rollback(db.begin_mut_tx(IsolationLevel::Serializable, Workload::Sql), |tx| {
        compile_sql_stmt(&sql_text, &SchemaViewer::new(tx, &auth), &auth)
    })?;

    let mut metrics = ExecutionMetrics::default();

    match stmt {
        Statement::Select(stmt) => {
            // Materialize views and downgrade to a read-only transaction
            let (tx, trapped) = match instance {
                Some(instance) => ModuleHost::materialize_views(tx, instance, &stmt, auth.caller(), Workload::Sql)?,
                None => (tx, false),
            };

            let (tx_data, tx_metrics_mut, tx) = db.commit_tx_downgrade(tx, Workload::Sql)?;

            let (tx_offset_send, tx_offset) = oneshot::channel();
            // Release the tx on drop, so that we record metrics
            // and set the transaction offset.
            let mut tx = scopeguard::guard(tx, |tx| {
                let (offset, tx_metrics_downgrade, reducer) = db.release_tx(tx);
                let _ = tx_offset_send.send(offset);
                db.report_tx_metrics(reducer, Some(tx_data), Some(tx_metrics_mut), Some(tx_metrics_downgrade));
            });

            // Compute the header for the result set
            stmt.for_each_return_field(|col_name, col_type| {
                head.push((col_name.clone(), col_type.clone()));
            });

            // Evaluate the query
            let rows = execute_select_stmt(&auth, stmt, &DeltaTx::from(&*tx), &mut metrics, |plan| {
                check_row_limit(
                    &[&plan],
                    &db,
                    &tx,
                    |plan, tx| plan.plan_iter().map(|plan| estimate_rows_scanned(tx, plan)).sum(),
                    &auth,
                )?;
                Ok(plan)
            })?;

            // Update transaction metrics
            tx.metrics.merge(metrics);

            Ok((
                SqlResult {
                    tx_offset,
                    rows,
                    metrics: tx.metrics,
                },
                trapped,
            ))
        }
        Statement::DML(stmt) => {
            // An extra layer of auth is required for DML
            if !auth.has_write_access() {
                return Err(anyhow!("Caller {} is not authorized to run SQL DML statements", auth.caller()).into());
            }
            if stmt.table_id() == spacetimedb_datastore::system_tables::ST_ENV_ID {
                return Err(anyhow!("Database environment variables can only be changed by publishing").into());
            }
            if matches!(
                stmt.table_id(),
                spacetimedb_datastore::system_tables::ST_FILE_ID
                    | spacetimedb_datastore::system_tables::ST_FILE_STAGED_ID
                    | spacetimedb_datastore::system_tables::ST_UPLOAD_ID
                    | spacetimedb_datastore::system_tables::ST_FILE_DELETED_ID
                    | spacetimedb_datastore::system_tables::ST_FILE_STORAGE_ID
            ) {
                return Err(anyhow!("Files can only be changed through File Storage").into());
            }

            // Evaluate the mutation
            let (mut tx, _) = db.with_auto_rollback(tx, |tx| execute_dml_stmt(&auth, stmt, tx, &mut metrics))?;

            // Update transaction metrics
            tx.metrics.merge(metrics);

            // Update views
            let (result, _num_views_evaluated, trapped) = match instance {
                Some(instance) => ModuleHost::call_views_with_tx(tx, instance, auth.caller()),
                None => (ViewCallResult::default(tx), 0, false),
            };

            // Rollback transaction and report metrics if view execution failed
            if let ViewOutcome::Failed(err) = result.outcome {
                let (_, metrics, reducer) = db.rollback_mut_tx(result.tx);
                db.report_mut_tx_metrics(reducer, metrics, None);
                return Err(DBError::View(spacetimedb_engine::error::ViewError::InternalError(err)));
            }

            let tx = result.tx;

            // Commit the tx if there are no deltas to process
            if subs.is_none() {
                let metrics = tx.metrics;
                return db.commit_tx(tx).map(|tx_opt| {
                    let (tx_offset, tx_data, tx_metrics, reducer) = tx_opt.unwrap();

                    let (tx_offset_sender, tx_offset_receiver) = oneshot::channel();
                    let _ = tx_offset_sender.send(tx_offset);

                    db.report_mut_tx_metrics(reducer, tx_metrics, Some(tx_data));
                    (
                        SqlResult {
                            tx_offset: tx_offset_receiver,
                            rows: vec![],
                            metrics,
                        },
                        trapped,
                    )
                });
            }

            // Otherwise downgrade the tx and process the deltas.
            // Note, we get the delta by downgrading the tx.
            // Hence we just pass a default `DatabaseUpdate` here.
            // It will ultimately be replaced with the correct one.
            let event = ModuleEvent {
                timestamp: Timestamp::now(),
                caller_identity: auth.caller(),
                caller_connection_id: None,
                function_call: ModuleFunctionCall {
                    reducer: <_>::default(),
                    reducer_id: u32::MAX.into(),
                    args: ArgsTuple::default(),
                },
                status: EventStatus::Committed(DatabaseUpdate::default()),
                reducer_return_value: None,
                execution_budget_used: FunctionBudget::ZERO,
                host_execution_duration: Duration::ZERO,
                request_id: None,
                timer: None,
            };
            let res = commit_and_broadcast_event(&subs.unwrap(), None, event, tx)?;
            Ok((
                SqlResult {
                    tx_offset: res.tx_offset,
                    rows: vec![],
                    metrics,
                },
                trapped,
            ))
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::db::relational_db::tests_utils::{self, begin_tx, insert, with_auto_commit, TestDB};
    use itertools::Itertools;
    use pretty_assertions::assert_eq;
    use spacetimedb_datastore::system_tables::{
        StRowLevelSecurityRow, StTableFields, ST_ROW_LEVEL_SECURITY_ID, ST_TABLE_ID, ST_TABLE_NAME,
    };
    use spacetimedb_lib::bsatn::ToBsatn;
    use spacetimedb_lib::db::auth::{StAccess, StTableType};
    use spacetimedb_lib::error::{ResultTest, TestError};
    use spacetimedb_lib::{AlgebraicValue, Identity, ScheduleAt, TimeDuration};
    use spacetimedb_primitives::{col_list, ColId, TableId};
    use spacetimedb_sats::{product, AlgebraicType, ArrayValue, ProductType};
    use spacetimedb_schema::identifier::Identifier;
    use spacetimedb_schema::reducer_name::ReducerName;
    use spacetimedb_schema::schema::{ColumnSchema, OutboxSchema, ScheduleSchema, TableSchema};
    use spacetimedb_schema::table_name::TableName;

    #[test]
    fn environment_sql_is_read_only_including_for_owner() {
        use spacetimedb_lib::environment::{EnvVarType, EnvironmentDeclaration, EnvironmentSchema};
        use spacetimedb_lib::identity::SqlPermission;
        use std::collections::BTreeMap;
        let db = TestDB::in_memory().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let owner = AuthCtx::for_current(Identity::ZERO);
        let viewer = AuthCtx::with_permissions(
            Identity::ONE,
            Arc::new(|permission| matches!(permission, SqlPermission::Read(_))),
        );
        let outsider = AuthCtx::new(Identity::ZERO, Identity::ONE);
        let value = "secret-marker";
        let schema = EnvironmentSchema::new(vec![EnvironmentDeclaration {
            name: "TOKEN".into(),
            ty: EnvVarType::String,
            optional: false,
        }])
        .unwrap();
        db.with_auto_commit(Workload::ForTests, |tx| {
            crate::db::environment::replace(&db, tx, &schema, &BTreeMap::from([("TOKEN".into(), value.into())]))
        })
        .unwrap();
        let execute = |statement: &str, auth: AuthCtx| {
            runtime.block_on(run(db.clone(), statement.to_string(), auth, None, None, &mut vec![]))
        };
        assert_eq!(
            execute("SELECT value FROM st_env WHERE key = 'TOKEN'", viewer.clone())
                .unwrap()
                .rows,
            vec![product![value]]
        );
        assert!(execute("SELECT * FROM st_env", outsider.clone()).is_err());
        for auth in [owner.clone(), viewer, outsider] {
            for statement in [
                "SET env.TOKEN = 'forbidden'",
                "DELETE env.TOKEN",
                "INSERT INTO st_env (key, value) VALUES ('BYPASS', 'value')",
                "UPDATE st_env SET value = 'bypass'",
                "DELETE FROM st_env",
            ] {
                assert!(
                    execute(statement, auth.clone()).is_err(),
                    "unexpectedly accepted {statement}"
                );
            }
        }
        // Rejected writes must release their transactions and preserve data.
        assert_eq!(
            execute("SELECT value FROM st_env WHERE key = 'TOKEN'", owner)
                .unwrap()
                .rows,
            vec![product![value]]
        );
    }

    #[test]
    fn file_tables_are_private_and_read_only_including_for_owner() {
        let db = TestDB::in_memory().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let owner = AuthCtx::for_current(Identity::ZERO);
        let outsider = AuthCtx::new(Identity::ZERO, Identity::ONE);
        let dir = tempfile::tempdir().unwrap();
        let files = crate::db::files::DatabaseFiles::new(
            std::sync::Arc::new(crate::db::files::LocalFileStore::open(dir.path()).unwrap()),
            spacetimedb_runtime::Handle::tokio(runtime.handle().clone()),
            Default::default(),
        );
        db.with_auto_commit(Workload::ForTests, |tx| -> Result<_, DBError> {
            let now = spacetimedb_lib::Timestamp::UNIX_EPOCH;
            crate::db::files::create_file(&files, tx, b"bytes", None, now)?;
            let deleted = crate::db::files::create_file(&files, tx, b"deleted", None, now)?;
            crate::db::files::delete_file(&db, tx, deleted.id_unchecked())
        })
        .unwrap();
        let execute = |statement: &str, auth: AuthCtx| {
            runtime.block_on(run(db.clone(), statement.to_string(), auth, None, None, &mut vec![]))
        };
        // Rows hold read secrets, so only the owner may read them. `st_file` lists only live files.
        assert_eq!(execute("SELECT * FROM st_file", owner.clone()).unwrap().rows.len(), 1);
        assert_eq!(
            execute("SELECT * FROM st_file_deleted", owner.clone())
                .unwrap()
                .rows
                .len(),
            1
        );
        assert!(execute("SELECT * FROM st_file", outsider.clone()).is_err());
        assert!(execute("SELECT * FROM st_file_deleted", outsider.clone()).is_err());
        assert!(execute("SELECT * FROM st_file_staged", outsider).is_err());
        // Not even the owner may change them, since the host tracks which hashes are live.
        for statement in [
            "DELETE FROM st_file",
            "UPDATE st_file SET size = 0",
            "DELETE FROM st_file_staged",
            "DELETE FROM st_file_deleted",
        ] {
            assert!(
                execute(statement, owner.clone()).is_err(),
                "unexpectedly accepted {statement}"
            );
        }
        assert_eq!(execute("SELECT * FROM st_file", owner).unwrap().rows.len(), 1);
    }

    /// Short-cut for simplify test execution
    pub(crate) fn run_for_testing(db: &Arc<RelationalDB>, sql_text: &str) -> Result<Vec<ProductValue>, DBError> {
        let (subs, runtime) = ModuleSubscriptions::for_test_new_runtime(db.clone());
        runtime
            .block_on(run(
                db.clone(),
                sql_text.to_string(),
                AuthCtx::for_testing(),
                Some(subs),
                None,
                &mut vec![],
            ))
            .map(|x| x.rows)
    }

    #[derive(Clone, Debug, Default, Eq, PartialEq)]
    struct TestRows {
        data: Vec<ProductValue>,
    }

    struct GameData {
        location: TestRows,
        inv: TestRows,
        player: TestRows,
        location_ty: ProductType,
        inv_ty: ProductType,
        player_ty: ProductType,
    }

    fn create_game_data() -> GameData {
        let inv_ty = ProductType::from([("inventory_id", AlgebraicType::U64), ("name", AlgebraicType::String)]);
        let inv = TestRows {
            data: vec![product!(1u64, "health")],
        };

        let player_ty = ProductType::from([("entity_id", AlgebraicType::U64), ("inventory_id", AlgebraicType::U64)]);
        let player = TestRows {
            data: vec![product!(100u64, 1u64), product!(200u64, 1u64), product!(300u64, 1u64)],
        };

        let location_ty = ProductType::from([
            ("entity_id", AlgebraicType::U64),
            ("x", AlgebraicType::F32),
            ("z", AlgebraicType::F32),
        ]);
        let location = TestRows {
            data: vec![product!(100u64, 0.0f32, 32.0f32), product!(100u64, 1.0f32, 31.0f32)],
        };

        GameData {
            location,
            inv,
            player,
            location_ty,
            inv_ty,
            player_ty,
        }
    }

    fn create_table_with_rows(
        db: &RelationalDB,
        tx: &mut crate::db::relational_db::MutTx,
        table_name: &str,
        schema: ProductType,
        rows: &[ProductValue],
        access: StAccess,
    ) -> ResultTest<Arc<TableSchema>> {
        let columns = schema
            .elements
            .iter()
            .cloned()
            .enumerate()
            .map(|(i, element)| ColumnSchema {
                table_id: TableId::SENTINEL,
                col_name: Identifier::new(element.name.unwrap()).unwrap(),
                col_type: element.algebraic_type,
                col_pos: ColId(i as _),
                alias: None,
            })
            .collect();

        let table_id = db.create_table(
            tx,
            TableSchema::new(
                TableId::SENTINEL,
                TableName::for_test(table_name),
                None,
                columns,
                vec![],
                vec![],
                vec![],
                StTableType::User,
                access,
                None,
                None,
                false,
                None,
                None,
            ),
        )?;
        let schema = db.schema_for_table_mut(tx, table_id)?;

        for row in rows {
            insert(db, tx, table_id, row)?;
        }

        Ok(schema)
    }

    fn create_data(total_rows: u64) -> ResultTest<(TestDB, TestRows)> {
        let stdb = TestDB::durable()?;

        let rows: Vec<_> = (1..=total_rows)
            .map(|i| product!(i, format!("health{i}").into_boxed_str()))
            .collect();
        let head = ProductType::from([("inventory_id", AlgebraicType::U64), ("name", AlgebraicType::String)]);

        with_auto_commit(&stdb, |tx| {
            create_table_with_rows(&stdb, tx, "inventory", head.clone(), &rows, StAccess::Public)
        })?;
        Ok((stdb, TestRows { data: rows }))
    }

    fn create_outbox_table() -> ResultTest<(TestDB, TableId)> {
        let stdb = TestDB::durable()?;
        let table_id = with_auto_commit(&stdb, |tx| {
            let mut schema = TableSchema::new(
                TableId::SENTINEL,
                TableName::for_test("outbound"),
                None,
                vec![
                    ColumnSchema::for_test(0, "msg_id", AlgebraicType::U64),
                    ColumnSchema::for_test(1, "target", AlgebraicType::identity()),
                ],
                vec![],
                vec![],
                vec![],
                StTableType::User,
                StAccess::Public,
                None,
                Some(ColId(0)),
                false,
                None,
                None,
            );
            schema.outbox = Some(OutboxSchema {
                remote_reducer: ReducerName::for_test("receive"),
                target_column: ColId(1),
                arg_columns: vec![],
                on_result_reducer: None,
                signature_hash: spacetimedb_lib::Hash::ZERO,
            });
            stdb.create_table(tx, schema)
        })?;
        Ok((stdb, table_id))
    }

    fn create_scheduled_table() -> ResultTest<(TestDB, TableId)> {
        let stdb = TestDB::durable()?;
        let table_id = with_auto_commit(&stdb, |tx| {
            stdb.create_table(
                tx,
                TableSchema::new(
                    TableId::SENTINEL,
                    TableName::for_test("scheduled"),
                    None,
                    vec![
                        ColumnSchema::for_test(0, "id", AlgebraicType::U64),
                        ColumnSchema::for_test(1, "at", ScheduleAt::get_type()),
                    ],
                    vec![],
                    vec![],
                    vec![],
                    StTableType::User,
                    StAccess::Public,
                    Some(ScheduleSchema::for_test("schedule", "reducer", 1)),
                    Some(ColId(0)),
                    false,
                    None,
                    None,
                ),
            )
        })?;
        Ok((stdb, table_id))
    }

    fn create_identity_table(table_name: &str) -> ResultTest<(TestDB, TestRows)> {
        let stdb = TestDB::durable()?;
        let head = ProductType::from([("identity", AlgebraicType::identity())]);
        let rows = vec![product!(Identity::ZERO), product!(Identity::ONE)];

        with_auto_commit(&stdb, |tx| {
            create_table_with_rows(&stdb, tx, table_name, head.clone(), &rows, StAccess::Public)
        })?;

        Ok((stdb, TestRows { data: rows }))
    }

    #[test]
    fn where_clauses_filter_on_file_refs_and_ids() -> anyhow::Result<()> {
        use spacetimedb_lib::{FileId, FileRef};
        let db = TestDB::durable()?;
        let schema = [("file", AlgebraicType::file_ref()), ("id", AlgebraicType::file_id())];
        let table_id = db.create_table_for_test("docs", &schema, &[])?;
        let small = FileRef::new(FileId(5), 0);
        let large = FileRef::new(FileId(u128::MAX), u128::MAX);
        let row = |file: FileRef| product![file, file.id_unchecked()];
        insert_rows(&db, table_id, vec![row(small), row(large)])?;

        for (sql, expected) in [
            (format!("SELECT * FROM docs WHERE file = 0x{large}"), row(large)),
            ("SELECT * FROM docs WHERE file = 0x5".to_owned(), row(small)),
            (
                format!("SELECT * FROM docs WHERE id = 0x{}", large.id_unchecked()),
                row(large),
            ),
            ("SELECT * FROM docs WHERE id != 0x5".to_owned(), row(large)),
            // Decimal is the integer value, as query builders that see a plain integer write it.
            ("SELECT * FROM docs WHERE id = 5".to_owned(), row(small)),
            ("SELECT * FROM docs WHERE file = 5".to_owned(), row(small)),
            (format!("SELECT * FROM docs WHERE id = {}", u128::MAX), row(large)),
        ] {
            assert_eq!(run_for_testing(&db, &sql)?, vec![expected], "{sql}");
        }
        // DML reads number literals the same way.
        run_for_testing(&db, "INSERT INTO docs (file, id) VALUES (7, 7)")?;
        let seven = FileRef::new(FileId(7), 0);
        assert_eq!(
            run_for_testing(&db, "SELECT * FROM docs WHERE id = 0x7")?,
            vec![row(seven)]
        );
        Ok(())
    }

    #[test]
    fn test_select_star() -> ResultTest<()> {
        let (db, input) = create_data(1)?;

        let result = run_for_testing(&db, "SELECT * FROM inventory")?;

        assert_eq!(result, input.data, "Inventory");
        Ok(())
    }

    #[test]
    fn test_limit() -> ResultTest<()> {
        let (db, _) = create_data(5)?;

        let result = run_for_testing(&db, "SELECT * FROM inventory limit 2")?;

        let (_, input) = create_data(2)?;

        assert_eq!(result, input.data, "Inventory");
        Ok(())
    }

    #[test]
    fn test_count() -> ResultTest<()> {
        let (db, _) = create_data(5)?;

        let sql = "SELECT count(*) as n FROM inventory";
        let result = run_for_testing(&db, sql)?;
        assert_eq!(result, vec![product![5u64]], "Inventory");

        let sql = "SELECT count(*) as n FROM inventory limit 2";
        let result = run_for_testing(&db, sql)?;
        assert_eq!(result, vec![product![5u64]], "Inventory");

        let sql = "SELECT count(*) as n FROM inventory WHERE inventory_id = 4 or inventory_id = 5";
        let result = run_for_testing(&db, sql)?;
        assert_eq!(result, vec![product![2u64]], "Inventory");
        Ok(())
    }

    /// Test the evaluation of SELECT, UPDATE, and DELETE parameterized with `:sender`
    #[test]
    fn test_sender_param() -> ResultTest<()> {
        let (db, _) = create_identity_table("user")?;

        const SELECT_ALL: &str = "SELECT * FROM user";

        let sql = "SELECT * FROM user WHERE identity = :sender";
        let result = run_for_testing(&db, sql)?;
        assert_eq!(result, vec![product![Identity::ZERO]]);

        let sql = "DELETE FROM user WHERE identity = :sender";
        run_for_testing(&db, sql)?;
        let result = run_for_testing(&db, SELECT_ALL)?;
        assert_eq!(result, vec![product![Identity::ONE]]);

        let zero = "0".repeat(64);
        let one = "0".repeat(63) + "1";

        let sql = format!("UPDATE user SET identity = 0x{zero}");
        run_for_testing(&db, &sql)?;
        let sql = format!("UPDATE user SET identity = 0x{one} WHERE identity = :sender");
        run_for_testing(&db, &sql)?;
        let result = run_for_testing(&db, SELECT_ALL)?;
        assert_eq!(result, vec![product![Identity::ONE]]);

        Ok(())
    }

    /// Create an [Identity] from a [u8]
    fn identity_from_u8(v: u8) -> Identity {
        Identity::from_byte_array([v; 32])
    }

    /// Insert rules into the RLS system table
    fn insert_rls_rules(
        db: &RelationalDB,
        table_ids: impl IntoIterator<Item = TableId>,
        rules: impl IntoIterator<Item = &'static str>,
    ) -> anyhow::Result<()> {
        with_auto_commit(db, |tx| {
            for (table_id, sql) in table_ids.into_iter().zip(rules) {
                db.insert(
                    tx,
                    ST_ROW_LEVEL_SECURITY_ID,
                    &ProductValue::from(StRowLevelSecurityRow {
                        table_id,
                        sql: sql.into(),
                    })
                    .to_bsatn_vec()?,
                )?;
            }
            Ok(())
        })
    }

    /// Insert product values into a table
    fn insert_rows(
        db: &RelationalDB,
        table_id: TableId,
        rows: impl IntoIterator<Item = ProductValue>,
    ) -> anyhow::Result<()> {
        with_auto_commit(db, |tx| {
            for row in rows.into_iter() {
                db.insert(tx, table_id, &row.to_bsatn_vec()?)?;
            }
            Ok(())
        })
    }

    /// Assert this query returns the expected rows for this user
    async fn assert_query_results(
        db: Arc<RelationalDB>,
        sql: &str,
        auth: AuthCtx,
        expected: impl IntoIterator<Item = ProductValue>,
    ) {
        assert_eq!(
            run(db, sql.to_string(), auth.clone(), None, None, &mut vec![])
                .await
                .unwrap()
                .rows
                .into_iter()
                .sorted()
                .dedup()
                .collect::<Vec<_>>(),
            expected.into_iter().sorted().dedup().collect::<Vec<_>>()
        );
    }

    /// Test a query that uses a multi-column index
    #[tokio::test]
    async fn test_multi_column_index() -> anyhow::Result<()> {
        let db = TestDB::in_memory()?;

        let schema = [
            ("a", AlgebraicType::U64),
            ("b", AlgebraicType::U64),
            ("c", AlgebraicType::U64),
        ];

        let table_id = db.create_table_for_test_multi_column("t", &schema, [1, 2].into())?;

        insert_rows(
            &db,
            table_id,
            vec![
                product![0_u64, 1_u64, 2_u64],
                product![1_u64, 2_u64, 1_u64],
                product![2_u64, 2_u64, 2_u64],
            ],
        )?;

        assert_query_results(
            db.clone(),
            "select * from t where c = 1 and b = 2",
            AuthCtx::for_testing(),
            [product![1_u64, 2_u64, 1_u64]],
        )
        .await;

        Ok(())
    }

    /// Test querying a table with RLS rules
    #[tokio::test]
    async fn test_rls_rules() -> anyhow::Result<()> {
        let db = TestDB::in_memory()?;

        let id_for_a = identity_from_u8(1);
        let id_for_b = identity_from_u8(2);

        let users_schema = [("identity", AlgebraicType::identity())];
        let sales_schema = [
            ("order_id", AlgebraicType::U64),
            ("customer", AlgebraicType::identity()),
        ];

        let users_table_id = db.create_table_for_test("users", &users_schema, &[])?;
        let sales_table_id = db.create_table_for_test("sales", &sales_schema, &[])?;

        insert_rows(&db, users_table_id, vec![product![id_for_a], product![id_for_b]])?;
        insert_rows(
            &db,
            sales_table_id,
            vec![
                product![1u64, id_for_a],
                product![2u64, id_for_b],
                product![3u64, id_for_a],
                product![4u64, id_for_b],
            ],
        )?;

        insert_rls_rules(
            &db,
            [users_table_id, sales_table_id],
            [
                "select * from users where identity = :sender",
                "select s.* from users u join sales s on u.identity = s.customer",
            ],
        )?;

        let auth_for_a = AuthCtx::new(Identity::ZERO, id_for_a);
        let auth_for_b = AuthCtx::new(Identity::ZERO, id_for_b);

        assert_query_results(
            db.clone(),
            // Should only return the identity for sender "a"
            "select * from users",
            auth_for_a.clone(),
            [product![id_for_a]],
        )
        .await;
        assert_query_results(
            db.clone(),
            // Should only return the identity for sender "b"
            "select * from users",
            auth_for_b.clone(),
            [product![id_for_b]],
        )
        .await;
        assert_query_results(
            db.clone(),
            // Should only return the orders for sender "a"
            "select * from users where identity = :sender",
            auth_for_a.clone(),
            [product![id_for_a]],
        )
        .await;
        assert_query_results(
            db.clone(),
            // Should only return the orders for sender "b"
            "select * from users where identity = :sender",
            auth_for_b.clone(),
            [product![id_for_b]],
        )
        .await;
        assert_query_results(
            db.clone(),
            // Should only return the orders for sender "a"
            &format!("select * from users where identity = 0x{}", id_for_a.to_hex()),
            auth_for_a.clone(),
            [product![id_for_a]],
        )
        .await;
        assert_query_results(
            db.clone(),
            // Should only return the orders for sender "b"
            &format!("select * from users where identity = 0x{}", id_for_b.to_hex()),
            auth_for_b.clone(),
            [product![id_for_b]],
        )
        .await;
        assert_query_results(
            db.clone(),
            // Should only return the orders for sender "a"
            &format!(
                "select * from users where identity = :sender and identity = 0x{}",
                id_for_a.to_hex()
            ),
            auth_for_a.clone(),
            [product![id_for_a]],
        )
        .await;
        assert_query_results(
            db.clone(),
            // Should only return the orders for sender "b"
            &format!(
                "select * from users where identity = :sender and identity = 0x{}",
                id_for_b.to_hex()
            ),
            auth_for_b.clone(),
            [product![id_for_b]],
        )
        .await;
        assert_query_results(
            db.clone(),
            // Should only return the orders for sender "a"
            &format!(
                "select * from users where identity = :sender or identity = 0x{}",
                id_for_b.to_hex()
            ),
            auth_for_a.clone(),
            [product![id_for_a]],
        )
        .await;
        assert_query_results(
            db.clone(),
            // Should only return the orders for sender "b"
            &format!(
                "select * from users where identity = :sender or identity = 0x{}",
                id_for_a.to_hex()
            ),
            auth_for_b.clone(),
            [product![id_for_b]],
        )
        .await;
        assert_query_results(
            db.clone(),
            // Should not return any rows.
            // Querying as sender "a", but filtering on sender "b".
            &format!("select * from users where identity = 0x{}", id_for_b.to_hex()),
            auth_for_a.clone(),
            [],
        )
        .await;
        assert_query_results(
            db.clone(),
            // Should not return any rows.
            // Querying as sender "b", but filtering on sender "a".
            &format!("select * from users where identity = 0x{}", id_for_a.to_hex()),
            auth_for_b.clone(),
            [],
        )
        .await;
        assert_query_results(
            db.clone(),
            // Should not return any rows.
            // Querying as sender "a", but filtering on sender "b".
            &format!(
                "select * from users where identity = :sender and identity = 0x{}",
                id_for_b.to_hex()
            ),
            auth_for_a.clone(),
            [],
        )
        .await;
        assert_query_results(
            db.clone(),
            // Should not return any rows.
            // Querying as sender "b", but filtering on sender "a".
            &format!(
                "select * from users where identity = :sender and identity = 0x{}",
                id_for_a.to_hex()
            ),
            auth_for_b.clone(),
            [],
        )
        .await;
        assert_query_results(
            db.clone(),
            // Should only return the orders for sender "a"
            "select * from sales",
            auth_for_a.clone(),
            [product![1u64, id_for_a], product![3u64, id_for_a]],
        )
        .await;
        assert_query_results(
            db.clone(),
            // Should only return the orders for sender "b"
            "select * from sales",
            auth_for_b.clone(),
            [product![2u64, id_for_b], product![4u64, id_for_b]],
        )
        .await;
        assert_query_results(
            db.clone(),
            // Should only return the orders for sender "a"
            "select s.* from users u join sales s on u.identity = s.customer",
            auth_for_a.clone(),
            [product![1u64, id_for_a], product![3u64, id_for_a]],
        )
        .await;
        assert_query_results(
            db.clone(),
            // Should only return the orders for sender "b"
            "select s.* from users u join sales s on u.identity = s.customer",
            auth_for_b.clone(),
            [product![2u64, id_for_b], product![4u64, id_for_b]],
        )
        .await;
        assert_query_results(
            db.clone(),
            // Should only return the orders for sender "a"
            "select s.* from users u join sales s on u.identity = s.customer where u.identity = :sender",
            auth_for_a.clone(),
            [product![1u64, id_for_a], product![3u64, id_for_a]],
        )
        .await;
        assert_query_results(
            db.clone(),
            // Should only return the orders for sender "b"
            "select s.* from users u join sales s on u.identity = s.customer where u.identity = :sender",
            auth_for_b.clone(),
            [product![2u64, id_for_b], product![4u64, id_for_b]],
        )
        .await;

        Ok(())
    }

    /// Test querying tables with multiple levels of RLS rules
    #[tokio::test]
    async fn test_nested_rls_rules() -> anyhow::Result<()> {
        let db = TestDB::in_memory()?;

        let id_for_a = identity_from_u8(1);
        let id_for_b = identity_from_u8(2);
        let id_for_c = identity_from_u8(3);

        let users_schema = [("identity", AlgebraicType::identity())];
        let sales_schema = [
            ("order_id", AlgebraicType::U64),
            ("product_id", AlgebraicType::U64),
            ("customer", AlgebraicType::identity()),
        ];

        let users_table_id = db.create_table_for_test("users", &users_schema, &[0.into()])?;
        let admin_table_id = db.create_table_for_test("admins", &users_schema, &[0.into()])?;
        let sales_table_id = db.create_table_for_test("sales", &sales_schema, &[0.into()])?;

        insert_rows(&db, admin_table_id, [product![id_for_c]])?;
        insert_rows(
            &db,
            users_table_id,
            [product![id_for_a], product![id_for_b], product![id_for_c]],
        )?;
        insert_rows(
            &db,
            sales_table_id,
            [product![1u64, 1u64, id_for_a], product![2u64, 2u64, id_for_b]],
        )?;

        insert_rls_rules(
            &db,
            [admin_table_id, users_table_id, users_table_id, sales_table_id],
            [
                "select * from admins where identity = :sender",
                "select * from users where identity = :sender",
                "select users.* from admins join users",
                "select s.* from users u join sales s on u.identity = s.customer",
            ],
        )?;

        let auth_for_a = AuthCtx::new(Identity::ZERO, id_for_a);
        let auth_for_b = AuthCtx::new(Identity::ZERO, id_for_b);
        let auth_for_c = AuthCtx::new(Identity::ZERO, id_for_c);

        assert_query_results(
            db.clone(),
            "select * from admins",
            auth_for_a.clone(),
            // Identity "a" is not an admin
            [],
        )
        .await;
        assert_query_results(
            db.clone(),
            "select * from admins",
            auth_for_b.clone(),
            // Identity "b" is not an admin
            [],
        )
        .await;
        assert_query_results(
            db.clone(),
            "select * from admins",
            auth_for_c.clone(),
            // Identity "c" is an admin
            [product![id_for_c]],
        )
        .await;

        assert_query_results(
            db.clone(),
            "select * from users",
            auth_for_a.clone(),
            // Identity "a" can only see its own user
            vec![product![id_for_a]],
        )
        .await;
        assert_query_results(
            db.clone(),
            "select * from users",
            auth_for_b.clone(),
            // Identity "b" can only see its own user
            vec![product![id_for_b]],
        )
        .await;
        assert_query_results(
            db.clone(),
            "select * from users",
            auth_for_c.clone(),
            // Identity "c" is an admin so it can see everyone's users
            [product![id_for_a], product![id_for_b], product![id_for_c]],
        )
        .await;

        assert_query_results(
            db.clone(),
            "select * from sales",
            auth_for_a.clone(),
            // Identity "a" can only see its own orders
            [product![1u64, 1u64, id_for_a]],
        )
        .await;
        assert_query_results(
            db.clone(),
            "select * from sales",
            auth_for_b.clone(),
            // Identity "b" can only see its own orders
            [product![2u64, 2u64, id_for_b]],
        )
        .await;
        assert_query_results(
            db.clone(),
            "select * from sales",
            auth_for_c.clone(),
            // Identity "c" is an admin so it can see everyone's orders
            [product![1u64, 1u64, id_for_a], product![2u64, 2u64, id_for_b]],
        )
        .await;

        Ok(())
    }

    /// Regression test for #6129:
    /// a join on a table that has its own RLS rule returns only the rows that rule allows,
    /// whether the join comes from another table's RLS rule or from the query itself.
    #[tokio::test]
    async fn test_rls_join_on_table_with_rls() -> anyhow::Result<()> {
        let db = TestDB::in_memory()?;

        let id_for_a = identity_from_u8(1);
        let id_for_b = identity_from_u8(2);

        let doc_schema = [("id", AlgebraicType::U64), ("scope", AlgebraicType::U64)];
        let member_schema = [("scope", AlgebraicType::U64), ("identity", AlgebraicType::identity())];

        let doc_id = db.create_table_for_test("doc", &doc_schema, &[0.into(), 1.into()])?;
        let member_id = db.create_table_for_test("member", &member_schema, &[0.into(), 1.into()])?;

        insert_rows(
            &db,
            doc_id,
            [product![1u64, 1u64], product![2u64, 2u64], product![3u64, 2u64]],
        )?;
        insert_rows(
            &db,
            member_id,
            [
                product![1u64, id_for_a],
                product![2u64, id_for_a],
                product![2u64, id_for_b],
            ],
        )?;

        insert_rls_rules(
            &db,
            [doc_id, member_id],
            [
                "select doc.* from doc join member on doc.scope = member.scope where member.identity = :sender",
                "select * from member where identity = :sender",
            ],
        )?;

        let auth_for_a = AuthCtx::new(Identity::ZERO, id_for_a);
        let auth_for_b = AuthCtx::new(Identity::ZERO, id_for_b);

        assert_query_results(
            db.clone(),
            "select * from doc",
            auth_for_a.clone(),
            // Identity "a" belongs to scopes 1 and 2
            [product![1u64, 1u64], product![2u64, 2u64], product![3u64, 2u64]],
        )
        .await;
        assert_query_results(
            db.clone(),
            "select * from doc",
            auth_for_b.clone(),
            // Identity "b" belongs to scope 2 only
            [product![2u64, 2u64], product![3u64, 2u64]],
        )
        .await;
        assert_query_results(
            db.clone(),
            "select * from doc where id = 1",
            auth_for_b.clone(),
            // Doc 1 is in a scope "b" does not belong to
            [],
        )
        .await;
        assert_query_results(
            db.clone(),
            "select member.* from doc join member on doc.scope = member.scope where doc.id = 2",
            auth_for_b.clone(),
            // "b" sees its own membership of scope 2, and not "a"'s
            [product![2u64, id_for_b]],
        )
        .await;

        Ok(())
    }

    /// Test projecting columns from both tables in join
    #[tokio::test]
    async fn test_project_join() -> anyhow::Result<()> {
        let db = TestDB::in_memory()?;

        let t_schema = [("id", AlgebraicType::U8), ("x", AlgebraicType::U8)];
        let s_schema = [("id", AlgebraicType::U8), ("y", AlgebraicType::U8)];

        let t_id = db.create_table_for_test("t", &t_schema, &[0.into()])?;
        let s_id = db.create_table_for_test("s", &s_schema, &[0.into()])?;

        insert_rows(&db, t_id, [product![1_u8, 2_u8]])?;
        insert_rows(&db, s_id, [product![1_u8, 3_u8]])?;

        let id = identity_from_u8(1);
        let auth = AuthCtx::new(Identity::ZERO, id);

        assert_query_results(
            db.clone(),
            "select t.x, s.y from t join s on t.id = s.id",
            auth,
            [product![2_u8, 3_u8]],
        )
        .await;

        Ok(())
    }

    #[tokio::test]
    async fn test_view() -> anyhow::Result<()> {
        let db = TestDB::in_memory()?;

        let schema = [("a", AlgebraicType::U8), ("b", AlgebraicType::U8)];
        let (_, table_id) = tests_utils::create_view_for_test(&db, "my_view", &schema, false)?;

        with_auto_commit(&db, |tx| -> Result<_, DBError> {
            tests_utils::insert_into_view(&db, tx, table_id, Some(identity_from_u8(1)), product![0u8, 1u8])?;
            tests_utils::insert_into_view(&db, tx, table_id, Some(identity_from_u8(2)), product![0u8, 2u8])?;
            Ok(())
        })?;

        let id = identity_from_u8(2);
        let auth = AuthCtx::new(Identity::ZERO, id);

        assert_query_results(db.clone(), "select * from my_view", auth, [product![0u8, 2u8]]).await;

        Ok(())
    }

    #[tokio::test]
    async fn test_anonymous_view() -> anyhow::Result<()> {
        let db = TestDB::in_memory()?;

        let schema = [("a", AlgebraicType::U8), ("b", AlgebraicType::U8)];
        let (_, table_id) = tests_utils::create_view_for_test(&db, "my_view", &schema, true)?;

        with_auto_commit(&db, |tx| -> Result<_, DBError> {
            tests_utils::insert_into_view(&db, tx, table_id, None, product![0u8, 1u8])?;
            tests_utils::insert_into_view(&db, tx, table_id, None, product![0u8, 2u8])?;
            Ok(())
        })?;

        let id = identity_from_u8(1);
        let auth = AuthCtx::new(Identity::ZERO, id);

        assert_query_results(
            db.clone(),
            "select b from my_view",
            auth,
            [product![1u8], product![2u8]],
        )
        .await;

        Ok(())
    }

    #[tokio::test]
    async fn test_view_join_table() -> anyhow::Result<()> {
        let db = TestDB::in_memory()?;

        let schema = [("a", AlgebraicType::U8), ("b", AlgebraicType::U8)];
        let (_, v_id) = tests_utils::create_view_for_test(&db, "v", &schema, false)?;

        let schema = [("c", AlgebraicType::U8), ("d", AlgebraicType::U8)];
        let t_id = db.create_table_for_test("t", &schema, &[0.into()])?;

        with_auto_commit(&db, |tx| -> Result<_, DBError> {
            db.insert(tx, t_id, &product![0u8, 3u8].to_bsatn_vec().unwrap())?;
            db.insert(tx, t_id, &product![1u8, 4u8].to_bsatn_vec().unwrap())?;
            tests_utils::insert_into_view(&db, tx, v_id, Some(identity_from_u8(1)), product![0u8, 1u8])?;
            tests_utils::insert_into_view(&db, tx, v_id, Some(identity_from_u8(2)), product![1u8, 2u8])?;
            Ok(())
        })?;

        let id = identity_from_u8(2);
        let auth = AuthCtx::new(Identity::ZERO, id);

        assert_query_results(
            db.clone(),
            "select t.* from v join t on v.a = t.c",
            auth.clone(),
            [product![1u8, 4u8]],
        )
        .await;
        assert_query_results(
            db.clone(),
            "select v.* from v join t on v.a = t.c",
            auth.clone(),
            [product![1u8, 2u8]],
        )
        .await;
        assert_query_results(
            db.clone(),
            "select v.* from v join t where v.a = t.c",
            auth.clone(),
            [product![1u8, 2u8]],
        )
        .await;
        assert_query_results(
            db.clone(),
            "select v.b as b, t.d as d from v join t on v.a = t.c",
            auth.clone(),
            [product![2u8, 4u8]],
        )
        .await;
        assert_query_results(
            db.clone(),
            "select v.b as b, t.d as d from v join t where v.a = t.c",
            auth.clone(),
            [product![2u8, 4u8]],
        )
        .await;

        Ok(())
    }

    #[tokio::test]
    async fn test_view_join_view() -> anyhow::Result<()> {
        let db = TestDB::in_memory()?;

        let schema = [("a", AlgebraicType::U8), ("b", AlgebraicType::U8)];
        let (_, u_id) = tests_utils::create_view_for_test(&db, "u", &schema, false)?;

        let schema = [("c", AlgebraicType::U8), ("d", AlgebraicType::U8)];
        let (_, v_id) = tests_utils::create_view_for_test(&db, "v", &schema, false)?;

        with_auto_commit(&db, |tx| -> Result<_, DBError> {
            tests_utils::insert_into_view(&db, tx, u_id, Some(identity_from_u8(1)), product![0u8, 1u8])?;
            tests_utils::insert_into_view(&db, tx, u_id, Some(identity_from_u8(2)), product![1u8, 2u8])?;
            tests_utils::insert_into_view(&db, tx, v_id, Some(identity_from_u8(1)), product![0u8, 3u8])?;
            tests_utils::insert_into_view(&db, tx, v_id, Some(identity_from_u8(2)), product![1u8, 4u8])?;
            Ok(())
        })?;

        let id = identity_from_u8(2);
        let auth = AuthCtx::new(Identity::ZERO, id);

        assert_query_results(
            db.clone(),
            "select u.* from u join v on u.a = v.c",
            auth.clone(),
            [product![1u8, 2u8]],
        )
        .await;
        assert_query_results(
            db.clone(),
            "select v.* from u join v on u.a = v.c",
            auth.clone(),
            [product![1u8, 4u8]],
        )
        .await;
        assert_query_results(
            db.clone(),
            "select v.* from u join v where u.a = v.c",
            auth.clone(),
            [product![1u8, 4u8]],
        )
        .await;
        assert_query_results(
            db.clone(),
            "select u.b as b, v.d as d from u join v on u.a = v.c",
            auth.clone(),
            [product![2u8, 4u8]],
        )
        .await;
        assert_query_results(
            db.clone(),
            "select u.b as b, v.d as d from u join v where u.a = v.c",
            auth,
            [product![2u8, 4u8]],
        )
        .await;

        Ok(())
    }

    #[test]
    fn test_select_star_table() -> ResultTest<()> {
        let (db, input) = create_data(1)?;

        let result = run_for_testing(&db, "SELECT inventory.* FROM inventory")?;

        assert_eq!(result, input.data, "Inventory");

        let result = run_for_testing(
            &db,
            "SELECT inventory.inventory_id FROM inventory WHERE inventory.inventory_id = 1",
        )?;

        assert_eq!(result, vec![product!(1u64)], "Inventory");

        Ok(())
    }

    #[test]
    fn test_select_catalog() -> ResultTest<()> {
        let (db, _) = create_data(1)?;

        let tx = begin_tx(&db);
        let _ = db.release_tx(tx);

        let result = run_for_testing(
            &db,
            &format!("SELECT * FROM {ST_TABLE_NAME} WHERE table_id = {ST_TABLE_ID}"),
        )?;

        let pk_col_id: ColId = StTableFields::TableId.into();
        let row = product![
            ST_TABLE_ID,
            ST_TABLE_NAME,
            StTableType::System.as_str(),
            StAccess::Public.as_str(),
            Some(AlgebraicValue::Array(ArrayValue::U16(vec![pk_col_id.0].into()))),
        ];

        assert_eq!(result, vec![row], "st_table");
        Ok(())
    }

    #[test]
    fn test_select_column() -> ResultTest<()> {
        let (db, _) = create_data(1)?;

        let result = run_for_testing(&db, "SELECT inventory_id FROM inventory")?;

        let row = product![1u64];

        assert_eq!(result, vec![row], "Inventory");
        Ok(())
    }

    #[test]
    fn test_where() -> ResultTest<()> {
        let (db, _) = create_data(1)?;

        let result = run_for_testing(&db, "SELECT inventory_id FROM inventory WHERE inventory_id = 1")?;

        let row = product![1u64];

        assert_eq!(result, vec![row], "Inventory");
        Ok(())
    }

    #[test]
    fn test_not_equal() -> ResultTest<()> {
        let (db, _) = create_data(3)?;

        for op in ["<>", "!="] {
            let mut result = run_for_testing(
                &db,
                &format!("SELECT inventory_id FROM inventory WHERE inventory_id {op} 2"),
            )?;

            result.sort();

            assert_eq!(result, vec![product![1u64], product![3u64]], "Inventory with {op}");
        }
        Ok(())
    }

    #[test]
    fn test_or() -> ResultTest<()> {
        let (db, _) = create_data(2)?;

        let mut result = run_for_testing(
            &db,
            "SELECT inventory_id FROM inventory WHERE inventory_id = 1 OR inventory_id = 2",
        )?;

        result.sort();

        assert_eq!(result, vec![product![1u64], product![2u64]], "Inventory");
        Ok(())
    }

    #[test]
    fn test_nested() -> ResultTest<()> {
        let (db, _) = create_data(2)?;

        let mut result = run_for_testing(
            &db,
            "SELECT inventory_id FROM inventory WHERE (inventory_id = 1 OR inventory_id = 2 AND (true))",
        )?;

        result.sort();

        assert_eq!(result, vec![product![1u64], product![2u64]], "Inventory");
        Ok(())
    }

    #[test]
    fn test_inner_join() -> ResultTest<()> {
        let data = create_game_data();

        let db = TestDB::durable()?;

        with_auto_commit::<_, TestError>(&db, |tx| {
            let i = create_table_with_rows(&db, tx, "Inventory", data.inv_ty, &data.inv.data, StAccess::Public)?;
            let p = create_table_with_rows(&db, tx, "Player", data.player_ty, &data.player.data, StAccess::Public)?;
            create_table_with_rows(
                &db,
                tx,
                "Location",
                data.location_ty,
                &data.location.data,
                StAccess::Public,
            )?;
            Ok((p, i))
        })?;

        let result = run_for_testing(
            &db,
            "SELECT
        Player.*
            FROM
        Player
        JOIN Location
        ON Location.entity_id = Player.entity_id
        WHERE Location.x > 0 AND Location.x <= 32 AND Location.z > 0 AND Location.z <= 32",
        )?;

        let row1 = product!(100u64, 1u64);

        assert_eq!(result, vec![row1], "Player JOIN Location");

        let result = run_for_testing(
            &db,
            "SELECT
        Inventory.*
            FROM
        Inventory
        JOIN Player
        ON Inventory.inventory_id = Player.inventory_id
        JOIN Location
        ON Player.entity_id = Location.entity_id
        WHERE Location.x > 0 AND Location.x <= 32 AND Location.z > 0 AND Location.z <= 32",
        )?;

        let row1 = product!(1u64, "health");

        assert_eq!(result, vec![row1], "Inventory JOIN Player JOIN Location");
        Ok(())
    }

    #[test]
    fn test_multi_way_join_with_bridge_tables() -> anyhow::Result<()> {
        let db = TestDB::durable()?;

        let orders = db.create_table_for_test(
            "orders",
            &[
                ("o_orderkey", AlgebraicType::U64),
                ("o_custkey", AlgebraicType::U64),
                ("o_orderstatus", AlgebraicType::U64),
            ],
            &[0.into(), 1.into(), 2.into()],
        )?;

        let customer = db.create_table_for_test(
            "customer",
            &[("c_custkey", AlgebraicType::U64), ("c_nationkey", AlgebraicType::U64)],
            &[0.into(), 1.into()],
        )?;

        let nation = db.create_table_for_test(
            "nation",
            &[
                ("n_nationkey", AlgebraicType::U64),
                ("n_name", AlgebraicType::String),
                ("n_regionkey", AlgebraicType::U64),
            ],
            &[0.into(), 2.into()],
        )?;

        let region = db.create_table_for_test(
            "region",
            &[("r_regionkey", AlgebraicType::U64), ("r_name", AlgebraicType::String)],
            &[0.into()],
        )?;

        insert_rows(&db, orders, [product![1u64, 10u64, 0u64], product![2u64, 20u64, 1u64]])?;
        insert_rows(&db, customer, [product![10u64, 100u64], product![20u64, 200u64]])?;
        insert_rows(
            &db,
            nation,
            [
                product![100u64, "NATION_A", 1000u64],
                product![200u64, "NATION_B", 2000u64],
            ],
        )?;
        insert_rows(
            &db,
            region,
            [product![1000u64, "REGION_A"], product![2000u64, "REGION_B"]],
        )?;

        let result_three_way = run_for_testing(
            &db,
            "
            SELECT customer.c_custkey, nation.n_name
            FROM orders
            JOIN customer ON customer.c_custkey = orders.o_custkey
            JOIN nation ON nation.n_nationkey = customer.c_nationkey
            WHERE orders.o_orderstatus = 0",
        )?;

        assert_eq!(result_three_way, vec![product![10u64, "NATION_A"]]);

        let result_four_way = run_for_testing(
            &db,
            "
            SELECT customer.c_custkey, region.r_name
            FROM orders
            JOIN customer ON customer.c_custkey = orders.o_custkey
            JOIN nation ON nation.n_nationkey = customer.c_nationkey
            JOIN region ON region.r_regionkey = nation.n_regionkey
            WHERE orders.o_orderstatus = 0",
        )?;

        assert_eq!(result_four_way, vec![product![10u64, "REGION_A"]]);
        Ok(())
    }

    #[test]
    fn test_insert() -> ResultTest<()> {
        let (db, mut input) = create_data(1)?;

        let result = run_for_testing(&db, "INSERT INTO inventory (inventory_id, name) VALUES (2, 'test')")?;

        assert_eq!(result.len(), 0, "Return results");

        let mut result = run_for_testing(&db, "SELECT * FROM inventory")?;

        input.data.push(product![2u64, "test"]);
        input.data.sort();
        result.sort();

        assert_eq!(result, input.data, "Inventory");

        Ok(())
    }

    #[test]
    fn test_delete() -> ResultTest<()> {
        let (db, _input) = create_data(1)?;

        run_for_testing(&db, "INSERT INTO inventory (inventory_id, name) VALUES (2, 't2')")?;
        run_for_testing(&db, "INSERT INTO inventory (inventory_id, name) VALUES (3, 't3')")?;

        let result = run_for_testing(&db, "SELECT * FROM inventory")?;
        assert_eq!(result.len(), 3, "Not return results");

        run_for_testing(&db, "DELETE FROM inventory WHERE inventory.inventory_id = 3")?;

        let result = run_for_testing(&db, "SELECT * FROM inventory")?;
        assert_eq!(result.len(), 2, "Not delete correct row?");

        run_for_testing(&db, "DELETE FROM inventory")?;

        let result = run_for_testing(&db, "SELECT * FROM inventory")?;
        assert_eq!(result.len(), 0, "Not delete all rows");

        Ok(())
    }

    #[test]
    fn test_update() -> ResultTest<()> {
        let (db, input) = create_data(1)?;

        run_for_testing(&db, "INSERT INTO inventory (inventory_id, name) VALUES (2, 't2')")?;
        run_for_testing(&db, "INSERT INTO inventory (inventory_id, name) VALUES (3, 't3')")?;

        run_for_testing(&db, "UPDATE inventory SET name = 'c2' WHERE inventory_id = 2")?;

        let result = run_for_testing(&db, "SELECT * FROM inventory WHERE inventory_id = 2")?;

        let mut change = input;
        change.data.clear();
        change.data.push(product![2u64, "c2"]);

        assert_eq!(result, change.data, "Update Inventory 2");

        run_for_testing(&db, "UPDATE inventory SET name = 'c3'")?;

        let result = run_for_testing(&db, "SELECT * FROM inventory")?;

        let updated: Vec<_> = result
            .into_iter()
            .map(|x| x.field_as_str(1, None).unwrap().to_string())
            .collect();
        assert_eq!(vec!["c3"; 3], updated);

        Ok(())
    }

    #[test]
    fn test_sql_dml_rejects_outbox_tables() -> ResultTest<()> {
        let (db, table_id) = create_outbox_table()?;
        insert_rows(&db, table_id, [product![1u64, Identity::ZERO]]).unwrap();
        let target = "0".repeat(63) + "1";

        for sql in [
            format!("INSERT INTO outbound (msg_id, target) VALUES (2, 0x{target})"),
            format!("UPDATE outbound SET target = 0x{target} WHERE msg_id = 1"),
            "DELETE FROM outbound WHERE msg_id = 1".to_string(),
        ] {
            let err = run_for_testing(&db, &sql).unwrap_err().to_string();
            assert!(
                err.contains("SQL writes to outbox tables are not supported"),
                "expected `{err}` to reject SQL writes to outbox tables"
            );
        }

        Ok(())
    }

    #[test]
    fn test_sql_dml_rejects_scheduled_tables() -> ResultTest<()> {
        let (db, table_id) = create_scheduled_table()?;
        insert_rows(
            &db,
            table_id,
            [product![
                1u64,
                spacetimedb_sats::algebraic_value::ser::value_serialize(&ScheduleAt::Interval(
                    TimeDuration::from_micros(42)
                ))
            ]],
        )
        .unwrap();

        for sql in [
            "UPDATE scheduled SET id = 2 WHERE id = 1".to_string(),
            "DELETE FROM scheduled WHERE id = 1".to_string(),
        ] {
            let err = run_for_testing(&db, &sql).unwrap_err().to_string();
            assert!(
                err.contains("SQL writes to scheduled tables are not supported"),
                "expected `{err}` to reject SQL writes to scheduled tables"
            );
        }

        Ok(())
    }

    #[test]
    fn test_multi_column() -> ResultTest<()> {
        let (db, _input) = create_data(1)?;

        // Create table [test] with index on [a, b]
        let schema = &[
            ("a", AlgebraicType::I32),
            ("b", AlgebraicType::I32),
            ("c", AlgebraicType::I32),
            ("d", AlgebraicType::I32),
        ];
        let table_id = db.create_table_for_test_multi_column("test", schema, col_list![0, 1])?;
        with_auto_commit(&db, |tx| insert(&db, tx, table_id, &product![1, 1, 1, 1]).map(drop))?;

        let result = run_for_testing(&db, "select * from test where b = 1 and a = 1")?;

        assert_eq!(result, vec![product![1, 1, 1, 1]]);

        Ok(())
    }

    /// Test we are protected against stack overflows when:
    /// 1. The query is too large (too many characters)
    /// 2. The AST is too deep
    ///
    /// Exercise the limit [`recursion::MAX_RECURSION_EXPR`]
    #[test]
    fn test_large_query_no_panic() -> ResultTest<()> {
        let db = TestDB::durable()?;

        let _table_id = db
            .create_table_for_test_multi_column(
                "test",
                &[("x", AlgebraicType::I32), ("y", AlgebraicType::I32)],
                col_list![0, 1],
            )
            .unwrap();

        let build_query = |total| {
            let mut sql = "select * from test where ".to_string();
            for x in 1..total {
                let fragment = format!("x = {x} or ");
                sql.push_str(&fragment.repeat((total - 1) as usize));
            }
            sql.push_str("(y = 0)");
            sql
        };
        let run = |db: &Arc<RelationalDB>, sep: char, sql_text: &str| {
            run_for_testing(db, sql_text).map_err(|e| e.to_string().split(sep).next().unwrap_or_default().to_string())
        };
        let sql = build_query(1_000);
        assert_eq!(
            run(&db, ':', &sql),
            Err("SQL query exceeds maximum allowed length".to_string())
        );

        let sql = build_query(41); // This causes stack overflow without the limit
        assert_eq!(run(&db, ',', &sql), Err("Recursion limit exceeded".to_string()));

        let sql = build_query(40); // The max we can with the current limit
        assert!(run(&db, ',', &sql).is_ok(), "Expected query to run without panic");

        // Check no overflow with lot of joins
        let mut sql = "SELECT test.* FROM test ".to_string();
        // We could push up to 700 joins without overflow as long we don't have any conditions,
        // but here execution become too slow.
        // TODO: Move this test to the `Plan`
        for i in 0..200 {
            sql.push_str(&format!("JOIN test AS m{i} ON test.x = m{i}.y "));
        }

        assert!(
            run(&db, ',', &sql).is_ok(),
            "Query with many joins and conditions should not overflow"
        );
        Ok(())
    }

    #[test]
    fn test_impossible_bounds_no_panic() -> ResultTest<()> {
        let db = TestDB::durable()?;

        let table_id = db
            .create_table_for_test("test", &[("x", AlgebraicType::I32)], &[ColId(0)])
            .unwrap();

        with_auto_commit(&db, |tx| {
            for i in 0..1000i32 {
                insert(&db, tx, table_id, &product!(i)).unwrap();
            }
            Ok::<(), DBError>(())
        })
        .unwrap();

        let result = run_for_testing(&db, "select * from test where x > 5 and x < 5").unwrap();
        assert!(result.is_empty());

        let result = run_for_testing(&db, "select * from test where x >= 5 and x < 4").unwrap();
        assert!(result.is_empty(), "Expected no rows but found {result:#?}");

        let result = run_for_testing(&db, "select * from test where x > 5 and x <= 4").unwrap();
        assert!(result.is_empty());
        Ok(())
    }

    #[test]
    fn test_multi_column_two_ranges() -> ResultTest<()> {
        let db = TestDB::durable()?;

        // Create table [test] with index on [a, b]
        let schema = &[("a", AlgebraicType::U8), ("b", AlgebraicType::U8)];
        let table_id = db.create_table_for_test_multi_column("test", schema, col_list![0, 1])?;
        let row = product![4u8, 8u8];
        with_auto_commit(&db, |tx| insert(&db, tx, table_id, &row.clone()).map(drop))?;

        let result = run_for_testing(&db, "select * from test where a >= 3 and a <= 5 and b >= 3 and b <= 5")?;

        assert!(result.is_empty());

        Ok(())
    }

    #[test]
    fn test_row_limit() -> ResultTest<()> {
        let db = TestDB::durable()?;

        let table_id = db.create_table_for_test("T", &[("a", AlgebraicType::U8)], &[])?;
        with_auto_commit(&db, |tx| -> Result<_, DBError> {
            for i in 0..5u8 {
                insert(&db, tx, table_id, &product!(i))?;
            }
            Ok(())
        })?;

        let server = Identity::from_claims("issuer", "server");
        let client = Identity::from_claims("issuer", "client");

        let internal_auth = AuthCtx::new(server, server);
        let external_auth = AuthCtx::new(server, client);

        let tmp_vec = Vec::new();

        let rt = db.runtime().expect("runtime should be there");

        let run = |db, sql, auth, subs, mut tmp_vec| rt.block_on(run(db, sql, auth, subs, None, &mut tmp_vec));
        // No row limit, both queries pass.
        assert!(run(
            db.clone(),
            "SELECT * FROM T".to_string(),
            internal_auth.clone(),
            None,
            tmp_vec.clone()
        )
        .is_ok());
        assert!(run(
            db.clone(),
            "SELECT * FROM T".to_string(),
            external_auth.clone(),
            None,
            tmp_vec.clone()
        )
        .is_ok());

        // Set row limit.
        assert!(run(
            db.clone(),
            "SET row_limit = 4".to_string(),
            internal_auth.clone(),
            None,
            tmp_vec.clone()
        )
        .is_ok());

        // External query fails.
        assert!(run(
            db.clone(),
            "SELECT * FROM T".to_string(),
            internal_auth.clone(),
            None,
            tmp_vec.clone()
        )
        .is_ok());
        assert!(run(
            db.clone(),
            "SELECT * FROM T".to_string(),
            external_auth.clone(),
            None,
            tmp_vec.clone()
        )
        .is_err());

        // Increase row limit.
        assert!(run(
            db.clone(),
            "DELETE FROM st_var WHERE name = 'row_limit'".to_string(),
            internal_auth.clone(),
            None,
            tmp_vec.clone()
        )
        .is_ok());
        assert!(run(
            db.clone(),
            "SET row_limit = 5".to_string(),
            internal_auth.clone(),
            None,
            tmp_vec.clone()
        )
        .is_ok());

        // Both queries pass.
        assert!(run(
            db.clone(),
            "SELECT * FROM T".to_string(),
            internal_auth,
            None,
            tmp_vec.clone()
        )
        .is_ok());
        assert!(run(
            db.clone(),
            "SELECT * FROM T".to_string(),
            external_auth,
            None,
            tmp_vec.clone()
        )
        .is_ok());

        Ok(())
    }

    // Verify we don't return rows on DML
    #[test]
    fn test_row_dml() -> ResultTest<()> {
        let db = TestDB::durable()?;

        let table_id = db.create_table_for_test("T", &[("a", AlgebraicType::U8)], &[])?;
        with_auto_commit(&db, |tx| -> Result<_, DBError> {
            for i in 0..4u8 {
                insert(&db, tx, table_id, &product!(i))?;
            }
            Ok(())
        })?;

        let rt = db.runtime().expect("runtime should be there");

        let server = Identity::from_claims("issuer", "server");

        let internal_auth = AuthCtx::new(server, server);

        let tmp_vec = Vec::new();
        let run = |db, sql: &str, auth, subs, mut tmp_vec| {
            let sql = sql.to_string();
            async move { run(db, sql, auth, subs, None, &mut tmp_vec).await }
        };

        let check = |db, sql, auth, metrics: ExecutionMetrics| {
            let result = rt.block_on(run(db, sql, auth, None, tmp_vec.clone()))?;
            assert_eq!(result.rows, vec![]);
            assert_eq!(result.metrics.rows_inserted, metrics.rows_inserted);
            assert_eq!(result.metrics.rows_deleted, metrics.rows_deleted);
            assert_eq!(result.metrics.rows_updated, metrics.rows_updated);

            Ok::<(), DBError>(())
        };

        let ins = ExecutionMetrics {
            rows_inserted: 1,
            ..ExecutionMetrics::default()
        };
        let upd = ExecutionMetrics {
            rows_updated: 5,
            ..ExecutionMetrics::default()
        };
        let del = ExecutionMetrics {
            rows_deleted: 1,
            ..ExecutionMetrics::default()
        };

        check(db.clone(), "INSERT INTO T (a) VALUES (5)", internal_auth.clone(), ins)?;
        check(db.clone(), "UPDATE T SET a = 2", internal_auth.clone(), upd)?;
        assert_eq!(
            rt.block_on(run(
                db.clone(),
                "SELECT * FROM T",
                internal_auth.clone(),
                None,
                tmp_vec.clone()
            ))?
            .rows,
            vec![product!(2u8)]
        );
        check(db.clone(), "DELETE FROM T", internal_auth, del)?;

        Ok(())
    }
}
