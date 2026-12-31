//! Checks that a subscription's incremental update equals the difference between two full evaluations.
//!
//! A subscription is a view `V` of the database.
//! After a transaction, the server sends each subscriber the rows that entered `V` and the rows that left it.
//! It computes those from the transaction's changes alone, without evaluating `V` again.
//! This test evaluates `V` again anyway, before and after each transaction, and requires that
//!
//! ```text
//! V_before + inserts - deletes = V_after
//! ```
//!
//! holds as an equation between bags of rows, for random data and random transactions.
//! Bags, because a row that joins with several rows must be reported once for each.
//!
//! Full evaluation is slow and simple, and the incremental path is fast and intricate,
//! so the first acts as the oracle for the second.

use std::collections::BTreeMap;

use proptest::prelude::*;
use spacetimedb::db::relational_db::tests_utils::{insert, TestDB};
use spacetimedb::db::relational_db::{RelationalDB, Tx};
use spacetimedb::db::sql::ast::SchemaViewer;
use spacetimedb::error::DBError;
use spacetimedb::identity::AuthCtx;
use spacetimedb::subscription::delta::eval_delta;
use spacetimedb::subscription::module_subscription_manager::QueriedTableIndexIds;
use spacetimedb::subscription::tx::DeltaTx;
use spacetimedb_datastore::execution_context::Workload;
use spacetimedb_datastore::traits::IsolationLevel;
use spacetimedb_execution::RelValue;
use spacetimedb_lib::db::auth::StAccess;
use spacetimedb_lib::metrics::ExecutionMetrics;
use spacetimedb_lib::{AlgebraicType, AlgebraicValue, ProductValue};
use spacetimedb_primitives::{ColId, ColList, TableId};
use spacetimedb_sats::product;
use spacetimedb_subscription::SubscriptionPlan;

/// The subscriptions under test, over two tables `r` and `s` with columns `(id, k, v)`.
/// `id` is unique and indexed, `k` is indexed, and `v` is not.
const QUERIES: &[&str] = &[
    // One table.
    "SELECT * FROM r",
    "SELECT * FROM r WHERE v = 1",
    "SELECT * FROM r WHERE k = 2",
    "SELECT * FROM r WHERE k > 1 AND v < 2",
    "SELECT * FROM r WHERE k = 0 OR v = 2",
    "SELECT * FROM r WHERE id = 3",
    // A join on a column where both sides can hold duplicates.
    "SELECT r.* FROM r JOIN s ON r.k = s.k",
    "SELECT s.* FROM r JOIN s ON r.k = s.k",
    "SELECT r.* FROM r JOIN s ON r.k = s.k WHERE s.v = 1",
    "SELECT r.* FROM r JOIN s ON r.k = s.k WHERE r.v = 1",
    "SELECT r.* FROM r JOIN s ON r.k = s.k WHERE r.v = 1 AND s.v = 2",
    "SELECT s.* FROM r JOIN s ON r.k = s.k WHERE r.id = 3",
    // A join on a unique column.
    "SELECT r.* FROM r JOIN s ON r.id = s.id",
    "SELECT s.* FROM r JOIN s ON r.id = s.id WHERE r.v = 0",
    // A unique column joined to one that is not.
    "SELECT r.* FROM r JOIN s ON r.id = s.k",
    "SELECT s.* FROM r JOIN s ON r.id = s.k WHERE r.v > 0",
    // A table joined with itself.
    "SELECT a.* FROM r a JOIN r b ON a.k = b.k WHERE b.v = 1",
];

/// Which of the two tables a change applies to.
#[derive(Clone, Copy, Debug)]
enum Table {
    R,
    S,
}

/// One change within a transaction.
#[derive(Clone, Debug)]
enum Op {
    /// Insert the row `(id, k, v)`, replacing any row that already has this `id`.
    Put { table: Table, id: u64, k: u64, v: u64 },
    /// Delete the row with this `id`, if there is one.
    Delete { table: Table, id: u64 },
}

/// Values are drawn from small ranges, so that rows collide, join and get updated often.
fn op() -> impl Strategy<Value = Op> {
    let table = prop_oneof![Just(Table::R), Just(Table::S)];
    prop_oneof![
        3 => (table.clone(), 0..8u64, 0..4u64, 0..3u64).prop_map(|(table, id, k, v)| Op::Put { table, id, k, v }),
        1 => (table, 0..8u64).prop_map(|(table, id)| Op::Delete { table, id }),
    ]
}

/// A sequence of transactions. The first one populates the tables.
fn transactions() -> impl Strategy<Value = Vec<Vec<Op>>> {
    (
        prop::collection::vec(op(), 0..16),
        prop::collection::vec(prop::collection::vec(op(), 1..6), 1..6),
    )
        .prop_map(|(setup, mut txs)| {
            txs.insert(0, setup);
            txs
        })
}

struct Fixture {
    db: TestDB,
    r: TableId,
    s: TableId,
    auth: AuthCtx,
}

impl Fixture {
    fn new() -> Self {
        let db = TestDB::in_memory().unwrap();
        let columns = [
            ("id", AlgebraicType::U64),
            ("k", AlgebraicType::U64),
            ("v", AlgebraicType::U64),
        ];
        let col = |c: u16| ColList::from(ColId(c));
        let create = |name| {
            db.create_table_for_test_with_the_works(name, &columns, &[col(0), col(1)], &[col(0)], StAccess::Public)
                .unwrap()
        };
        let (r, s) = (create("r"), create("s"));
        Self {
            db,
            r,
            s,
            auth: AuthCtx::for_testing(),
        }
    }

    fn table_id(&self, table: Table) -> TableId {
        match table {
            Table::R => self.r,
            Table::S => self.s,
        }
    }

    fn compile(&self, sql: &str) -> Vec<SubscriptionPlan> {
        let tx = self.db.begin_tx(Workload::Subscribe);
        let (plans, _) = SubscriptionPlan::compile(sql, &SchemaViewer::new(&tx, &self.auth), &self.auth)
            .unwrap_or_else(|e| panic!("`{sql}` should compile as a subscription: {e}"));
        let _ = self.db.release_tx(tx);
        plans
    }
}

/// Apply `ops` to `tx`.
fn apply(db: &RelationalDB, fixture: &Fixture, tx: &mut spacetimedb::db::relational_db::MutTx, ops: &[Op]) {
    let delete = |tx: &mut _, table_id, id: u64| {
        let existing = db
            .iter_by_col_eq_mut(tx, table_id, ColId(0), &AlgebraicValue::U64(id))
            .unwrap()
            .map(|row| row.unwrap().to_product_value())
            .collect::<Vec<_>>();
        db.delete_by_rel(tx, table_id, existing);
    };
    for op in ops {
        match *op {
            Op::Put { table, id, k, v } => {
                let table_id = fixture.table_id(table);
                delete(tx, table_id, id);
                insert(db, tx, table_id, &product![id, k, v]).unwrap();
            }
            Op::Delete { table, id } => delete(tx, fixture.table_id(table), id),
        }
    }
}

/// A bag of rows: each distinct row with the number of times it occurs.
type Bag = BTreeMap<ProductValue, i64>;

fn add(bag: &mut Bag, row: ProductValue, n: i64) {
    let count = bag.entry(row.clone()).or_default();
    *count += n;
    if *count == 0 {
        bag.remove(&row);
    }
}

/// Evaluate a subscription from scratch.
fn full_eval(plans: &[SubscriptionPlan], tx: &Tx) -> Bag {
    let tx = DeltaTx::from(tx);
    let mut bag = Bag::new();
    for plan in plans {
        plan.base_plan()
            .execute(&tx, plan.params(), &mut ExecutionMetrics::default(), &mut |row| {
                add(&mut bag, row.to_product_value(), 1);
                Ok(())
            })
            .unwrap();
    }
    bag
}

fn to_product_value(row: &RelValue<'_>) -> ProductValue {
    match row {
        RelValue::Row(row) => row.to_product_value(),
        RelValue::Projection(row) => row.clone(),
    }
}

/// Run the transactions, checking every query's incremental update against full evaluation after each one.
fn check(transactions: &[Vec<Op>]) -> Result<(), TestCaseError> {
    let fixture = Fixture::new();
    let db: &RelationalDB = &fixture.db;
    let queries = QUERIES
        .iter()
        .map(|sql| (*sql, fixture.compile(sql)))
        .collect::<Vec<_>>();
    let index_ids = queries
        .iter()
        .flat_map(|(_, plans)| plans)
        .flat_map(|plan| plan.index_ids())
        .collect::<QueriedTableIndexIds>();

    let tx = db.begin_tx(Workload::Subscribe);
    let mut views = queries
        .iter()
        .map(|(_, plans)| full_eval(plans, &tx))
        .collect::<Vec<_>>();
    let _ = db.release_tx(tx);

    for (n, ops) in transactions.iter().enumerate() {
        let mut tx = db.begin_mut_tx(IsolationLevel::Serializable, Workload::Internal);
        apply(db, &fixture, &mut tx, ops);
        let (tx_data, _, tx) = db
            .commit_tx_downgrade(tx, Workload::Update)
            .map_err(|e: DBError| TestCaseError::fail(e.to_string()))?;
        let delta_tx = DeltaTx::new(&tx, &tx_data, &index_ids);

        for ((sql, plans), view) in queries.iter().zip(&mut views) {
            let before = view.clone();
            let mut expected = before.clone();
            for plan in plans {
                let updates = eval_delta(&delta_tx, &mut ExecutionMetrics::default(), plan)
                    .map_err(|e| TestCaseError::fail(format!("`{sql}` failed to evaluate its delta: {e}")))?;
                let Some(updates) = updates else { continue };
                for row in &updates.inserts {
                    add(&mut expected, to_product_value(row), 1);
                }
                for row in &updates.deletes {
                    add(&mut expected, to_product_value(row), -1);
                }
            }
            let after = full_eval(plans, &tx);
            prop_assert_eq!(
                &expected,
                &after,
                "\n`{}` after transaction {} {:?}\nleft: the view before the transaction, with the incremental update applied\nright: the view evaluated from scratch\nview before: {:?}",
                sql,
                n,
                ops,
                before
            );
            *view = after;
        }
        drop(delta_tx);
        let _ = db.release_tx(tx);
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn incremental_update_matches_full_evaluation(transactions in transactions()) {
        check(&transactions)?;
    }
}

/// Every query in [`QUERIES`] must exercise something, or the property above is vacuous for it.
#[test]
fn queries_return_rows() {
    let fixture = Fixture::new();
    let db: &RelationalDB = &fixture.db;
    let ops = (0..8)
        .flat_map(|id| {
            [Table::R, Table::S].map(|table| Op::Put {
                table,
                id,
                k: id % 4,
                v: id % 3,
            })
        })
        .collect::<Vec<_>>();
    let mut tx = db.begin_mut_tx(IsolationLevel::Serializable, Workload::Internal);
    apply(db, &fixture, &mut tx, &ops);
    let (_, _, tx) = db.commit_tx_downgrade(tx, Workload::Update).unwrap();
    for sql in QUERIES {
        assert!(
            !full_eval(&fixture.compile_with(sql, &tx), &tx).is_empty(),
            "`{sql}` returns no rows from the sample data"
        );
    }
    let _ = db.release_tx(tx);
}

impl Fixture {
    /// Compile against a transaction the caller already holds.
    fn compile_with(&self, sql: &str, tx: &Tx) -> Vec<SubscriptionPlan> {
        SubscriptionPlan::compile(sql, &SchemaViewer::new(tx, &self.auth), &self.auth)
            .unwrap_or_else(|e| panic!("`{sql}` should compile as a subscription: {e}"))
            .0
    }
}
