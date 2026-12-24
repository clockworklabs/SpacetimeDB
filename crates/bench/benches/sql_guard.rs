//! Guards the SQL paths that are fast today: compiling a trivial query, and updating a subscription.
//!
//! To compare a change with the code before it, save a baseline first:
//!
//! ```text
//! cargo bench -p spacetimedb-bench --bench sql_guard -- --save-baseline before
//! cargo bench -p spacetimedb-bench --bench sql_guard -- --baseline before
//! ```
//!
//! `benches/subscription.rs` times the first evaluation of a subscription, which this does not.
//! `crates/core/tests/subscription_cost.rs` counts the rows that an update reads, which does not depend on the machine.

use criterion::{black_box, criterion_group, criterion_main, Criterion};
use spacetimedb::db::relational_db::{tests_utils::insert, MutTx};
use spacetimedb::db::sql::ast::SchemaViewer;
use spacetimedb::identity::AuthCtx;
use spacetimedb::subscription::delta::eval_delta;
use spacetimedb::subscription::module_subscription_manager::QueriedTableIndexIds;
use spacetimedb::subscription::tx::DeltaTx;
use spacetimedb_bench::database::BenchDatabase as _;
use spacetimedb_bench::spacetime_raw::SpacetimeRaw;
use spacetimedb_datastore::execution_context::Workload;
use spacetimedb_datastore::traits::IsolationLevel;
use spacetimedb_expr::statement::Statement;
use spacetimedb_lib::db::auth::StAccess;
use spacetimedb_lib::metrics::ExecutionMetrics;
use spacetimedb_physical_plan::compile::compile_select_list;
use spacetimedb_primitives::{ColId, ColList, TableId};
use spacetimedb_query::compile_sql_stmt;
use spacetimedb_sats::{product, AlgebraicType, AlgebraicValue, ProductValue};
use spacetimedb_subscription::SubscriptionPlan;
#[cfg(not(target_env = "msvc"))]
use tikv_jemallocator::Jemalloc;

#[cfg(not(target_env = "msvc"))]
#[global_allocator]
static GLOBAL: Jemalloc = Jemalloc;

const ITEMS: u64 = 1_000_000;
const ITEMS_PER_PLAYER: u64 = 10;

/// Create a table with three `u64` columns.
/// The first is unique, and the first two each have an index.
fn create_table(raw: &SpacetimeRaw, name: &str, columns: [&'static str; 3]) -> TableId {
    let columns = columns.map(|name| (name, AlgebraicType::U64));
    let col = |c: u16| ColList::from(ColId(c));
    raw.db
        .create_table_for_test_with_the_works(name, &columns, &[col(0), col(1)], &[col(0)], StAccess::Public)
        .unwrap()
}

/// How long it takes to parse, type check and plan a trivial query.
fn compile(c: &mut Criterion) {
    let raw = SpacetimeRaw::build(true).unwrap();
    create_table(&raw, "t", ["id", "a", "b"]);
    let sql = "SELECT * FROM t WHERE a = 1";

    let tx = raw.db.begin_tx(Workload::Internal);
    let auth = AuthCtx::for_testing();
    let schema_viewer = SchemaViewer::new(&tx, &auth);

    let mut group = c.benchmark_group("compile");
    group.bench_function("ad-hoc", |b| {
        b.iter(|| {
            let Statement::Select(select) = compile_sql_stmt(black_box(sql), &schema_viewer, &auth).unwrap() else {
                unreachable!("`{sql}` is a SELECT")
            };
            compile_select_list(select).optimize().unwrap()
        })
    });
    // This also plans the queries that update the subscription.
    group.bench_function("subscription", |b| {
        b.iter(|| SubscriptionPlan::compile(black_box(sql), &schema_viewer, &auth).unwrap())
    });
    group.finish();

    let _ = raw.db.release_tx(tx);
}

/// How long it takes to work out what one small transaction changed in a subscription.
/// Committing the transaction, and encoding and sending the update, are not included.
fn update(c: &mut Criterion) {
    let raw = SpacetimeRaw::build(true).unwrap();
    let db = &raw.db;
    let item = create_table(&raw, "item", ["id", "owner", "kind"]);
    let player = create_table(&raw, "player", ["id", "team", "level"]);
    let mut tx = db.begin_mut_tx(IsolationLevel::Serializable, Workload::Internal);
    for id in 0..ITEMS {
        insert(db, &mut tx, item, &product![id, id / ITEMS_PER_PLAYER, id % 10]).unwrap();
    }
    for id in 0..ITEMS / ITEMS_PER_PLAYER {
        insert(db, &mut tx, player, &product![id, id % 10, 0u64]).unwrap();
    }
    db.commit_tx(tx).unwrap();

    let auth = AuthCtx::for_testing();
    let compile = |sql| {
        let tx = db.begin_tx(Workload::Subscribe);
        let (plans, _) = SubscriptionPlan::compile(sql, &SchemaViewer::new(&tx, &auth), &auth).unwrap();
        let _ = db.release_tx(tx);
        plans
    };
    let one_table = compile("SELECT * FROM item WHERE kind = 1");
    let join = compile("SELECT item.* FROM item JOIN player ON item.owner = player.id WHERE player.team = 1");

    // Update one item of kind 1, and the player who owns it.
    let replace = |tx: &mut MutTx, table, id: u64, row: ProductValue| {
        let old = db
            .iter_by_col_eq_mut(tx, table, ColId(0), &AlgebraicValue::U64(id))
            .unwrap()
            .map(|row| row.unwrap().to_product_value())
            .collect::<Vec<_>>();
        assert_eq!(db.delete_by_rel(tx, table, old), 1);
        insert(db, tx, table, &row).unwrap();
    };
    let mut tx = db.begin_mut_tx(IsolationLevel::Serializable, Workload::Internal);
    replace(&mut tx, item, 11, product![11u64, 1u64, 2u64]);
    replace(&mut tx, player, 1, product![1u64, 1u64, 1u64]);
    let (tx_data, _, tx) = db.commit_tx_downgrade(tx, Workload::Update).unwrap();

    let mut group = c.benchmark_group("update-subscription");
    for (name, plans) in [("one-table", &one_table), ("join", &join)] {
        let index_ids = plans
            .iter()
            .flat_map(|plan| plan.index_ids())
            .collect::<QueriedTableIndexIds>();
        group.bench_function(name, |b| {
            b.iter(|| {
                // Indexes the transaction's changes, once per transaction.
                let delta_tx = DeltaTx::new(&tx, &tx_data, &index_ids);
                let mut metrics = ExecutionMetrics::default();
                for plan in plans {
                    let updates = eval_delta(&delta_tx, &mut metrics, black_box(plan)).unwrap();
                    assert!(black_box(updates).is_some());
                }
            })
        });
    }
    group.finish();

    let _ = db.release_tx(tx);
}

criterion_group!(benches, compile, update);
criterion_main!(benches);
