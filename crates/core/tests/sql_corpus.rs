//! A corpus of SQL statements, run through the real ad-hoc SQL path and compared with SQLite.
//!
//! Each `tests/sql_corpus/*.sql` file is a list of statements, and has a test of its own.
//! Every statement is run against the same small fixture in SpacetimeDB and in SQLite.
//! The outcome of each statement goes into the file's snapshot in `tests/snapshots/`:
//! the rows it returned or the error it was rejected with,
//! whether it is accepted as a subscription,
//! and what the reference database made of it.
//!
//! A test fails when:
//! - both databases accept a statement and return different rows, or
//! - the outcome differs from the snapshot.
//!
//! The snapshots are a record of what SQL we support and how we report what we do not,
//! so a change to SQL support shows up in review as a diff to them.
//! `sql_corpus__summary.snap` holds the totals,
//! and `sql_corpus__error_quality.snap` how helpful our error messages are on `09_errors.sql`.
//! To see and accept new output, run:
//!
//! ```sh
//! cargo insta test -p spacetimedb-core --test sql_corpus --review
//! ```
//!
//! To add a corpus file, list it in `corpus_tests!` at the end of this file.
//!
//! A statement can opt out of the comparison with a comment on the line before it:
//!
//! ```sql
//! -- oracle: skip LIMIT without ORDER BY returns an arbitrary row
//! SELECT * FROM player LIMIT 1;
//! ```
//!
//! A statement where we are known to be wrong is marked the same way.
//! Its disagreement is recorded in the snapshot and does not fail the test,
//! so the corpus can describe a bug before the bug is fixed:
//!
//! ```sql
//! -- oracle: known-bug the column list is not checked against the table
//! INSERT INTO guild (id, nope) VALUES (109, 'z');
//! ```
//!
//! In `09_errors.sql`, each statement also says what a good error message for it must mention.
//! A statement that needs several things named has one line for each:
//!
//! ```sql
//! -- expect-error-mentions: String
//! -- expect-error-mentions: U32
//! SELECT * FROM player WHERE name = level;
//! ```
//!
//! A statement there can also say where the mistake is, as a line and column counted from 1.
//! The message must then give that place to count as saying where.
//! Statements keep their line breaks, so that the line is checked as well as the column:
//!
//! ```sql
//! -- expect-error-mentions: nmae
//! -- expect-error-at: 3:7
//! SELECT *
//! FROM player
//! WHERE nmae = 'ann';
//! ```
//!
//! A corpus file can bring tables of its own, which only its statements see, on top of the shared fixture.
//! They are given as SQL, which can run over several lines:
//!
//! ```sql
//! -- fixture: CREATE TABLE t1(a INTEGER PRIMARY KEY, x VARCHAR(30));
//! -- fixture: INSERT INTO t1 VALUES (1,'one'),
//! -- fixture: (2,'two');
//! ```

use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use rusqlite::types::Value as SqliteValue;
use spacetimedb::db::relational_db::tests_utils::{insert, TestDB};
use spacetimedb::db::relational_db::RelationalDB;
use spacetimedb::db::sql::ast::SchemaViewer;
use spacetimedb::error::DBError;
use spacetimedb::identity::AuthCtx;
use spacetimedb::sql::execute::run;
use spacetimedb::subscription::module_subscription_actor::ModuleSubscriptions;
use spacetimedb_datastore::execution_context::Workload;
use spacetimedb_lib::db::auth::StAccess;
use spacetimedb_lib::{AlgebraicType, AlgebraicValue, Identity, ProductValue, Timestamp};
use spacetimedb_primitives::{ColId, ColList};
use spacetimedb_sats::algebraic_value::ser::value_serialize;
use spacetimedb_sats::product;
use spacetimedb_subscription::SubscriptionPlan;

/// One table of the fixture, as both databases see it.
struct FixtureTable {
    name: &'static str,
    columns: Vec<(&'static str, AlgebraicType)>,
    /// Single-column indexes.
    indexes: Vec<u16>,
    /// Single-column unique constraints. Each must also be in `indexes`.
    unique: Vec<u16>,
    rows: Vec<ProductValue>,
}

/// The data every corpus file starts from.
///
/// Values are chosen to be exact in both databases: no `u64` above `i64::MAX`,
/// and only floats with exact binary representations.
fn fixture() -> Vec<FixtureTable> {
    vec![
        FixtureTable {
            name: "player",
            columns: vec![
                ("id", AlgebraicType::U64),
                ("name", AlgebraicType::String),
                ("level", AlgebraicType::U32),
                ("score", AlgebraicType::I64),
                ("active", AlgebraicType::Bool),
            ],
            indexes: vec![0, 2],
            unique: vec![0],
            rows: vec![
                product![1u64, "ann", 5u32, 120i64, true],
                product![2u64, "bob", 3u32, -40i64, true],
                product![3u64, "cy", 5u32, 0i64, false],
                product![4u64, "dee", 1u32, 75i64, true],
                product![5u64, "ann", 2u32, 75i64, false],
            ],
        },
        FixtureTable {
            name: "item",
            columns: vec![
                ("id", AlgebraicType::U64),
                ("owner_id", AlgebraicType::U64),
                ("kind", AlgebraicType::String),
                ("qty", AlgebraicType::U32),
                ("weight", AlgebraicType::F64),
            ],
            indexes: vec![0, 1],
            unique: vec![0],
            rows: vec![
                product![10u64, 1u64, "sword", 1u32, 3.5f64],
                product![11u64, 1u64, "potion", 5u32, 0.25f64],
                product![12u64, 2u64, "potion", 2u32, 0.25f64],
                product![13u64, 3u64, "shield", 1u32, 6.0f64],
                // No player has id 9.
                product![14u64, 9u64, "potion", 7u32, 0.25f64],
            ],
        },
        FixtureTable {
            name: "guild",
            columns: vec![("id", AlgebraicType::U64), ("name", AlgebraicType::String)],
            indexes: vec![0],
            unique: vec![0],
            rows: vec![product![100u64, "red"], product![101u64, "blue"]],
        },
        FixtureTable {
            name: "membership",
            columns: vec![("player_id", AlgebraicType::U64), ("guild_id", AlgebraicType::U64)],
            indexes: vec![0, 1],
            unique: vec![],
            rows: vec![product![1u64, 100u64], product![2u64, 100u64], product![3u64, 101u64]],
        },
    ]
    .into_iter()
    .chain(cookbook_fixture())
    .collect()
}

/// The identity statements run as, which is what `:sender` stands for.
fn sender() -> AlgebraicValue {
    value_serialize(&AuthCtx::for_testing().caller())
}

/// Some other identity.
fn identity(n: u8) -> AlgebraicValue {
    value_serialize(&Identity::from_hex(format!("{n:064x}")).unwrap())
}

fn timestamp(rfc3339: &str) -> AlgebraicValue {
    value_serialize(&Timestamp::parse_from_rfc3339(rfc3339).unwrap())
}

fn some(text: &str) -> AlgebraicValue {
    AlgebraicValue::OptionSome(AlgebraicValue::String(text.into()))
}

/// Tables for `10_cookbook.sql`, cut down from the schemas of the example apps its statements come from.
/// They carry the column types that real modules use and the tables above do not:
/// identities, timestamps, optional values and nested structs.
fn cookbook_fixture() -> Vec<FixtureTable> {
    let none = AlgebraicValue::OptionNone;
    let position = AlgebraicType::product([
        ("x", AlgebraicType::F32),
        ("y", AlgebraicType::F32),
        ("z", AlgebraicType::F32),
    ]);
    let transform = |x: f32, z: f32| {
        AlgebraicValue::product([AlgebraicValue::product([
            AlgebraicValue::from(x),
            AlgebraicValue::from(0f32),
            AlgebraicValue::from(z),
        ])])
    };
    vec![
        // gym-bookings
        FixtureTable {
            name: "gym_user",
            columns: vec![
                ("identity", AlgebraicType::identity()),
                ("name", AlgebraicType::String),
                ("service", AlgebraicType::option(AlgebraicType::String)),
                ("is_admin", AlgebraicType::Bool),
            ],
            indexes: vec![0],
            unique: vec![0],
            rows: vec![
                product![sender(), "kris", none(), true],
                product![identity(1), "ana", some("yoga"), false],
                product![identity(2), "ben", some("spin"), false],
                product![identity(3), "cal", none(), false],
            ],
        },
        FixtureTable {
            name: "appointment",
            columns: vec![
                ("id", AlgebraicType::U64),
                ("client", AlgebraicType::identity()),
                ("provider", AlgebraicType::identity()),
                ("starts_at", AlgebraicType::timestamp()),
            ],
            indexes: vec![0, 1, 2],
            unique: vec![0],
            rows: vec![
                product![1u64, sender(), identity(1), timestamp("2026-01-05T09:00:00+00:00")],
                product![2u64, identity(3), identity(1), timestamp("2026-01-07T18:30:00+00:00")],
                product![3u64, identity(3), identity(2), timestamp("2026-01-12T09:00:00+00:00")],
                product![4u64, sender(), identity(2), timestamp("2026-01-14T07:00:00+00:00")],
                // No user has identity 9.
                product![5u64, identity(3), identity(9), timestamp("2026-01-15T07:00:00+00:00")],
            ],
        },
        // chess-tournament
        FixtureTable {
            name: "chess_move",
            columns: vec![
                ("id", AlgebraicType::U64),
                ("match_id", AlgebraicType::U64),
                ("move_index", AlgebraicType::U32),
                ("algebraic_notation", AlgebraicType::String),
            ],
            indexes: vec![0, 1],
            unique: vec![0],
            rows: vec![
                product![1u64, 1u64, 1u32, "e5"],
                product![2u64, 1u64, 0u32, "e4"],
                product![3u64, 2u64, 0u32, "d4"],
                product![4u64, 1u64, 2u32, "Nf3"],
            ],
        },
        FixtureTable {
            name: "comment",
            columns: vec![
                ("id", AlgebraicType::U64),
                ("match_id", AlgebraicType::U64),
                ("text", AlgebraicType::String),
                ("posted_at", AlgebraicType::timestamp()),
            ],
            indexes: vec![0, 1],
            unique: vec![0],
            rows: vec![
                product![1u64, 1u64, "a classic opening", timestamp("2026-01-05T10:00:01+00:00")],
                product![2u64, 1u64, "and the reply", timestamp("2026-01-05T10:00:09+00:00")],
                product![3u64, 2u64, "queen's pawn", timestamp("2026-01-05T10:00:05+00:00")],
            ],
        },
        FixtureTable {
            name: "agent",
            columns: vec![("identity", AlgebraicType::identity())],
            indexes: vec![0],
            unique: vec![0],
            rows: vec![product![identity(1)]],
        },
        // wikiwatch
        FixtureTable {
            name: "edit",
            columns: vec![
                ("rc_id", AlgebraicType::U64),
                ("page_id", AlgebraicType::U64),
                ("user_name", AlgebraicType::String),
                ("is_bot", AlgebraicType::Bool),
                ("old_len", AlgebraicType::U32),
                ("new_len", AlgebraicType::U32),
                ("edited_at", AlgebraicType::timestamp()),
                ("live", AlgebraicType::Bool),
                ("in_argument", AlgebraicType::Bool),
            ],
            indexes: vec![0, 1, 6, 7, 8],
            unique: vec![0],
            rows: vec![
                product![
                    1u64,
                    7u64,
                    "ada",
                    false,
                    100u32,
                    160u32,
                    timestamp("2026-01-05T12:00:00+00:00"),
                    true,
                    true
                ],
                product![
                    2u64,
                    7u64,
                    "bo",
                    false,
                    160u32,
                    100u32,
                    timestamp("2026-01-05T12:01:00+00:00"),
                    true,
                    true
                ],
                product![
                    3u64,
                    7u64,
                    "ada",
                    false,
                    100u32,
                    160u32,
                    timestamp("2026-01-05T12:02:00+00:00"),
                    true,
                    true
                ],
                product![
                    4u64,
                    7u64,
                    "bo",
                    false,
                    160u32,
                    100u32,
                    timestamp("2026-01-05T12:03:00+00:00"),
                    true,
                    true
                ],
                product![
                    5u64,
                    7u64,
                    "fixbot",
                    true,
                    100u32,
                    101u32,
                    timestamp("2026-01-05T12:04:00+00:00"),
                    true,
                    true
                ],
                product![
                    6u64,
                    8u64,
                    "cy",
                    false,
                    2000u32,
                    2500u32,
                    timestamp("2026-01-05T12:05:00+00:00"),
                    true,
                    false
                ],
                product![
                    7u64,
                    8u64,
                    "ada",
                    false,
                    2500u32,
                    2400u32,
                    timestamp("2026-01-05T12:06:00+00:00"),
                    true,
                    false
                ],
                product![
                    8u64,
                    9u64,
                    "cy",
                    false,
                    0u32,
                    300u32,
                    timestamp("2026-01-05T12:07:00+00:00"),
                    true,
                    false
                ],
                // No longer live, and its page has no preview.
                product![
                    9u64,
                    10u64,
                    "dee",
                    false,
                    50u32,
                    40u32,
                    timestamp("2026-01-04T08:00:00+00:00"),
                    false,
                    false
                ],
            ],
        },
        FixtureTable {
            name: "article_preview",
            columns: vec![
                ("page_id", AlgebraicType::U64),
                ("title", AlgebraicType::String),
                ("description", AlgebraicType::option(AlgebraicType::String)),
            ],
            indexes: vec![0],
            unique: vec![0],
            rows: vec![
                product![7u64, "Pluto", some("dwarf planet")],
                product![8u64, "Tea", none()],
                product![11u64, "Unedited", none()],
            ],
        },
        FixtureTable {
            name: "settings",
            columns: vec![("id", AlgebraicType::U8), ("wikipedia_contact", AlgebraicType::String)],
            indexes: vec![0],
            unique: vec![0],
            rows: vec![product![0u8, "old@example.com"]],
        },
        // web-request-example
        FixtureTable {
            name: "web_request",
            columns: vec![("id", AlgebraicType::U64), ("uri", AlgebraicType::String)],
            indexes: vec![0],
            unique: vec![0],
            rows: vec![
                product![1u64, "https://example.com/a"],
                product![2u64, "https://example.com/b"],
            ],
        },
        FixtureTable {
            name: "known_identity",
            columns: vec![("identity", AlgebraicType::identity())],
            indexes: vec![0],
            unique: vec![0],
            rows: vec![product![sender()], product![identity(1)]],
        },
        // multiple-position-updates
        FixtureTable {
            name: "entity_position",
            columns: vec![
                ("entity_id", AlgebraicType::U64),
                ("transform", AlgebraicType::product([("position", position)])),
            ],
            indexes: vec![0],
            unique: vec![0],
            rows: vec![
                product![1u64, transform(0.0, 0.0)],
                product![2u64, transform(4.5, -8.0)],
                product![3u64, transform(64.0, 0.0)],
                product![4u64, transform(0.0, -32.0)],
            ],
        },
    ]
}

/// The tables that a corpus file brings with it, in its `-- fixture:` lines.
///
/// SQLite reads the SQL, and the tables are then built from what it holds, so both databases get the same data.
/// An `INTEGER` column is an `i32` and a `VARCHAR` one is a string.
/// Our fixture has single-column indexes only, so an index on several columns becomes one on the first of them.
fn fixture_in(text: &str) -> Vec<FixtureTable> {
    let sql = text
        .lines()
        .filter_map(|line| line.trim().strip_prefix("-- fixture:"))
        .collect::<Vec<_>>()
        .join("\n");
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch(&sql).unwrap();

    // Every row of a query, converted with `read`.
    fn all<T>(conn: &rusqlite::Connection, sql: &str, read: impl Fn(&rusqlite::Row) -> rusqlite::Result<T>) -> Vec<T> {
        let mut stmt = conn.prepare(sql).unwrap();
        let rows = stmt.query_map([], |row| read(row)).unwrap();
        rows.map(Result::unwrap).collect()
    }

    all(
        &conn,
        "SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY rowid",
        |row| row.get::<_, String>(0),
    )
    .into_iter()
    .map(|name| {
        // The rest of the fixture is made of literals, so names are `&'static str`.
        let name: &'static str = name.leak();
        let info = all(
            &conn,
            &format!("SELECT name, type, pk FROM pragma_table_info('{name}')"),
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, bool>(2)?,
                ))
            },
        );
        let unique = (0..)
            .zip(&info)
            .filter(|(_, (_, _, pk))| *pk)
            .map(|(i, _)| i)
            .collect::<Vec<u16>>();
        let mut indexes = all(
            &conn,
            &format!(
                "SELECT col.cid FROM pragma_index_list('{name}') AS idx, pragma_index_info(idx.name) AS col \
                 WHERE col.seqno = 0"
            ),
            |row| row.get::<_, u16>(0),
        );
        indexes.extend(&unique);
        indexes.sort();
        indexes.dedup();
        let rows = all(&conn, &format!("SELECT * FROM {name}"), |row| {
            (0..info.len())
                .map(|i| {
                    Ok(match row.get(i)? {
                        SqliteValue::Integer(v) => AlgebraicValue::I32(v.try_into().unwrap()),
                        SqliteValue::Text(v) => AlgebraicValue::String(v.into()),
                        v => panic!("a value in {name} that the fixture cannot hold: {v:?}"),
                    })
                })
                .collect::<rusqlite::Result<ProductValue>>()
        });
        let columns = info
            .into_iter()
            .map(|(column, ty, _)| match ty.as_str() {
                "INTEGER" => (&*column.leak(), AlgebraicType::I32),
                ty if ty.starts_with("VARCHAR") => (&*column.leak(), AlgebraicType::String),
                ty => panic!("a column type in {name} that the fixture cannot hold: {ty}"),
            })
            .collect();
        FixtureTable {
            name,
            columns,
            indexes,
            unique,
            rows,
        }
    })
    .collect()
}

/// SpacetimeDB, loaded with the fixture.
struct Ours {
    db: TestDB,
    subs: ModuleSubscriptions,
    runtime: tokio::runtime::Runtime,
    auth: AuthCtx,
}

impl Ours {
    fn new(tables: &[FixtureTable]) -> Self {
        let db = TestDB::in_memory().unwrap();
        for table in tables {
            let cols = |cols: &[u16]| cols.iter().map(|c| ColList::from(ColId(*c))).collect::<Vec<_>>();
            let table_id = db
                .create_table_for_test_with_the_works(
                    table.name,
                    &table.columns,
                    &cols(&table.indexes),
                    &cols(&table.unique),
                    StAccess::Public,
                )
                .unwrap();
            db.with_auto_commit(Workload::Internal, |tx| -> Result<(), DBError> {
                for row in &table.rows {
                    insert(&db, tx, table_id, row)?;
                }
                Ok(())
            })
            .unwrap();
        }
        let db_arc: Arc<RelationalDB> = db.db.clone();
        let (subs, runtime) = ModuleSubscriptions::for_test_new_runtime(db_arc);
        Self {
            db,
            subs,
            runtime,
            auth: AuthCtx::for_testing(),
        }
    }

    /// Run a statement through the ad-hoc SQL path, returning column names and rows.
    fn run(&self, sql: &str) -> Result<(Vec<String>, Vec<Vec<SqliteValue>>), String> {
        let mut head = vec![];
        self.runtime
            .block_on(run(
                self.db.db.clone(),
                sql.to_owned(),
                self.auth.clone(),
                Some(self.subs.clone()),
                None,
                &mut head,
            ))
            .map(|result| {
                let rows = result
                    .rows
                    .iter()
                    .map(|row| {
                        assert_eq!(row.elements.len(), head.len(), "a row does not match its header: {sql}");
                        head.iter()
                            .zip(&row.elements)
                            .map(|((_, ty), value)| to_reference(ty, value))
                            .collect()
                    })
                    .collect();
                (head.iter().map(|(name, _)| name.to_string()).collect(), rows)
            })
            .map_err(|e| e.to_string())
    }

    /// Is this statement accepted as a subscription?
    fn subscribe(&self, sql: &str) -> Result<(), String> {
        let tx = self.db.begin_tx(Workload::Subscribe);
        let result = SubscriptionPlan::compile(sql, &SchemaViewer::new(&tx, &self.auth), &self.auth)
            .map(drop)
            .map_err(|e| e.to_string());
        let _ = self.db.release_tx(tx);
        result
    }

    /// Every row of a table, for comparing state after DML.
    fn table_rows(&self, table: &str) -> Vec<Vec<String>> {
        let (_, rows) = self.run(&format!("SELECT * FROM {table}")).unwrap();
        rows.iter().map(|row| text_row(row)).collect()
    }
}

/// SQLite, loaded with the same fixture.
struct Reference {
    conn: rusqlite::Connection,
}

impl Reference {
    fn new(tables: &[FixtureTable]) -> Self {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        for table in tables {
            let columns = table
                .columns
                .iter()
                .map(|(name, ty)| format!("{name} {}", sqlite_type(ty)))
                .collect::<Vec<_>>()
                .join(", ");
            conn.execute_batch(&format!("CREATE TABLE {} ({columns})", table.name))
                .unwrap();
            let placeholders = vec!["?"; table.columns.len()].join(", ");
            let mut stmt = conn
                .prepare(&format!("INSERT INTO {} VALUES ({placeholders})", table.name))
                .unwrap();
            for row in &table.rows {
                let values = table
                    .columns
                    .iter()
                    .zip(&row.elements)
                    .map(|((_, ty), v)| to_reference(ty, v));
                stmt.execute(rusqlite::params_from_iter(values)).unwrap();
            }
        }
        Self { conn }
    }

    /// Run a statement. Its effects are kept only if `keep` returns true for its result,
    /// so the two databases hold the same data after a statement that only one of them accepted.
    fn run(&self, sql: &str, keep: bool) -> Result<Vec<Vec<String>>, String> {
        self.conn.execute_batch("SAVEPOINT stmt").unwrap();
        let result = self.query(sql);
        if !(keep && result.is_ok()) {
            self.conn.execute_batch("ROLLBACK TO stmt").unwrap();
        }
        self.conn.execute_batch("RELEASE stmt").unwrap();
        result
    }

    fn query(&self, sql: &str) -> Result<Vec<Vec<String>>, String> {
        let mut stmt = self.conn.prepare(sql).map_err(|e| e.to_string())?;
        let ncols = stmt.column_count();
        let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
        let mut out = vec![];
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            out.push(
                (0..ncols)
                    .map(|i| text_cell(&row.get::<_, SqliteValue>(i).unwrap()))
                    .collect(),
            );
        }
        Ok(out)
    }

    fn table_rows(&self, table: &str) -> Vec<Vec<String>> {
        self.query(&format!("SELECT * FROM {table}")).unwrap()
    }

    /// Replace a table's rows, to bring the reference back in step after a known disagreement.
    fn replace_rows(&self, table: &str, rows: &[Vec<SqliteValue>]) {
        self.conn.execute_batch(&format!("DELETE FROM {table}")).unwrap();
        for row in rows {
            let placeholders = vec!["?"; row.len()].join(", ");
            self.conn
                .execute(
                    &format!("INSERT INTO {table} VALUES ({placeholders})"),
                    rusqlite::params_from_iter(row),
                )
                .unwrap();
        }
    }
}

fn sqlite_type(ty: &AlgebraicType) -> &'static str {
    match ty {
        AlgebraicType::F32 | AlgebraicType::F64 => "REAL",
        AlgebraicType::Bool
        | AlgebraicType::I8
        | AlgebraicType::U8
        | AlgebraicType::I16
        | AlgebraicType::U16
        | AlgebraicType::I32
        | AlgebraicType::U32
        | AlgebraicType::I64
        | AlgebraicType::U64 => "INTEGER",
        ty => match ty.as_option() {
            Some(inner) => sqlite_type(inner),
            None => "TEXT",
        },
    }
}

/// One of our values, as the reference database holds it.
/// Our results are compared and printed in this form, so the two databases agree on how a value looks.
///
/// SQLite has integers, floats, text and `NULL`, so:
/// - a boolean is `0` or `1`,
/// - an optional value is the value or `NULL`,
/// - a timestamp is its RFC 3339 text, which sorts and compares in time order while every value is in UTC,
/// - an identity is its hex text,
/// - anything else, such as a nested struct, is opaque text that can only be compared whole.
fn to_reference(ty: &AlgebraicType, value: &AlgebraicValue) -> SqliteValue {
    if let (Some(inner), AlgebraicValue::Sum(sum)) = (ty.as_option(), value) {
        return match sum.tag {
            0 => to_reference(inner, &sum.value),
            _ => SqliteValue::Null,
        };
    }
    if let AlgebraicValue::Product(product) = value {
        match &*product.elements {
            [AlgebraicValue::I64(micros)] if ty.is_timestamp() => {
                let text = Timestamp::from_micros_since_unix_epoch(*micros).to_rfc3339().unwrap();
                return SqliteValue::Text(text);
            }
            [AlgebraicValue::U256(id)] if ty.is_identity() => {
                return SqliteValue::Text(format!("0x{}", Identity::from_u256(**id).to_hex()));
            }
            _ => {}
        }
    }
    match value {
        AlgebraicValue::Bool(v) => SqliteValue::Integer(*v as i64),
        AlgebraicValue::I8(v) => SqliteValue::Integer(*v as i64),
        AlgebraicValue::U8(v) => SqliteValue::Integer(*v as i64),
        AlgebraicValue::I16(v) => SqliteValue::Integer(*v as i64),
        AlgebraicValue::U16(v) => SqliteValue::Integer(*v as i64),
        AlgebraicValue::I32(v) => SqliteValue::Integer(*v as i64),
        AlgebraicValue::U32(v) => SqliteValue::Integer(*v as i64),
        AlgebraicValue::I64(v) => SqliteValue::Integer(*v),
        // A `u64` too large for SQLite's integers is kept as text.
        AlgebraicValue::U64(v) => {
            i64::try_from(*v).map_or_else(|_| SqliteValue::Text(v.to_string()), SqliteValue::Integer)
        }
        AlgebraicValue::F32(v) => SqliteValue::Real(v.into_inner() as f64),
        AlgebraicValue::F64(v) => SqliteValue::Real(v.into_inner()),
        AlgebraicValue::String(v) => SqliteValue::Text(v.to_string()),
        other => SqliteValue::Text(format!("{other:?}")),
    }
}

fn text_cell(value: &SqliteValue) -> String {
    match value {
        SqliteValue::Null => "NULL".to_owned(),
        SqliteValue::Integer(v) => v.to_string(),
        SqliteValue::Real(v) => format!("{v:?}"),
        SqliteValue::Text(v) => format!("'{v}'"),
        SqliteValue::Blob(v) => format!("{v:?}"),
    }
}

fn text_row(row: &[SqliteValue]) -> Vec<String> {
    row.iter().map(text_cell).collect()
}

/// One statement of a corpus file.
struct Statement {
    sql: String,
    /// Why this statement is not compared with the reference, if it is not.
    skip_oracle: Option<String>,
    /// The bug that makes us disagree with the reference on this statement, if one is known.
    known_bug: Option<String>,
    /// What a good error message for this statement must mention.
    expect_mentions: Vec<String>,
    /// The line and column, counted from 1, that an error message for the statement must give.
    expect_at: Option<(usize, usize)>,
}

/// A statement on one line, as it is printed in a snapshot.
fn on_one_line(sql: &str) -> String {
    sql.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Split a corpus file into statements.
/// A statement ends at a line ending in `;`.
/// It keeps its line breaks and indentation, so that a position in an error message can be checked.
/// A `--` line is a comment.
/// `-- oracle: skip <reason>`, `-- oracle: known-bug <description>` and `-- expect-error-mentions: <text>`
/// apply to the next statement.
fn parse_corpus(text: &str) -> Vec<Statement> {
    let mut statements = vec![];
    let mut sql = String::new();
    let mut skip_oracle = None;
    let mut known_bug = None;
    let mut expect_mentions = vec![];
    let mut expect_at = None;
    for line in text.lines() {
        let line = line.trim_end();
        if let Some(comment) = line.trim_start().strip_prefix("--") {
            if let Some(reason) = comment.trim().strip_prefix("oracle: skip") {
                skip_oracle = Some(reason.trim().to_owned());
            }
            if let Some(bug) = comment.trim().strip_prefix("oracle: known-bug") {
                known_bug = Some(bug.trim().to_owned());
            }
            if let Some(mention) = comment.trim().strip_prefix("expect-error-mentions:") {
                expect_mentions.push(mention.trim().to_owned());
            }
            if let Some(at) = comment.trim().strip_prefix("expect-error-at:") {
                let (line, column) = at.trim().split_once(':').expect("expect-error-at: <line>:<column>");
                expect_at = Some((line.parse().unwrap(), column.parse().unwrap()));
            }
            continue;
        }
        if line.is_empty() {
            continue;
        }
        if !sql.is_empty() {
            sql.push('\n');
        }
        match line.strip_suffix(';') {
            Some(last) => {
                sql.push_str(last);
                statements.push(Statement {
                    sql: std::mem::take(&mut sql),
                    skip_oracle: skip_oracle.take(),
                    known_bug: known_bug.take(),
                    expect_mentions: std::mem::take(&mut expect_mentions),
                    expect_at: expect_at.take(),
                });
            }
            None => sql.push_str(line),
        }
    }
    assert!(sql.is_empty(), "corpus file ends with an unterminated statement: {sql}");
    statements
}

fn first_word_is(sql: &str, words: &[&str]) -> bool {
    let first = sql.split_whitespace().next().unwrap_or_default().to_ascii_lowercase();
    words.contains(&first.as_str())
}

fn is_ordered(sql: &str) -> bool {
    sql.to_ascii_lowercase().contains("order by")
}

/// Rows in the order they are compared and printed:
/// as returned when the statement orders them, sorted otherwise.
fn comparable(sql: &str, mut rows: Vec<Vec<String>>) -> Vec<Vec<String>> {
    if !is_ordered(sql) {
        rows.sort();
    }
    rows
}

fn write_indented(out: &mut String, label: &str, text: &str) {
    let mut lines = text.lines();
    writeln!(out, "  {label}{}", lines.next().unwrap_or_default()).unwrap();
    for line in lines {
        writeln!(out, "    {line}").unwrap();
    }
}

/// What happened across one corpus file.
#[derive(Default)]
struct Tally {
    statements: usize,
    /// Statements the reference accepts. This is what we measure ourselves against.
    valid: usize,
    /// Valid statements that we accept too.
    accepted: usize,
    /// Valid statements that are `SELECT`s.
    selects: usize,
    /// Valid `SELECT`s that we accept as subscriptions.
    subscribable: usize,
    known_bugs: usize,
    disagreements: Vec<String>,
}

impl Tally {
    fn add(&mut self, other: &Tally) {
        self.statements += other.statements;
        self.valid += other.valid;
        self.accepted += other.accepted;
        self.selects += other.selects;
        self.subscribable += other.subscribable;
        self.known_bugs += other.known_bugs;
    }
}

/// Run one corpus file, returning the text of its snapshot and its tally.
fn run_corpus(name: &str, text: &str) -> (String, Tally) {
    let tables = fixture().into_iter().chain(fixture_in(text)).collect::<Vec<_>>();
    let ours = Ours::new(&tables);
    let reference = Reference::new(&tables);
    let mut tally = Tally::default();
    let mut out = String::new();

    for Statement {
        sql,
        skip_oracle,
        known_bug,
        ..
    } in parse_corpus(text)
    {
        tally.statements += 1;
        let is_dml = first_word_is(&sql, &["insert", "update", "delete"]);
        let is_select = first_word_is(&sql, &["select"]);

        let our_result = ours.run(&sql);
        // Keep the reference's writes only when we made the same ones.
        let ref_result = reference.run(&sql, our_result.is_ok());

        writeln!(out, "{};", on_one_line(&sql)).unwrap();
        match &our_result {
            Ok((head, rows)) => {
                let rows = comparable(&sql, rows.iter().map(|row| text_row(row)).collect());
                writeln!(out, "  ok, {} rows", rows.len()).unwrap();
                if !head.is_empty() {
                    writeln!(out, "  columns: {}", head.join(", ")).unwrap();
                }
                for row in &rows {
                    writeln!(out, "    {}", row.join(", ")).unwrap();
                }
            }
            Err(e) => write_indented(&mut out, "error: ", e),
        }

        let mut subscribable = false;
        if is_select {
            match ours.subscribe(&sql) {
                Ok(()) => {
                    subscribable = true;
                    writeln!(out, "  subscription: ok").unwrap();
                }
                Err(e) => write_indented(&mut out, "subscription: error: ", &e),
            }
        }

        match (&our_result, &ref_result) {
            (ours, Ok(_)) => {
                tally.valid += 1;
                tally.accepted += ours.is_ok() as usize;
                tally.selects += is_select as usize;
                tally.subscribable += subscribable as usize;
            }
            (_, Err(_)) => {}
        }
        // Do we and the reference agree? `None` when there is nothing to compare.
        let agreement = match (&our_result, &ref_result) {
            _ if skip_oracle.is_some() => None,
            (Ok((_, rows)), Ok(ref_rows)) => {
                let rows = comparable(&sql, rows.iter().map(|row| text_row(row)).collect());
                let ref_rows = comparable(&sql, ref_rows.clone());
                Some(rows == ref_rows && (!is_dml || same_state(&tables, &ours, &reference)))
            }
            // We wrote and the reference refused to, so the two no longer hold the same data.
            (Ok(_), Err(_)) if is_dml => Some(false),
            _ => None,
        };

        match (&ref_result, &skip_oracle) {
            (_, Some(reason)) => writeln!(out, "  reference: not compared ({reason})").unwrap(),
            (Ok(ref_rows), None) if our_result.is_err() => {
                writeln!(out, "  reference: ok, {} rows", ref_rows.len()).unwrap()
            }
            (Ok(_), None) if agreement == Some(true) => writeln!(out, "  reference: agrees").unwrap(),
            (Ok(ref_rows), None) => {
                writeln!(out, "  reference: DISAGREES, {} rows", ref_rows.len()).unwrap();
                for row in comparable(&sql, ref_rows.clone()) {
                    writeln!(out, "    {}", row.join(", ")).unwrap();
                }
            }
            (Err(e), None) if agreement == Some(false) => write_indented(&mut out, "reference: DISAGREES, error: ", e),
            (Err(e), None) => write_indented(&mut out, "reference: error: ", e),
        }

        match (agreement, &known_bug) {
            (Some(true), None) | (None, None) => {}
            (Some(false), Some(bug)) => {
                tally.known_bugs += 1;
                writeln!(out, "  known bug: {bug}").unwrap();
            }
            (Some(false), None) => tally.disagreements.push(format!("{name}: {sql}")),
            (_, Some(bug)) => tally.disagreements.push(format!(
                "{name}: marked `known-bug {bug}` but no longer disagrees: {sql}"
            )),
        }

        // Bring the reference back in step, so that one disagreement is not reported again by every later statement.
        // A DML statement that is not compared may also have been run by only one of the two.
        if is_dml && (agreement == Some(false) || skip_oracle.is_some()) {
            for table in &tables {
                let (_, rows) = ours.run(&format!("SELECT * FROM {}", table.name)).unwrap();
                reference.replace_rows(table.name, &rows);
            }
        }
        writeln!(out).unwrap();
    }
    (out, tally)
}

/// Do both databases hold the same rows in every table?
fn same_state(tables: &[FixtureTable], ours: &Ours, reference: &Reference) -> bool {
    tables
        .iter()
        .all(|t| comparable("", ours.table_rows(t.name)) == comparable("", reference.table_rows(t.name)))
}

fn percent(part: usize, whole: usize) -> String {
    match whole {
        0 => "-".to_owned(),
        _ => format!("({}%)", (part * 100 + whole / 2) / whole),
    }
}

const SUMMARY_HEAD: [&str; 5] = ["file", "SQLite runs", "we run", "we can subscribe to", "known bugs"];

/// One row of the summary. The numbers within a column are padded to `width` digits so that they line up.
fn summary_row(name: &str, tally: &Tally, width: usize) -> [String; 5] {
    [
        name.to_owned(),
        tally.valid.to_string(),
        format!("{:>width$} {:>6}", tally.accepted, percent(tally.accepted, tally.valid)),
        format!(
            "{:>width$} of {:>width$} {:>6}",
            tally.subscribable,
            tally.selects,
            percent(tally.subscribable, tally.selects)
        ),
        tally.known_bugs.to_string(),
    ]
}

/// Printed above the table, so that the snapshot can be read on its own.
const SUMMARY_LEGEND: &str = "\
How much SQL we support, measured against the statements in tests/sql_corpus/.

SQLite runs:          statements in the file that SQLite accepts. The rest are errors, or use syntax only we have.
we run:               how many of those we accept as ad-hoc SQL.
we can subscribe to:  how many of those that are SELECTs we accept as subscriptions.
known bugs:           statements where our result differs from SQLite's.

Wherever both run a statement their results are compared, and a difference that is not a known bug fails the test.
";

/// Run one corpus file and compare its outcome with its snapshot.
fn check_corpus(name: &str, text: &str) {
    let (out, tally) = run_corpus(name, text);
    assert!(
        tally.disagreements.is_empty(),
        "these statements disagree with the reference database, or are marked as a known bug and no longer do:\n{}",
        tally.disagreements.join("\n")
    );
    insta::assert_snapshot!(name, out);
}

/// One test for each corpus file, and one for the totals across all of them.
macro_rules! corpus_tests {
    ($($test:ident => $file:literal),* $(,)?) => {
        const CORPUS: &[(&str, &str)] = &[
            $(($file, include_str!(concat!("sql_corpus/", $file, ".sql")))),*
        ];

        $(
            #[test]
            fn $test() {
                check_corpus($file, include_str!(concat!("sql_corpus/", $file, ".sql")));
            }
        )*
    };
}

corpus_tests! {
    select => "01_select",
    filters => "02_where",
    expressions => "03_expressions",
    joins => "04_joins",
    aggregates => "05_aggregates",
    order_limit => "06_order_limit",
    subqueries_setops => "07_subqueries_setops",
    dml => "08_dml",
    errors => "09_errors",
    cookbook => "10_cookbook",
    sqllogictest => "11_sqllogictest",
    quoted_names => "12_quoted_names",
}

/// How complete our SQL support is, measured against the corpus.
/// These are the numbers to watch as SQL support grows.
#[test]
fn summary() {
    let mut total = Tally::default();
    let tallies = CORPUS
        .iter()
        .map(|(name, text)| (*name, run_corpus(name, text).1))
        .inspect(|(_, tally)| total.add(tally))
        .collect::<Vec<_>>();
    // No number in the table has more digits than the total number of statements.
    let width = total.statements.to_string().len();
    let mut rows = vec![SUMMARY_HEAD.map(str::to_owned)];
    rows.extend(tallies.iter().map(|(name, tally)| summary_row(name, tally, width)));
    rows.push(summary_row("total", &total, width));

    let widths: [usize; 5] = std::array::from_fn(|i| rows.iter().map(|row| row[i].len()).max().unwrap());
    let mut summary = format!("{SUMMARY_LEGEND}\n");
    for (n, row) in rows.iter().enumerate() {
        // The total is set apart from the files.
        if n + 1 == rows.len() {
            writeln!(summary).unwrap();
        }
        let line = row
            .iter()
            .zip(widths)
            .enumerate()
            .map(|(i, (cell, width))| match i {
                0 => format!("{cell:<width$}"),
                _ => format!("{cell:>width$}"),
            })
            .collect::<Vec<_>>()
            .join("  ");
        writeln!(summary, "{}", line.trim_end()).unwrap();
    }
    insta::assert_snapshot!("summary", summary);
}

/// The error message without any copy of the statement it is about, in lower case.
///
/// Some errors print the whole statement back, which would mention everything in it without identifying anything,
/// so only what a message says outside such a copy counts.
fn without_echo(error: &str, sql: &str) -> String {
    error.to_lowercase().replace(&sql.to_lowercase(), " ")
}

/// Does the message give a line, column or offset?
fn says_where(message: &str) -> bool {
    ["line", "column", "offset", "position"].iter().any(|word| {
        message.match_indices(word).any(|(at, _)| {
            message[at + word.len()..]
                .trim_start_matches([':', ' '])
                .starts_with(|c: char| c.is_ascii_digit())
        })
    })
}

/// The first number that follows `word` in `message`, as in `Line: 2` or `Column 13`.
fn number_after(message: &str, word: &str) -> Option<usize> {
    message.match_indices(word).find_map(|(at, _)| {
        let rest = message[at + word.len()..].trim_start_matches([':', ' ']);
        let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        rest[..digits].parse().ok()
    })
}

/// Does the lower case `message` contain `text`, ignoring case?
///
/// A word is only found whole, so that `p` is not found in `unsupported`, nor `id` in `identifier`.
/// An underscore ends a word, so that `identity` is found in `__identity__`.
fn mentions(message: &str, text: &str) -> bool {
    let text = text.to_lowercase();
    let is_word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    message.match_indices(&text).any(|(at, found)| {
        let joined_before = is_word(message[..at].chars().next_back()) && is_word(found.chars().next());
        let joined_after = is_word(message[at + found.len()..].chars().next()) && is_word(found.chars().next_back());
        !joined_before && !joined_after
    })
}

/// Printed above the list, so that the snapshot can be read on its own.
const ERROR_QUALITY_LEGEND: &str = "\
How helpful our error messages are, for the statements in tests/sql_corpus/09_errors.sql that we reject.
where: the message gives a line, column or offset in the statement.
       Where the file states the place (`expect-error-at`), the message must give that line and column.
cause: the message mentions what is wrong, as listed above the statement, other than by printing the statement back.
";

/// Statements in the list are cut off after this many characters.
const STATEMENT_WIDTH: usize = 70;

/// How many of our error messages say where the problem is, and what it is.
#[test]
fn error_quality() {
    let ours = Ours::new(&fixture());
    let (mut rejected, mut located, mut named) = (0, 0, 0);
    let mut list = String::new();
    for Statement {
        sql,
        expect_mentions,
        expect_at,
        ..
    } in parse_corpus(include_str!("sql_corpus/09_errors.sql"))
    {
        assert!(
            !expect_mentions.is_empty(),
            "no `expect-error-mentions` for the statement: {sql}"
        );
        let Err(error) = ours.run(&sql) else {
            continue;
        };
        let message = without_echo(&error, &sql);
        let has_position = match expect_at {
            Some((line, column)) => {
                number_after(&message, "line") == Some(line) && number_after(&message, "column") == Some(column)
            }
            None => says_where(&message),
        };
        let names_cause = expect_mentions.iter().all(|text| mentions(&message, text));
        rejected += 1;
        located += has_position as usize;
        named += names_cause as usize;

        let yes_no = |yes: bool| if yes { "yes" } else { "no" };
        let sql = on_one_line(&sql);
        let shown = match sql.char_indices().nth(STATEMENT_WIDTH) {
            Some((end, _)) => format!("{}...", &sql[..end]),
            None => sql,
        };
        writeln!(list, "{:>5}  {:>5}  {shown}", yes_no(has_position), yes_no(names_cause)).unwrap();
    }

    let mut report = format!("{ERROR_QUALITY_LEGEND}\n");
    writeln!(report, "we reject:       {rejected:>2}").unwrap();
    writeln!(
        report,
        "say where:       {located:>2}  {:>6}",
        percent(located, rejected)
    )
    .unwrap();
    writeln!(report, "name the cause:  {named:>2}  {:>6}", percent(named, rejected)).unwrap();
    writeln!(report, "\nwhere  cause  statement").unwrap();
    report.push_str(&list);
    insta::assert_snapshot!("error_quality", report);
}

/// A corpus file is only run if it is listed in `corpus_tests!`.
#[test]
fn every_corpus_file_is_listed() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/sql_corpus");
    let mut on_disk = fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "sql"))
        .map(|path| path.file_stem().unwrap().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    on_disk.sort();
    let listed = CORPUS.iter().map(|(name, _)| *name).collect::<Vec<_>>();
    assert_eq!(
        on_disk,
        listed,
        "the files in {} are not the files in `corpus_tests!`",
        dir.display()
    );
}
