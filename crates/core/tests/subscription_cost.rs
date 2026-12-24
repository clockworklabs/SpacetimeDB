//! Records how many rows it takes to keep a subscription up to date, as the tables grow.
//!
//! Timings differ from machine to machine, but the number of rows read does not,
//! so the snapshot this test writes marks what an update costs today.
//! A change to the query planner or to the subscription engine that changes that cost changes the snapshot.
//!
//! Each query is kept up to date in two ways:
//!
//! - as a subscription, which is updated from the transaction's changes, and
//! - as a view that a module defines by returning the query. The whole query is evaluated again
//!   whenever a transaction writes something that it read.
//!
//! Timings for the subscriptions are in `crates/bench/benches/sql_guard.rs`.
//!
//! To accept a change in cost:
//!
//! ```text
//! INSTA_UPDATE=always cargo test -p spacetimedb-core --test subscription_cost
//! ```

use std::fmt::Write as _;

use spacetimedb::db::relational_db::tests_utils::{insert, TestDB};
use spacetimedb::db::relational_db::{MutTx, Tx};
use spacetimedb::db::sql::ast::SchemaViewer;
use spacetimedb::identity::AuthCtx;
use spacetimedb::subscription::delta::eval_delta;
use spacetimedb::subscription::module_subscription_manager::QueriedTableIndexIds;
use spacetimedb::subscription::tx::DeltaTx;
use spacetimedb_datastore::execution_context::Workload;
use spacetimedb_datastore::locking_tx_datastore::ViewCallInfo;
use spacetimedb_datastore::traits::{IsolationLevel, TxData};
use spacetimedb_lib::db::auth::StAccess;
use spacetimedb_lib::metrics::ExecutionMetrics;
use spacetimedb_lib::{AlgebraicType, AlgebraicValue, ProductValue};
use spacetimedb_primitives::{ColId, ColList, TableId, ViewId};
use spacetimedb_sats::product;
use spacetimedb_subscription::SubscriptionPlan;

/// How many rows to put in `item`. There is one `player` for every ten.
const SIZES: [u64; 4] = [1_000, 10_000, 100_000, 1_000_000];

const ITEMS_PER_PLAYER: u64 = 10;

const QUERIES: [&str; 4] = [
    // One table, filtered on a column with no index.
    "SELECT * FROM item WHERE kind = 1",
    // A join whose result stays the same size as the tables grow.
    "SELECT item.* FROM item JOIN player ON item.owner = player.id WHERE player.id = 1",
    // A join whose result grows with the tables.
    "SELECT item.* FROM item JOIN player ON item.owner = player.id WHERE player.team = 1",
    // A join with an index on only one side: `player.trophy` has none.
    // A changed item can only be matched with its players by reading every player.
    "SELECT item.* FROM player JOIN item ON player.trophy = item.id",
];

/// What one update cost, and how many rows it produced.
struct Cost {
    rows_scanned: usize,
    index_seeks: usize,
    /// For a subscription, the rows sent to the client. For a view, the rows in its new contents.
    rows_out: usize,
}

impl Cost {
    fn new(sql: &str, metrics: ExecutionMetrics, rows_out: usize) -> Self {
        assert!(rows_out > 0, "`{sql}` returned no rows, so its cost means nothing");
        Self {
            rows_scanned: metrics.rows_scanned,
            index_seeks: metrics.index_seeks,
            rows_out,
        }
    }
}

struct Fixture {
    db: TestDB,
    item: TableId,
    player: TableId,
    auth: AuthCtx,
}

impl Fixture {
    /// `item(id, owner, kind)` has `items` rows, and `player(id, team, trophy)` a tenth as many.
    /// Ids are unique. `item.kind` and `player.trophy` have no index, and every other column does.
    fn new(items: u64) -> Self {
        let db = TestDB::in_memory().unwrap();
        let col = |c: u16| ColList::from(ColId(c));
        let create = |name, columns: [&'static str; 3]| {
            let columns = columns.map(|name| (name, AlgebraicType::U64));
            db.create_table_for_test_with_the_works(name, &columns, &[col(0), col(1)], &[col(0)], StAccess::Public)
                .unwrap()
        };
        let item = create("item", ["id", "owner", "kind"]);
        let player = create("player", ["id", "team", "trophy"]);

        let mut tx = db.begin_mut_tx(IsolationLevel::Serializable, Workload::Internal);
        for id in 0..items {
            insert(&db, &mut tx, item, &product![id, id / ITEMS_PER_PLAYER, id % 10]).unwrap();
        }
        for id in 0..items / ITEMS_PER_PLAYER {
            insert(&db, &mut tx, player, &product![id, id % 10, id * ITEMS_PER_PLAYER + 1]).unwrap();
        }
        db.commit_tx(tx).unwrap();

        Self {
            db,
            item,
            player,
            auth: AuthCtx::for_testing(),
        }
    }

    fn compile(&self, sql: &str) -> Vec<SubscriptionPlan> {
        let tx = self.db.begin_tx(Workload::Subscribe);
        let (plans, _) = SubscriptionPlan::compile(sql, &SchemaViewer::new(&tx, &self.auth), &self.auth)
            .unwrap_or_else(|e| panic!("`{sql}` should compile as a subscription: {e}"));
        let _ = self.db.release_tx(tx);
        plans
    }

    /// Replace the row of `table` with this `id`, which must exist.
    fn update(&self, tx: &mut MutTx, table: TableId, id: u64, row: ProductValue) {
        let old = self
            .db
            .iter_by_col_eq_mut(tx, table, ColId(0), &AlgebraicValue::U64(id))
            .unwrap()
            .map(|row| row.unwrap().to_product_value())
            .collect::<Vec<_>>();
        assert_eq!(self.db.delete_by_rel(tx, table, old), 1);
        insert(&self.db, tx, table, &row).unwrap();
    }

    /// The transaction whose effect is measured.
    /// It updates one player, and one of the ten items which that player owns.
    fn small_tx(&self) -> MutTx {
        let mut tx = self.db.begin_mut_tx(IsolationLevel::Serializable, Workload::Internal);
        // Item 11 stops being of kind 1.
        self.update(&mut tx, self.item, 11, product![11u64, 1u64, 2u64]);
        // Player 1 stays in team 1, but has item 12 as a trophy instead of item 11.
        self.update(&mut tx, self.player, 1, product![1u64, 1u64, 12u64]);
        tx
    }
}

/// Evaluate a view, and record what it reads as the reads of `call`.
///
/// This is the part of `run_query_for_view` that executes the query.
/// That function can only be reached by running a module, and it does not report its metrics.
/// Writing the result to the view's table is not included.
fn evaluate_view(sql: &str, plans: &[SubscriptionPlan], call: &ViewCallInfo, tx: &mut MutTx) -> Cost {
    let mut metrics = ExecutionMetrics::default();
    let mut rows_out = 0;
    for plan in plans {
        tx.with_view_reads(call, |tx| {
            plan.base_plan().execute(tx, plan.params(), &mut metrics, &mut |_| {
                rows_out += 1;
                Ok(())
            })
        })
        .unwrap();
    }
    Cost::new(sql, metrics, rows_out)
}

/// Update a subscription from the changes in `tx_data`.
fn update_subscription(sql: &str, plans: &[SubscriptionPlan], tx: &Tx, tx_data: &TxData) -> Cost {
    let index_ids = plans
        .iter()
        .flat_map(|plan| plan.index_ids())
        .collect::<QueriedTableIndexIds>();
    let delta_tx = DeltaTx::new(tx, tx_data, &index_ids);
    let mut metrics = ExecutionMetrics::default();
    let mut rows_out = 0;
    for plan in plans {
        if let Some(updates) = eval_delta(&delta_tx, &mut metrics, plan).unwrap() {
            rows_out += updates.inserts.len() + updates.deletes.len();
        }
    }
    Cost::new(sql, metrics, rows_out)
}

/// The cost of each query, as a subscription and as a view, for one size of table.
/// As on a live server, stale views are evaluated within the transaction and subscriptions are updated after it.
fn measure(items: u64) -> [(Cost, Cost); QUERIES.len()] {
    let fixture = Fixture::new(items);
    let db = &fixture.db;
    let mut view_id = 0;
    let queries = QUERIES.map(|sql| {
        view_id += 1;
        (sql, fixture.compile(sql), ViewCallInfo::anonymous(ViewId(view_id)))
    });

    // Evaluate each view once, so that the database knows what it reads.
    let mut tx = db.begin_mut_tx(IsolationLevel::Serializable, Workload::Internal);
    for (sql, plans, call) in &queries {
        evaluate_view(sql, plans, call, &mut tx);
    }
    db.commit_tx(tx).unwrap();

    let mut tx = fixture.small_tx();
    let views = queries.each_ref().map(|(sql, plans, call)| {
        assert!(
            tx.views_for_refresh().unwrap().any(|stale| stale == call),
            "the transaction should make `{sql}` stale"
        );
        evaluate_view(sql, plans, call, &mut tx)
    });

    let (tx_data, _, tx) = db.commit_tx_downgrade(tx, Workload::Update).unwrap();
    let mut views = views.into_iter();
    let costs = queries
        .each_ref()
        .map(|(sql, plans, _)| (update_subscription(sql, plans, &tx, &tx_data), views.next().unwrap()));
    let _ = db.release_tx(tx);
    costs
}

/// Printed above the table, so that the snapshot can be read on its own.
const LEGEND: &str = "\
What it costs to keep a query up to date after a transaction that updates one item and one player.
`player` has a tenth as many rows as `item`. A row is counted again at each step of the plan that handles it.
subscription: updated from the transaction's changes; `rows out` are the rows sent to the client.
view:         the whole query is evaluated again; `rows out` are the rows in its result.
";

#[test]
fn rows_read_per_update() {
    let costs = SIZES.map(|size| (size, measure(size)));

    let mut table = LEGEND.to_owned();
    for (n, sql) in QUERIES.iter().enumerate() {
        writeln!(table, "\n{sql}").unwrap();
        writeln!(
            table,
            "  {:<12}  {:>9}  {:>12}  {:>11}  {:>8}",
            "kept as", "items", "rows scanned", "index seeks", "rows out"
        )
        .unwrap();
        let mut section = |name, cost: fn(&(Cost, Cost)) -> &Cost| {
            for (size, costs) in &costs {
                let Cost {
                    rows_scanned,
                    index_seeks,
                    rows_out,
                } = cost(&costs[n]);
                writeln!(
                    table,
                    "  {name:<12}  {size:>9}  {rows_scanned:>12}  {index_seeks:>11}  {rows_out:>8}"
                )
                .unwrap();
            }
        };
        section("subscription", |(subscription, _)| subscription);
        section("view", |(_, view)| view);
    }
    insta::assert_snapshot!("rows_read_per_update", table);
}
