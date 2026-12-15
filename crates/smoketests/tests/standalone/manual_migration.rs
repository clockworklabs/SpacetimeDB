//! End-to-end tests for manual migrations: a module that declares
//! `#[spacetimedb::migration(hash = ..)]` for the schema it replaces.
//!
//! A migration is keyed on the hash of the old module's schema, so each test builds the old
//! module, computes that hash from its WASM, and writes it into the new module's source.

use spacetimedb_smoketests::{require_local_server, Smoketest};

/// Builds the current module code and returns the hash of its schema,
/// as the host computes it when deciding whether a migration applies.
fn schema_hash(test: &Smoketest) -> String {
    let wasm = test.build_rust_module().expect("failed to build module");
    let bytes = std::fs::read(&wasm).expect("failed to read module wasm");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let def = runtime
        .block_on(spacetimedb::host::extract_schema(
            bytes.into(),
            spacetimedb::messages::control_db::HostType::Wasm,
        ))
        .expect("failed to extract schema");
    spacetimedb_lib::hash_value(&def).to_hex().to_string()
}

/// The data rows of `query`'s output, trimmed and sorted, since row order is unspecified.
fn sorted_rows(test: &Smoketest, query: &str) -> Vec<String> {
    let output = test.sql(query).unwrap_or_else(|e| panic!("`{query}` failed: {e:#}"));
    let mut rows: Vec<String> = output
        .lines()
        .skip(2) // The header and the separator under it.
        .map(|line| line.split('|').map(str::trim).collect::<Vec<_>>().join(" "))
        .filter(|line| !line.is_empty())
        .collect();
    rows.sort();
    rows
}

/// Publishes `code` over the test's database.
fn republish(test: &mut Smoketest, code: &str) -> anyhow::Result<String> {
    test.write_module_code(code)?;
    test.publish().current_database()?.break_clients(true).run()
}

const PERSON_V1: &str = r#"
use spacetimedb::{ReducerContext, Table};

#[spacetimedb::table(accessor = person, public, index(accessor = by_name, btree(columns = [name])))]
pub struct Person {
    #[primary_key]
    #[auto_inc]
    id: u64,
    name: String,
    age: u8,
}

#[spacetimedb::reducer]
pub fn add_person(ctx: &ReducerContext, name: String, age: u8) {
    ctx.db.person().insert(Person { id: 0, name, age });
}
"#;

/// `person` with `age` widened to `u32` and a new `nickname` column without a default,
/// neither of which an automatic migration can do.
/// `MIGRATION` is replaced by a migration, if any.
const PERSON_V2: &str = r#"
use spacetimedb::{MigrationContext, ReducerContext, Table};

#[spacetimedb::table(accessor = person, public, index(accessor = by_name, btree(columns = [name])))]
pub struct Person {
    #[primary_key]
    #[auto_inc]
    id: u64,
    name: String,
    age: u32,
    nickname: String,
}

#[spacetimedb::reducer]
pub fn add_person(ctx: &ReducerContext, name: String, age: u32) {
    let nickname = name.to_lowercase();
    ctx.db.person().insert(Person { id: 0, name, age, nickname });
}

MIGRATION
"#;

/// A migration for `PERSON_V2` with the hash `HASH`, which copies each person,
/// then runs `AFTER_COPY` to decide the result.
const PERSON_MIGRATION: &str = r#"
#[spacetimedb::migration(function = migrate, hash = 0xHASH)]
mod dropped {
    #[spacetimedb::table(accessor = person, index(accessor = by_name, btree(columns = [name])))]
    pub struct Person {
        #[primary_key]
        #[auto_inc]
        pub id: u64,
        pub name: String,
        pub age: u8,
    }
}

fn migrate(ctx: &MigrationContext<Dropped>) -> Result<(), String> {
    for old in ctx.dropped.person().iter() {
        ctx.db.person().insert(Person {
            id: old.id,
            nickname: format!("{}-{}", old.name, old.age),
            name: old.name,
            age: u32::from(old.age) * 1000,
        });
    }
    AFTER_COPY
}
"#;

fn person_v2(hash: &str, after_copy: &str) -> String {
    let migration = PERSON_MIGRATION.replace("HASH", hash).replace("AFTER_COPY", after_copy);
    PERSON_V2.replace("MIGRATION", &migration)
}

/// Publishes `PERSON_V1` and adds two people, returning the hash of its schema.
fn publish_person_v1() -> (Smoketest, String) {
    let mut test = Smoketest::builder().module_code(PERSON_V1).autopublish(false).build();
    let hash = schema_hash(&test);
    test.publish().run().expect("initial publish failed");
    test.call("add_person", &["Alice", "30"]).unwrap();
    test.call("add_person", &["Bob", "40"]).unwrap();
    (test, hash)
}

/// Asserts that the database still has `PERSON_V1`'s schema and rows, and accepts writes.
fn assert_person_v1_intact(test: &Smoketest) {
    assert_eq!(
        sorted_rows(test, "SELECT * FROM person"),
        ["1 \"Alice\" 30", "2 \"Bob\" 40"]
    );
    // `add_person` still takes a `u8`, so this is still the old module.
    let error = test.call("add_person", &["Carol", "300"]).unwrap_err();
    assert!(format!("{error:#}").contains("300"), "{error:#}");
    test.call("add_person", &["Carol", "50"]).unwrap();
    test.sql("DELETE FROM person WHERE name = 'Carol'").unwrap();
}

/// A manual migration recreates a changed table, copies its rows through the migration,
/// continues its sequence, and survives a restart.
#[test]
fn manual_migration_copies_rows() {
    require_local_server!();
    let (mut test, hash) = publish_person_v1();

    republish(&mut test, &person_v2(&hash, "Ok(())")).expect("migration should succeed");

    let expected = ["1 \"Alice\" 30000 \"Alice-30\"", "2 \"Bob\" 40000 \"Bob-40\""];
    assert_eq!(sorted_rows(&test, "SELECT * FROM person"), expected);
    // The index on `name` belongs to the new table.
    assert_eq!(
        sorted_rows(&test, "SELECT * FROM person WHERE name = 'Bob'"),
        ["2 \"Bob\" 40000 \"Bob-40\""]
    );
    // The old table is gone.
    assert!(test.sql("SELECT * FROM \"dropped.person\"").is_err());

    // The new table's id sequence continues after the copied ids.
    test.call("add_person", &["Carol", "70000"]).unwrap();
    let rows = sorted_rows(&test, "SELECT * FROM person");
    assert_eq!(rows[..2], expected);
    assert_eq!(rows[2], "3 \"Carol\" 70000 \"carol\"");

    // The migration replays from the commitlog.
    test.sql_confirmed("SELECT * FROM person").unwrap();
    test.restart_server();
    assert_eq!(sorted_rows(&test, "SELECT * FROM person"), rows);
    test.call("add_person", &["Dave", "1"]).unwrap();
    assert!(sorted_rows(&test, "SELECT * FROM person").contains(&"4 \"Dave\" 1 \"dave\"".to_owned()));
}

/// A migration's error message reaches the publisher, and the whole update rolls back,
/// leaving the old module running on the old data. A later correct migration still applies.
#[test]
fn manual_migration_error_rolls_back() {
    let (mut test, hash) = publish_person_v1();

    let error = republish(&mut test, &person_v2(&hash, r#"Err("refusing to migrate".into())"#))
        .expect_err("a failing migration should reject the publish");
    assert!(
        format!("{error:#}").contains("refusing to migrate"),
        "expected the migration's error in: {error:#}"
    );
    assert_person_v1_intact(&test);

    republish(&mut test, &person_v2(&hash, "Ok(())")).expect("migration should succeed after a failed one");
    assert_eq!(
        sorted_rows(&test, "SELECT * FROM person"),
        ["1 \"Alice\" 30000 \"Alice-30\"", "2 \"Bob\" 40000 \"Bob-40\""]
    );
}

/// A migration that panics rejects the publish and rolls back like one that returns an error.
#[test]
fn manual_migration_panic_rolls_back() {
    let (mut test, hash) = publish_person_v1();

    republish(&mut test, &person_v2(&hash, r#"panic!("migration exploded")"#))
        .expect_err("a panicking migration should reject the publish");
    assert_person_v1_intact(&test);
    let logs = test.logs(100).unwrap();
    assert!(
        logs.iter().any(|l| l.contains("migration exploded")),
        "expected the panic in the logs: {logs:?}"
    );
}

/// A migration declared for a different schema does not apply, so a publish that needs one
/// is rejected as an incompatible automatic migration, and changes nothing.
#[test]
fn manual_migration_hash_mismatch_is_rejected() {
    let (mut test, hash) = publish_person_v1();

    let wrong_hash = "0".repeat(64);
    assert_ne!(hash, wrong_hash);
    let error = republish(&mut test, &person_v2(&wrong_hash, "Ok(())"))
        .expect_err("a migration for another schema should not apply");
    assert!(
        format!("{error:#}").contains("requires a manual migration"),
        "expected an automatic migration error in: {error:#}"
    );
    assert_person_v1_intact(&test);

    // The same module with the right hash applies.
    republish(&mut test, &person_v2(&hash, "Ok(())")).expect("migration with the right hash should succeed");
    assert_eq!(sorted_rows(&test, "SELECT * FROM person").len(), 2);
}

/// `PERSON_V1` plus a new table, which an automatic migration can add,
/// and a migration for no schema in particular, which fails if it runs.
const PERSON_V1_WITH_STALE_MIGRATION: &str = r#"
use spacetimedb::{MigrationContext, ReducerContext, Table};

#[spacetimedb::table(accessor = person, public, index(accessor = by_name, btree(columns = [name])))]
pub struct Person {
    #[primary_key]
    #[auto_inc]
    id: u64,
    name: String,
    age: u8,
}

#[spacetimedb::table(accessor = extra, public)]
pub struct Extra {
    x: u8,
}

#[spacetimedb::reducer]
pub fn add_person(ctx: &ReducerContext, name: String, age: u8) {
    ctx.db.person().insert(Person { id: 0, name, age });
}

#[spacetimedb::migration(function = migrate, hash = 0x0000000000000000000000000000000000000000000000000000000000000000)]
mod dropped {
    #[spacetimedb::table(accessor = person)]
    pub struct Person {
        pub id: u64,
    }
}

fn migrate(_ctx: &MigrationContext<Dropped>) -> Result<(), String> {
    Err("this migration must not run".into())
}
"#;

/// A migration declared for another schema doesn't stop an automatic migration,
/// and doesn't run.
#[test]
fn manual_migration_for_other_schema_is_ignored_by_auto_migration() {
    let (mut test, _hash) = publish_person_v1();

    republish(&mut test, PERSON_V1_WITH_STALE_MIGRATION).expect("an automatic migration should succeed");
    assert_eq!(
        sorted_rows(&test, "SELECT * FROM person"),
        ["1 \"Alice\" 30", "2 \"Bob\" 40"]
    );
    test.sql("SELECT * FROM extra").expect("the new table should exist");
}

const RENAMED_V1: &str = r#"
use spacetimedb::{ReducerContext, Table};

#[spacetimedb::table(
    accessor = player,
    name = "game_players",
    public,
    index(accessor = by_score, name = "game_players_score_index", btree(columns = [score])),
)]
pub struct Player {
    #[primary_key]
    id: u32,
    #[unique]
    handle: String,
    score: u16,
}

#[spacetimedb::reducer]
pub fn add_player(ctx: &ReducerContext, id: u32, handle: String, score: u16) {
    ctx.db.player().insert(Player { id, handle, score });
}
"#;

/// The tables of `RENAMED_V1` with `score` widened, read in the migration through each of the
/// old table's accessors: its table, an index, a unique column and the primary key.
const RENAMED_V2: &str = r#"
use spacetimedb::{MigrationContext, ReducerContext, Table};

#[spacetimedb::table(
    accessor = player,
    name = "game_players",
    public,
    index(accessor = by_score, name = "game_players_score_index", btree(columns = [score])),
)]
pub struct Player {
    #[primary_key]
    id: u32,
    #[unique]
    handle: String,
    score: u64,
}

#[spacetimedb::reducer]
pub fn add_player(ctx: &ReducerContext, id: u32, handle: String, score: u64) {
    ctx.db.player().insert(Player { id, handle, score });
}

#[spacetimedb::migration(function = migrate, hash = 0xHASH)]
mod dropped {
    #[spacetimedb::table(
        accessor = player,
        name = "game_players",
        index(accessor = by_score, name = "game_players_score_index", btree(columns = [score])),
    )]
    pub struct Player {
        #[primary_key]
        pub id: u32,
        #[unique]
        pub handle: String,
        pub score: u16,
    }
}

fn migrate(ctx: &MigrationContext<Dropped>) -> Result<(), String> {
    let old = ctx.dropped.player();
    let high_scorers: Vec<_> = old.by_score().filter(100u16..).collect();
    if high_scorers.len() != 1 {
        return Err(format!("expected 1 high scorer, found {}", high_scorers.len()));
    }
    let ada = old.handle().find("ada".to_string()).ok_or("no ada by handle")?;
    let by_id = old.id().find(ada.id).ok_or("no ada by id")?;
    if by_id.handle != "ada" {
        return Err(format!("id {} is {}", ada.id, by_id.handle));
    }
    for p in old.iter() {
        let score = u64::from(p.score) + if p.handle == high_scorers[0].handle { 1_000_000 } else { 0 };
        ctx.db.player().insert(Player { id: p.id, handle: p.handle, score });
    }
    Ok(())
}
"#;

/// A migration finds the old table and its indexes through their accessors when those differ
/// from their canonical names, and the new table keeps both names.
#[test]
fn manual_migration_with_canonical_names() {
    let mut test = Smoketest::builder().module_code(RENAMED_V1).autopublish(false).build();
    let hash = schema_hash(&test);
    test.publish().run().expect("initial publish failed");
    test.call("add_player", &["1", "ada", "250"]).unwrap();
    test.call("add_player", &["2", "grace", "50"]).unwrap();

    republish(&mut test, &RENAMED_V2.replace("HASH", &hash)).expect("migration should succeed");

    assert_eq!(
        sorted_rows(&test, "SELECT * FROM game_players"),
        ["1 \"ada\" 1000250", "2 \"grace\" 50"]
    );
    // The new table's unique constraint and indexes work under their canonical names.
    test.call("add_player", &["3", "linus", "7"]).unwrap();
    assert!(test.call("add_player", &["4", "ada", "1"]).is_err());
    assert_eq!(
        sorted_rows(&test, "SELECT * FROM game_players WHERE score = 7"),
        ["3 \"linus\" 7"]
    );
    assert!(test.sql("SELECT * FROM \"dropped.game_players\"").is_err());
}

const SCHEDULED_V1: &str = r#"
use spacetimedb::{log, ReducerContext, ScheduleAt, Table, TimeDuration};

#[spacetimedb::table(accessor = tick, scheduled(on_tick))]
pub struct Tick {
    #[primary_key]
    #[auto_inc]
    scheduled_id: u64,
    scheduled_at: ScheduleAt,
    label: String,
}

#[spacetimedb::reducer(init)]
pub fn init(ctx: &ReducerContext) {
    ctx.db.tick().insert(Tick {
        scheduled_id: 0,
        scheduled_at: TimeDuration::from_micros(50_000).into(),
        label: "v1".into(),
    });
}

#[spacetimedb::reducer]
pub fn on_tick(_ctx: &ReducerContext, tick: Tick) {
    log::info!("tick {}", tick.label);
}
"#;

/// `tick` with a new `count` column, whose migration keeps the old repeating schedule.
const SCHEDULED_V2: &str = r#"
use spacetimedb::{log, MigrationContext, ReducerContext, ScheduleAt, Table};

#[spacetimedb::table(accessor = tick, scheduled(on_tick))]
pub struct Tick {
    #[primary_key]
    #[auto_inc]
    scheduled_id: u64,
    scheduled_at: ScheduleAt,
    label: String,
    count: u32,
}

#[spacetimedb::reducer]
pub fn on_tick(_ctx: &ReducerContext, tick: Tick) {
    log::info!("tick {} {}", tick.label, tick.count);
}

#[spacetimedb::migration(function = migrate, hash = 0xHASH)]
mod dropped {
    #[spacetimedb::table(accessor = tick)]
    pub struct Tick {
        #[primary_key]
        #[auto_inc]
        pub scheduled_id: u64,
        pub scheduled_at: spacetimedb::ScheduleAt,
        pub label: String,
    }
}

fn migrate(ctx: &MigrationContext<Dropped>) {
    for old in ctx.dropped.tick().iter() {
        ctx.db.tick().insert(Tick {
            scheduled_id: old.scheduled_id,
            scheduled_at: old.scheduled_at,
            label: format!("{}-migrated", old.label),
            count: 7,
        });
    }
}
"#;

/// A migration that recreates a scheduled table keeps its schedules firing,
/// with the migrated rows, and the old table's schedules stop.
#[test]
fn manual_migration_of_scheduled_table() {
    let mut test = Smoketest::builder()
        .module_code(SCHEDULED_V1)
        .autopublish(false)
        .build();
    let hash = schema_hash(&test);
    test.publish().run().expect("initial publish failed");
    wait_for_log(&test, "tick v1");

    republish(&mut test, &SCHEDULED_V2.replace("HASH", &hash)).expect("migration should succeed");

    assert_eq!(
        sorted_rows(&test, "SELECT label, count FROM tick"),
        ["\"v1-migrated\" 7"]
    );
    wait_for_log(&test, "tick v1-migrated 7");
    let logs = test.logs(1000).unwrap();
    assert!(
        !logs.iter().any(|l| l.contains("error") || l.contains("not found")),
        "the old table's schedule should not fire after the migration: {logs:?}"
    );
}

/// Waits up to 10 seconds for a log line containing `needle`.
fn wait_for_log(test: &Smoketest, needle: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let logs = test.logs(1000).unwrap();
        if logs.iter().any(|l| l.contains(needle)) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {needle:?} in logs: {logs:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

const REMOVED_V1: &str = r#"
use spacetimedb::{ReducerContext, Table};

#[spacetimedb::table(accessor = legacy_score)]
pub struct LegacyScore {
    name: String,
    points: u32,
}

#[spacetimedb::table(accessor = total, public)]
pub struct Total {
    #[primary_key]
    name: String,
    points: u64,
}

#[spacetimedb::reducer]
pub fn add_score(ctx: &ReducerContext, name: String, points: u32) {
    ctx.db.legacy_score().insert(LegacyScore { name, points });
}
"#;

/// Removes `legacy_score`, which still has rows, folding them into `total`.
const REMOVED_V2: &str = r#"
use spacetimedb::{MigrationContext, Table};

#[spacetimedb::table(accessor = total, public)]
pub struct Total {
    #[primary_key]
    name: String,
    points: u64,
}

#[spacetimedb::migration(function = migrate, hash = 0xHASH)]
mod dropped {
    #[spacetimedb::table(accessor = legacy_score)]
    pub struct LegacyScore {
        pub name: String,
        pub points: u32,
    }
}

fn migrate(ctx: &MigrationContext<Dropped>) {
    for score in ctx.dropped.legacy_score().iter() {
        let mut total = ctx.db.total().name().find(&score.name).unwrap_or(Total { name: score.name.clone(), points: 0 });
        total.points += u64::from(score.points);
        ctx.db.total().name().delete(&score.name);
        ctx.db.total().insert(total);
    }
}
"#;

/// A manual migration may remove a table that still has rows, after reading them.
#[test]
fn manual_migration_removes_table_with_rows() {
    let mut test = Smoketest::builder().module_code(REMOVED_V1).autopublish(false).build();
    let hash = schema_hash(&test);
    test.publish().run().expect("initial publish failed");
    test.call("add_score", &["ada", "3"]).unwrap();
    test.call("add_score", &["ada", "4"]).unwrap();
    test.call("add_score", &["bob", "5"]).unwrap();

    republish(&mut test, &REMOVED_V2.replace("HASH", &hash)).expect("migration should succeed");

    assert_eq!(sorted_rows(&test, "SELECT * FROM total"), ["\"ada\" 7", "\"bob\" 5"]);
    assert!(test.sql("SELECT * FROM legacy_score").is_err());
    assert!(test.sql("SELECT * FROM \"dropped.legacy_score\"").is_err());
}
