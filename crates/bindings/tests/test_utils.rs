use spacetimedb::spacetimedb_lib::RawModuleDef;
use spacetimedb::test_utils::{TestAuth, TestQueryError};
use spacetimedb::{reducer, table, AnonymousViewContext, Query, ReducerContext, Table, Timestamp, ViewContext};

#[path = "fixtures/idc_receiver/mod.rs"]
mod receiver;

#[table(accessor = test_utils_user, public)]
#[derive(Debug, PartialEq, Eq)]
pub struct TestUtilsUser {
    #[primary_key]
    id: u64,
    name: String,
}

#[table(accessor = test_utils_score2)]
#[derive(Debug, PartialEq, Eq)]
pub struct TestUtilsScore2 {
    #[primary_key]
    id: u64,
}

#[table(accessor = test_utils_named, name = "test_utils_custom_name")]
#[derive(Debug, PartialEq, Eq)]
pub struct TestUtilsNamed {
    #[primary_key]
    id: u64,
}

#[table(accessor = test_utils_event, public, event)]
#[derive(Debug, PartialEq, Eq)]
pub struct TestUtilsEvent {
    #[primary_key]
    id: u64,
    #[index(btree)]
    message: String,
}

#[reducer]
pub fn add_test_utils_user(_ctx: &ReducerContext, id: u64, name: String) {
    let _ = (id, name);
}

#[table(accessor = test_utils_outbox, outbox(receiver::receive_ping))]
pub struct TestUtilsOutbox {
    #[primary_key]
    #[auto_inc]
    id: u64,
    audit: String,
    #[param(name = body)]
    payload: String,
    #[target]
    destination: receiver::Identity,
}

#[reducer(on_result(test_utils_outbox))]
pub fn on_test_utils_outbox_result(_ctx: &ReducerContext, _row: TestUtilsOutbox, _result: Result<(), String>) {}

#[table(accessor = test_utils_timer, scheduled(fire_test_utils_timer))]
pub struct TestUtilsTimer {
    #[primary_key]
    #[auto_inc]
    scheduled_id: u64,
    scheduled_at: spacetimedb::ScheduleAt,
    #[index(btree)]
    label: u64,
}

#[reducer]
pub fn fire_test_utils_timer(ctx: &ReducerContext, timer: TestUtilsTimer) {
    ctx.db.test_utils_timer().scheduled_id().delete(timer.scheduled_id);
}

#[spacetimedb::env]
pub struct TestUtilsEnv {
    pub FORK_VALUE: Option<String>,
}

fn query_test_utils_users_by_name(from: spacetimedb::QueryBuilder, name: &str) -> impl Query<TestUtilsUser> {
    from.test_utils_user()
        .r#where(|user| user.name.eq(name.to_owned()))
        .build()
}

fn test_utils_user_by_id_view(ctx: &AnonymousViewContext, id: u64) -> Option<TestUtilsUser> {
    ctx.db.test_utils_user().id().find(id)
}

fn test_utils_sender_view(ctx: &ViewContext) -> spacetimedb::Identity {
    ctx.sender()
}

// You can run these with `cargo test -p spacetimedb --features test-utils --test test_utils`

#[test]
fn module_def_includes_native_test_registrations() {
    let mut table_names = spacetimedb::test_utils::all_table_names();
    table_names.sort_unstable();
    assert!(table_names.contains(&"test_utils_user"));
    assert!(table_names.contains(&"test_utils_outbox"));

    let RawModuleDef::V10(module) = spacetimedb::test_utils::module_def() else {
        panic!("test utils should return a v10 raw module def");
    };

    let tables = module.tables().expect("tables section should be present");
    assert!(tables
        .iter()
        .any(|table| table.source_name.as_ref() == "test_utils_user"));
    assert!(tables
        .iter()
        .any(|table| table.source_name.as_ref() == "test_utils_event"));
    assert!(tables
        .iter()
        .any(|table| table.source_name.as_ref() == "test_utils_outbox"));

    let reducers = module.reducers().expect("reducers section should be present");
    assert!(reducers
        .iter()
        .any(|reducer| reducer.source_name.as_ref() == "add_test_utils_user"));
    assert!(reducers
        .iter()
        .any(|reducer| reducer.source_name.as_ref() == "on_test_utils_outbox_result"));

    let outboxes = module.outboxes().expect("outboxes section should be present");
    assert_eq!(outboxes.len(), 1);
    let outbox = &outboxes[0];
    assert_eq!(outbox.table_name.as_ref(), "test_utils_outbox");
    assert_eq!(outbox.remote_reducer.as_ref(), "wire_ping");
    assert_eq!(outbox.target_column, 3.into());
    assert_eq!(outbox.arg_columns, vec![2.into()]);
    assert_eq!(
        outbox.signature_hash,
        spacetimedb::spacetimedb_lib::Hash::from_hex(
            <receiver::receive_ping as spacetimedb::rt::RemoteReducer>::SIGNATURE_HASH
        )
        .unwrap()
    );
    assert_eq!(outbox.on_result_reducer.as_deref(), Some("on_test_utils_outbox_result"));
}

#[test]
fn test_datastore_initializes_from_native_test_registrations() {
    let datastore = spacetimedb::test_utils::TestDatastore::from_module_def(spacetimedb::test_utils::module_def())
        .expect("test datastore should initialize");

    assert!(datastore.table_id("test_utils_user").is_ok());
    assert!(datastore.table_id("test_utils_event").is_ok());
}

#[test]
fn test_context_supports_basic_table_insert_and_iter() {
    let ctx = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");
    let table = ctx.db.test_utils_user();

    let row = TestUtilsUser {
        id: 1,
        name: "Ada".to_owned(),
    };

    assert_eq!(table.count(), 0);
    assert_eq!(
        table.insert(row),
        TestUtilsUser {
            id: 1,
            name: "Ada".to_owned(),
        }
    );
    assert_eq!(table.count(), 1);
    assert_eq!(
        table.iter().collect::<Vec<_>>(),
        vec![TestUtilsUser {
            id: 1,
            name: "Ada".to_owned(),
        }]
    );
}

#[test]
fn fork_copies_rows_indexes_and_sequence_progress() {
    let source = spacetimedb::test_utils::TestContext::new().unwrap();
    let insert_timer = |test: &spacetimedb::test_utils::TestContext, label| {
        test.db.test_utils_timer().insert(TestUtilsTimer {
            scheduled_id: 0,
            scheduled_at: spacetimedb::ScheduleAt::Time(Timestamp::UNIX_EPOCH),
            label,
        })
    };
    let scheduled = insert_timer(&source, 23);
    let deleted = insert_timer(&source, 24);
    assert!(source.db.test_utils_timer().scheduled_id().delete(deleted.scheduled_id));
    let large_text = "large row value".repeat(1024);
    source.db.test_utils_user().insert(TestUtilsUser {
        id: 9,
        name: large_text.clone(),
    });

    let fork = source.fork().unwrap();
    let sibling = source.fork().unwrap();
    assert!(source.db.test_utils_user().id().delete(9));
    assert_eq!(fork.db.test_utils_user().id().find(9).unwrap().name, large_text);

    let timer = fork.db.test_utils_timer().label().filter(23u64..25).next().unwrap();
    assert_eq!(timer.scheduled_id, scheduled.scheduled_id);
    fork.with_reducer_tx::<_, ()>(TestAuth::internal(), |ctx| {
        fire_test_utils_timer(ctx, timer);
        Ok(())
    })
    .unwrap();
    assert_eq!(fork.db.test_utils_timer().label().filter(23u64).count(), 0);
    assert_eq!(sibling.db.test_utils_timer().label().filter(23u64).count(), 1);
    assert_eq!(source.db.test_utils_timer().label().filter(23u64).count(), 1);

    let fork_id = insert_timer(&fork, 25).scheduled_id;
    assert!(fork_id > deleted.scheduled_id);
    assert!(insert_timer(&fork, 26).scheduled_id > fork_id);
    assert_eq!(insert_timer(&source, 27).scheduled_id, fork_id);
    assert_eq!(insert_timer(&sibling, 28).scheduled_id, fork_id);
    assert_eq!(
        fork.db.test_utils_timer().scheduled_id().find(fork_id).unwrap().label,
        25
    );
    assert_eq!(
        source.db.test_utils_timer().scheduled_id().find(fork_id).unwrap().label,
        27
    );
}

#[test]
fn template_forks_isolate_rows_clock_and_environment_across_threads() {
    let mut source = spacetimedb::test_utils::TestContext::new().unwrap();
    source.identity = spacetimedb::Identity::from_byte_array([7; 32]);
    let timestamp = Timestamp::from_micros_since_unix_epoch(42);
    source.clock.set(timestamp);
    source.set_env("FORK_VALUE", "original").unwrap();
    let template = source.template().unwrap();
    source.db.test_utils_user().insert(TestUtilsUser {
        id: 1,
        name: "source only".into(),
    });
    source.clock.set(Timestamp::UNIX_EPOCH);
    source.set_env("FORK_VALUE", "source").unwrap();

    std::thread::scope(|scope| {
        for value in ["first", "second"] {
            let template = &template;
            scope.spawn(move || {
                let fork = template.fork().unwrap();
                let view = fork.anonymous_view_context();
                let users = fork.db.test_utils_user();
                assert_eq!(users.count(), 0);
                users.insert(TestUtilsUser {
                    id: 1,
                    name: value.into(),
                });
                assert_eq!(users.count(), 1);
                assert_eq!(view.env.FORK_VALUE().as_deref(), Some("original"));
                assert_eq!(fork.clock.now(), timestamp);
                fork.set_env("FORK_VALUE", value).unwrap();
                assert_eq!(view.env.FORK_VALUE().as_deref(), Some(value));
                fork.with_reducer_tx::<_, ()>(TestAuth::internal(), |ctx| {
                    assert_eq!(ctx.sender(), spacetimedb::Identity::from_byte_array([7; 32]));
                    assert_eq!(ctx.timestamp, timestamp);
                    Ok(())
                })
                .unwrap();
                fork.clock.set(Timestamp::UNIX_EPOCH);
            });
        }
    });
    assert_eq!(source.clock.now(), Timestamp::UNIX_EPOCH);
    assert_eq!(
        source.anonymous_view_context().env.FORK_VALUE().as_deref(),
        Some("source")
    );
    let fork = template.fork().unwrap();
    assert_eq!(fork.clock.now(), timestamp);
    assert_eq!(fork.db.test_utils_user().count(), 0);
}

#[cfg(feature = "rand08")]
#[test]
fn fork_resumes_current_rng_position_independently() {
    let source = spacetimedb::test_utils::TestContext::new().unwrap();
    let draw = |test: &spacetimedb::test_utils::TestContext| {
        test.with_reducer_tx::<u64, ()>(TestAuth::internal(), |ctx| Ok(ctx.random()))
            .unwrap()
    };
    source.rng.set_seed(117);
    let first = draw(&source);
    let fork = source.fork().unwrap();
    let sibling = source.fork().unwrap();
    let next = draw(&source);
    assert_ne!(next, first);
    assert_eq!(draw(&fork), next);
    fork.rng.clear_seed();
    draw(&fork);
    assert_eq!(source.rng.seed(), Some(117));
    assert_eq!(draw(&sibling), next);
    assert_eq!(draw(&sibling), draw(&source));
}

#[test]
fn fork_refuses_an_open_mutable_transaction() {
    let test = spacetimedb::test_utils::TestContext::new().unwrap();
    test.with_reducer_tx::<_, ()>(TestAuth::internal(), |_| {
        assert!(test.fork().is_err());
        Ok(())
    })
    .unwrap();
    assert!(test.fork().is_ok());
}

#[cfg(feature = "unstable")]
#[test]
fn procedure_after_commit_hooks_run_against_the_fork() {
    let source = spacetimedb::test_utils::TestContext::new().unwrap();
    let fork = source.fork().unwrap();
    let hooks = spacetimedb::test_utils::ProcedureTestHooks::new().after_tx_commit(|test| {
        assert_eq!(test.db.test_utils_user().count(), 1);
        test.db.test_utils_user().insert(TestUtilsUser {
            id: 2,
            name: "after commit".into(),
        });
        Ok(())
    });
    fork.procedure_context_builder(TestAuth::internal())
        .hooks(hooks)
        .build()
        .try_with_tx::<_, ()>(|tx| {
            tx.db.test_utils_user().insert(TestUtilsUser {
                id: 1,
                name: "committed".into(),
            });
            Ok(())
        })
        .unwrap();
    assert_eq!(fork.db.test_utils_user().count(), 2);
    assert_eq!(source.db.test_utils_user().count(), 0);
}

#[test]
fn test_context_run_query_returns_typed_rows() {
    let test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");
    test.db.test_utils_user().insert(TestUtilsUser {
        id: 1,
        name: "Ada".to_owned(),
    });
    test.db.test_utils_user().insert(TestUtilsUser {
        id: 2,
        name: "Grace".to_owned(),
    });

    let rows: Vec<TestUtilsUser> = test
        .run_query(spacetimedb::QueryBuilder {}.test_utils_user().build())
        .expect("query should execute");

    assert_eq!(
        rows,
        vec![
            TestUtilsUser {
                id: 1,
                name: "Ada".to_owned(),
            },
            TestUtilsUser {
                id: 2,
                name: "Grace".to_owned(),
            },
        ]
    );
}

#[test]
fn test_context_run_query_supports_query_returning_view_pattern() {
    let test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");
    test.db.test_utils_user().insert(TestUtilsUser {
        id: 1,
        name: "Ada".to_owned(),
    });
    test.db.test_utils_user().insert(TestUtilsUser {
        id: 2,
        name: "Grace".to_owned(),
    });

    let query = query_test_utils_users_by_name(spacetimedb::QueryBuilder {}, "Ada");
    let rows: Vec<TestUtilsUser> = test.run_query(query).expect("query should execute");

    assert_eq!(
        rows,
        vec![TestUtilsUser {
            id: 1,
            name: "Ada".to_owned(),
        }]
    );
}

#[test]
fn test_context_run_query_decode_mismatch_returns_error() {
    #[derive(Debug, spacetimedb::SpacetimeType)]
    struct WrongRow {
        id: u64,
        name: u64,
    }

    let test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");
    test.db.test_utils_user().insert(TestUtilsUser {
        id: 1,
        name: "Ada".to_owned(),
    });

    let query = spacetimedb::RawQuery::<WrongRow>::new(r#"SELECT * FROM "test_utils_user""#.to_owned());
    let err = test.run_query(query).unwrap_err();

    assert!(matches!(err, TestQueryError::Decode(_)));
}

#[test]
fn test_context_run_query_sees_reducer_committed_state() {
    let test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");
    test.with_reducer_tx::<_, ()>(TestAuth::internal(), |ctx| {
        ctx.db.test_utils_user().insert(TestUtilsUser {
            id: 3,
            name: "Reducer committed".to_owned(),
        });
        Ok(())
    })
    .expect("transaction should commit");

    let rows: Vec<TestUtilsUser> = test
        .run_query(spacetimedb::QueryBuilder {}.test_utils_user().build())
        .expect("query should execute");

    assert_eq!(
        rows,
        vec![TestUtilsUser {
            id: 3,
            name: "Reducer committed".to_owned(),
        }]
    );
}

#[test]
fn test_context_anonymous_view_context_uses_test_backed_db() {
    let test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");
    test.db.test_utils_user().insert(TestUtilsUser {
        id: 4,
        name: "View row".to_owned(),
    });

    let ctx = test.anonymous_view_context();
    assert_eq!(
        test_utils_user_by_id_view(&ctx, 4),
        Some(TestUtilsUser {
            id: 4,
            name: "View row".to_owned(),
        })
    );
}

#[test]
fn test_context_view_context_derives_sender_from_auth() {
    let test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");
    let payload = r#"{"iss":"view-issuer","sub":"view-subject"}"#;
    let expected_sender = spacetimedb::Identity::from_claims("view-issuer", "view-subject");
    let connection_id = spacetimedb::ConnectionId::from_u128(8);

    let ctx = test.view_context(
        TestAuth::from_jwt_payload(payload, connection_id).expect("JWT payload should be valid for tests"),
    );

    assert_eq!(test_utils_sender_view(&ctx), expected_sender);
}

#[test]
fn with_reducer_tx_uses_test_clock_and_internal_auth() {
    let mut test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");
    test.identity = spacetimedb::Identity::from_claims("module-issuer", "module-subject");
    let timestamp = Timestamp::from_micros_since_unix_epoch(42);
    test.clock.set(timestamp);

    test.with_reducer_tx::<_, ()>(TestAuth::internal(), |ctx| {
        assert_eq!(ctx.timestamp, timestamp);
        assert_eq!(ctx.database_identity(), test.identity);
        assert_eq!(ctx.sender(), test.identity);
        assert_eq!(ctx.connection_id(), None);
        assert!(ctx.sender_auth().is_internal());
        Ok(())
    })
    .expect("transaction should commit");
}

#[test]
fn with_reducer_tx_derives_sender_from_jwt_auth() {
    let test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");
    let payload = r#"{"iss":"issuer","sub":"subject"}"#;
    let expected_sender = spacetimedb::Identity::from_claims("issuer", "subject");
    let connection_id = spacetimedb::ConnectionId::from_u128(7);

    test.with_reducer_tx::<_, ()>(
        TestAuth::from_jwt_payload(payload, connection_id).expect("JWT payload should be valid for tests"),
        |ctx| {
            assert_eq!(ctx.sender(), expected_sender);
            assert_eq!(ctx.database_identity(), test.identity);
            assert_eq!(ctx.connection_id(), Some(connection_id));
            assert!(!ctx.sender_auth().is_internal());
            assert_eq!(ctx.sender_auth().jwt().unwrap().identity(), expected_sender);
            Ok(())
        },
    )
    .expect("transaction should commit");
}

#[test]
fn test_auth_rejects_invalid_jwt_payload() {
    let connection_id = spacetimedb::ConnectionId::from_u128(7);

    assert!(TestAuth::from_jwt_payload(r#"{"iss":"issuer","sub":"subject"}"#, connection_id).is_ok());
    assert!(TestAuth::from_jwt_payload(r#"{"sub":"subject"}"#, connection_id).is_err());
    assert!(TestAuth::from_jwt_payload(r#"{"iss":"","sub":"subject","iat":0}"#, connection_id).is_err());

    let mismatched_identity = spacetimedb::Identity::ONE;
    let payload = format!(r#"{{"hex_identity":"{mismatched_identity}","iss":"issuer","sub":"subject","iat":0}}"#);
    assert!(TestAuth::from_jwt_payload(payload, connection_id).is_err());
}

#[cfg(feature = "rand08")]
#[test]
fn with_reducer_tx_draws_distinct_seeds_from_test_rng() {
    let test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");
    test.rng.set_seed(123);

    let first = test
        .with_reducer_tx::<_, ()>(TestAuth::internal(), |ctx| {
            Ok((ctx.random::<u64>(), ctx.random::<u64>()))
        })
        .expect("transaction should commit");
    let second = test
        .with_reducer_tx::<_, ()>(TestAuth::internal(), |ctx| {
            Ok((ctx.random::<u64>(), ctx.random::<u64>()))
        })
        .expect("transaction should commit");

    assert_ne!(first, second);

    test.rng.set_seed(123);
    let replayed_first = test
        .with_reducer_tx::<_, ()>(TestAuth::internal(), |ctx| {
            Ok((ctx.random::<u64>(), ctx.random::<u64>()))
        })
        .expect("transaction should commit");

    assert_eq!(first, replayed_first);
}

#[cfg(feature = "rand08")]
#[test]
fn with_reducer_tx_rng_defaults_to_root_seed_zero() {
    let first_test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");
    let first = first_test
        .with_reducer_tx::<_, ()>(TestAuth::internal(), |ctx| {
            Ok((ctx.random::<u64>(), ctx.random::<u64>()))
        })
        .expect("transaction should commit");
    let second = first_test
        .with_reducer_tx::<_, ()>(TestAuth::internal(), |ctx| {
            Ok((ctx.random::<u64>(), ctx.random::<u64>()))
        })
        .expect("transaction should commit");

    assert_ne!(first, second);

    let second_test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");
    let replayed_first = second_test
        .with_reducer_tx::<_, ()>(TestAuth::internal(), |ctx| {
            Ok((ctx.random::<u64>(), ctx.random::<u64>()))
        })
        .expect("transaction should commit");

    assert_eq!(first, replayed_first);

    first_test.rng.set_seed(789);
    let seeded = first_test
        .with_reducer_tx::<_, ()>(TestAuth::internal(), |ctx| {
            Ok((ctx.random::<u64>(), ctx.random::<u64>()))
        })
        .expect("transaction should commit");
    first_test.rng.clear_seed();
    let default_seeded = first_test
        .with_reducer_tx::<_, ()>(TestAuth::internal(), |ctx| {
            Ok((ctx.random::<u64>(), ctx.random::<u64>()))
        })
        .expect("transaction should commit");

    assert_ne!(seeded, default_seeded);
    assert_eq!(first, default_seeded);
}

#[test]
fn with_reducer_tx_uses_test_backed_db() {
    let test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");
    test.with_reducer_tx::<_, ()>(TestAuth::internal(), |ctx| {
        ctx.db.test_utils_user().insert(TestUtilsUser {
            id: 10,
            name: "Grace".to_owned(),
        });
        Ok(())
    })
    .expect("transaction should commit");

    assert_eq!(test.db.test_utils_user().count(), 1);
    assert_eq!(
        test.db.test_utils_user().iter().collect::<Vec<_>>(),
        vec![TestUtilsUser {
            id: 10,
            name: "Grace".to_owned(),
        }]
    );
}

#[test]
fn with_reducer_tx_commits_on_ok() {
    let test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");

    test.with_reducer_tx::<_, ()>(TestAuth::internal(), |ctx| {
        ctx.db.test_utils_user().insert(TestUtilsUser {
            id: 12,
            name: "Committed".to_owned(),
        });
        assert_eq!(ctx.db.test_utils_user().count(), 1);
        Ok(())
    })
    .expect("transaction should commit");

    assert_eq!(
        test.db.test_utils_user().iter().collect::<Vec<_>>(),
        vec![TestUtilsUser {
            id: 12,
            name: "Committed".to_owned(),
        }]
    );
}

#[test]
fn with_reducer_tx_rolls_back_on_err() {
    let test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");

    let res: Result<(), &'static str> = test.with_reducer_tx(TestAuth::internal(), |ctx| {
        ctx.db.test_utils_user().insert(TestUtilsUser {
            id: 13,
            name: "Rolled back".to_owned(),
        });
        assert_eq!(ctx.db.test_utils_user().count(), 1);
        Err("rollback")
    });

    assert_eq!(res, Err("rollback"));
    assert_eq!(test.db.test_utils_user().count(), 0);
}

#[test]
fn with_reducer_tx_rolls_back_on_panic() {
    let test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");

    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _: Result<(), ()> = test.with_reducer_tx(TestAuth::internal(), |ctx| {
            ctx.db.test_utils_user().insert(TestUtilsUser {
                id: 14,
                name: "Panicked".to_owned(),
            });
            assert_eq!(ctx.db.test_utils_user().count(), 1);
            panic!("force rollback");
        });
    }));

    assert!(panic.is_err());
    assert_eq!(test.db.test_utils_user().count(), 0);
}

#[test]
fn with_reducer_tx_event_table_rows_are_transaction_scoped() {
    let test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");

    test.with_reducer_tx::<_, ()>(TestAuth::internal(), |ctx| {
        ctx.db.test_utils_event().insert(TestUtilsEvent {
            id: 1,
            message: "event".to_owned(),
        });

        assert_eq!(ctx.db.test_utils_event().count(), 1);
        assert_eq!(
            ctx.db.test_utils_event().iter().collect::<Vec<_>>(),
            vec![TestUtilsEvent {
                id: 1,
                message: "event".to_owned(),
            }]
        );
        assert_eq!(
            ctx.db.test_utils_event().id().find(1),
            Some(TestUtilsEvent {
                id: 1,
                message: "event".to_owned(),
            })
        );
        assert_eq!(
            ctx.db.test_utils_event().message().filter("event").collect::<Vec<_>>(),
            vec![TestUtilsEvent {
                id: 1,
                message: "event".to_owned(),
            }]
        );
        Ok(())
    })
    .expect("transaction should commit");

    let table_id = test.datastore().table_id("test_utils_event").unwrap();
    assert_eq!(test.datastore().table_row_count(table_id).unwrap(), 0);
    assert!(test.datastore().table_rows(table_id).unwrap().is_empty());
}

#[test]
fn with_reducer_tx_event_table_rows_are_isolated_between_transactions() {
    let test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");

    test.with_reducer_tx::<_, ()>(TestAuth::internal(), |ctx| {
        ctx.db.test_utils_event().insert(TestUtilsEvent {
            id: 1,
            message: "first".to_owned(),
        });
        assert_eq!(
            ctx.db.test_utils_event().iter().collect::<Vec<_>>(),
            vec![TestUtilsEvent {
                id: 1,
                message: "first".to_owned(),
            }]
        );
        Ok(())
    })
    .expect("first transaction should commit");

    test.with_reducer_tx::<_, ()>(TestAuth::internal(), |ctx| {
        assert_eq!(ctx.db.test_utils_event().count(), 0);
        ctx.db.test_utils_event().insert(TestUtilsEvent {
            id: 2,
            message: "second".to_owned(),
        });
        assert_eq!(
            ctx.db.test_utils_event().iter().collect::<Vec<_>>(),
            vec![TestUtilsEvent {
                id: 2,
                message: "second".to_owned(),
            }]
        );
        Ok(())
    })
    .expect("second transaction should commit");
}

#[test]
fn with_reducer_tx_event_table_constraints_are_transaction_scoped() {
    let test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");

    test.with_reducer_tx::<_, ()>(TestAuth::internal(), |ctx| {
        ctx.db.test_utils_event().insert(TestUtilsEvent {
            id: 1,
            message: "first".to_owned(),
        });
        assert!(ctx
            .db
            .test_utils_event()
            .try_insert(TestUtilsEvent {
                id: 1,
                message: "duplicate".to_owned(),
            })
            .is_err());
        Ok(())
    })
    .expect("first transaction should commit");

    test.with_reducer_tx::<_, ()>(TestAuth::internal(), |ctx| {
        ctx.db.test_utils_event().insert(TestUtilsEvent {
            id: 1,
            message: "second".to_owned(),
        });
        assert_eq!(
            ctx.db.test_utils_event().id().find(1),
            Some(TestUtilsEvent {
                id: 1,
                message: "second".to_owned(),
            })
        );
        Ok(())
    })
    .expect("second transaction should commit");
}

#[test]
fn event_table_access_outside_reducer_transaction_panics() {
    let test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");

    let insert = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        test.db.test_utils_event().insert(TestUtilsEvent {
            id: 1,
            message: "outside".to_owned(),
        });
    }));
    assert!(insert.is_err());

    let count = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        test.db.test_utils_event().count();
    }));
    assert!(count.is_err());

    let iter = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = test.db.test_utils_event().iter().collect::<Vec<_>>();
    }));
    assert!(iter.is_err());
}

#[test]
fn test_context_supports_unique_index_find_update_and_delete() {
    let test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");

    test.db.test_utils_user().insert(TestUtilsUser {
        id: 11,
        name: "Alice".to_owned(),
    });

    assert_eq!(
        test.db.test_utils_user().id().find(11),
        Some(TestUtilsUser {
            id: 11,
            name: "Alice".to_owned(),
        })
    );

    assert_eq!(
        test.db.test_utils_user().id().update(TestUtilsUser {
            id: 11,
            name: "Alice2".to_owned(),
        }),
        TestUtilsUser {
            id: 11,
            name: "Alice2".to_owned(),
        }
    );

    assert_eq!(
        test.db.test_utils_user().iter().collect::<Vec<_>>(),
        vec![TestUtilsUser {
            id: 11,
            name: "Alice2".to_owned(),
        }]
    );

    assert!(test.db.test_utils_user().id().delete(11));
    assert_eq!(test.db.test_utils_user().count(), 0);
}

#[cfg(feature = "unstable")]
#[test]
fn procedure_context_try_with_tx_commits() {
    let test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");
    let mut procedure = test.procedure_context(TestAuth::internal());

    procedure
        .try_with_tx::<_, ()>(|tx| {
            tx.db.test_utils_user().insert(TestUtilsUser {
                id: 21,
                name: "Committed".to_owned(),
            });
            assert_eq!(tx.db.test_utils_user().count(), 1);
            Ok(())
        })
        .expect("transaction should commit");

    assert_eq!(
        test.db.test_utils_user().iter().collect::<Vec<_>>(),
        vec![TestUtilsUser {
            id: 21,
            name: "Committed".to_owned(),
        }]
    );
}

#[cfg(feature = "unstable")]
#[test]
fn procedure_context_try_with_tx_rolls_back_on_err() {
    let test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");
    let mut procedure = test.procedure_context(TestAuth::internal());

    let res: Result<(), &'static str> = procedure.try_with_tx(|tx| {
        tx.db.test_utils_user().insert(TestUtilsUser {
            id: 22,
            name: "Rolled back".to_owned(),
        });
        assert_eq!(tx.db.test_utils_user().count(), 1);
        Err("rollback")
    });

    assert_eq!(res, Err("rollback"));
    assert_eq!(test.db.test_utils_user().count(), 0);
}

#[cfg(feature = "unstable")]
#[test]
fn procedure_context_transactions_can_be_interleaved() {
    let test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");
    let mut procedure = test.procedure_context(TestAuth::internal());

    procedure
        .try_with_tx::<_, ()>(|tx| {
            tx.db.test_utils_user().insert(TestUtilsUser {
                id: 23,
                name: "First tx".to_owned(),
            });
            Ok(())
        })
        .expect("first transaction should commit");

    test.db.test_utils_user().insert(TestUtilsUser {
        id: 24,
        name: "Between txs".to_owned(),
    });

    procedure
        .try_with_tx::<_, ()>(|tx| {
            assert_eq!(tx.db.test_utils_user().count(), 2);
            tx.db.test_utils_user().id().update(TestUtilsUser {
                id: 23,
                name: "Second tx".to_owned(),
            });
            Ok(())
        })
        .expect("second transaction should commit");

    let mut rows = test.db.test_utils_user().iter().collect::<Vec<_>>();
    rows.sort_by_key(|row| row.id);
    assert_eq!(
        rows,
        vec![
            TestUtilsUser {
                id: 23,
                name: "Second tx".to_owned(),
            },
            TestUtilsUser {
                id: 24,
                name: "Between txs".to_owned(),
            },
        ]
    );
}

#[cfg(all(feature = "unstable", feature = "rand08"))]
#[test]
fn procedure_context_transactions_draw_distinct_child_rng_seeds() {
    let test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");
    test.rng.set_seed(123);
    let mut procedure = test.procedure_context(TestAuth::internal());

    let first = procedure
        .try_with_tx::<_, ()>(|tx| Ok((tx.random::<u64>(), tx.random::<u64>())))
        .expect("first transaction should commit");
    let second = procedure
        .try_with_tx::<_, ()>(|tx| Ok((tx.random::<u64>(), tx.random::<u64>())))
        .expect("second transaction should commit");

    assert_ne!(first, second);

    test.rng.set_seed(123);
    let mut replayed_procedure = test.procedure_context(TestAuth::internal());
    let replayed_first = replayed_procedure
        .try_with_tx::<_, ()>(|tx| Ok((tx.random::<u64>(), tx.random::<u64>())))
        .expect("replayed first transaction should commit");

    assert_eq!(first, replayed_first);
}

#[cfg(feature = "unstable")]
#[test]
fn procedure_context_after_tx_commit_hook_can_interleave_reducer() {
    fn procedure_with_two_transactions(ctx: &mut spacetimedb::ProcedureContext) -> Result<(), ()> {
        ctx.try_with_tx::<_, ()>(|tx| {
            tx.db.test_utils_user().insert(TestUtilsUser {
                id: 25,
                name: "First procedure tx".to_owned(),
            });
            Ok(())
        })?;

        ctx.try_with_tx::<_, ()>(|tx| {
            assert_eq!(tx.db.test_utils_user().count(), 2);
            tx.db.test_utils_user().id().update(TestUtilsUser {
                id: 25,
                name: "Second procedure tx".to_owned(),
            });
            Ok(())
        })?;

        Ok(())
    }

    let test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");
    let ran = std::rc::Rc::new(std::cell::Cell::new(false));
    let hooks = spacetimedb::test_utils::ProcedureTestHooks::new().after_tx_commit({
        let ran = ran.clone();
        move |hook_ctx| {
            if ran.replace(true) {
                return Ok(());
            }

            hook_ctx
                .with_reducer_tx(TestAuth::internal(), |ctx| {
                    ctx.db.test_utils_user().insert(TestUtilsUser {
                        id: 26,
                        name: "Interleaved reducer".to_owned(),
                    });
                    Ok::<_, ()>(())
                })
                .expect("interleaved reducer should commit");
            Ok(())
        }
    });
    let mut procedure = test
        .procedure_context_builder(TestAuth::internal())
        .hooks(hooks)
        .build();

    procedure_with_two_transactions(&mut procedure).expect("procedure should succeed");

    let mut rows = test.db.test_utils_user().iter().collect::<Vec<_>>();
    rows.sort_by_key(|row| row.id);
    assert_eq!(
        rows,
        vec![
            TestUtilsUser {
                id: 25,
                name: "Second procedure tx".to_owned(),
            },
            TestUtilsUser {
                id: 26,
                name: "Interleaved reducer".to_owned(),
            },
        ]
    );
}

#[cfg(feature = "unstable")]
#[test]
fn ai_calls_go_through_the_test_http_responder() {
    use spacetimedb::ai::{ChatMessage, ChatRequest};
    use spacetimedb::http::{Body, Response};

    let test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");
    let chat = |status: u16, reply: &'static str| {
        let procedure = test
            .procedure_context_builder(TestAuth::internal())
            .http(move |_test, request| {
                assert_eq!(request.uri(), "https://ai.spacetime.internal/v1/chat/completions");
                Ok(Response::builder().status(status).body(Body::from(reply)).unwrap())
            })
            .build();
        procedure.ai.chat(&ChatRequest {
            model: "test/model".into(),
            messages: vec![ChatMessage::user("hello")],
            ..Default::default()
        })
    };

    let reply = chat(200, r#"{"choices":[{"message":{"content":"hi"}}]}"#).unwrap();
    assert_eq!(reply.text.as_deref(), Some("hi"));
    assert_eq!(chat(200, "{}").unwrap_err().code, "upstream_error");
    let refused = chat(
        402,
        r#"{"error":{"code":"insufficient_quota","message":"over the cap"}}"#,
    )
    .unwrap_err();
    assert_eq!(refused.to_string(), "insufficient_quota: over the cap");
    assert_eq!(chat(502, "<html>").unwrap_err().code, "upstream_error");
}

#[cfg(feature = "unstable")]
#[test]
fn ai_calls_with_your_own_key_go_to_openrouter() {
    use spacetimedb::ai::{ChatMessage, ChatRequest};
    use spacetimedb::http::{Body, Response, Timeout};

    let test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");
    let chat = |key: &str, status: u16, reply: &str| {
        let reply = reply.to_owned();
        let procedure = test
            .procedure_context_builder(TestAuth::internal())
            .http(move |_test, request| {
                assert_eq!(request.uri(), "https://openrouter.ai/api/v1/chat/completions");
                assert_eq!(request.headers()["authorization"], "Bearer my-key");
                assert_eq!(request.headers()["content-type"], "application/json");
                assert!(request.extensions().get::<Timeout>().is_some());
                Ok(Response::builder()
                    .status(status)
                    .body(Body::from(reply.clone()))
                    .unwrap())
            })
            .build();
        procedure.ai.openrouter(key).chat(&ChatRequest {
            model: "test/model".into(),
            messages: vec![ChatMessage::user("hello")],
            ..Default::default()
        })
    };

    let reply = chat("my-key", 200, r#"{"choices":[{"message":{"content":"hi"}}]}"#).unwrap();
    assert_eq!(reply.text.as_deref(), Some("hi"));
    let oversized = " ".repeat(8 * 1024 * 1024) + r#"{"choices":[{"message":{"content":"hi"}}]}"#;
    assert_eq!(chat("my-key", 200, &oversized).unwrap_err().code, "upstream_error");
    let refused = chat("my-key", 401, r#"{"error":{"code":401,"message":"no"}}"#).unwrap_err();
    assert_eq!(refused.to_string(), "invalid_key: OpenRouter: no");
    let failed_after_start = chat("my-key", 200, r#"{"error":{"code":429,"message":"slow down"}}"#).unwrap_err();
    assert_eq!(failed_after_start.code, "rate_limit_exceeded");
    assert_eq!(chat("my-key", 504, "<html>").unwrap_err().code, "timeout");
    assert_eq!(chat("bad\nkey", 200, "{}").unwrap_err().code, "invalid_request");
}

#[cfg(feature = "unstable")]
#[test]
fn procedure_context_uses_test_http_responder() {
    let test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");
    let seen_request = std::rc::Rc::new(std::cell::RefCell::new(None));

    let procedure = test
        .procedure_context_builder(TestAuth::internal())
        .http({
            let seen_request = seen_request.clone();
            move |_test, request| {
                seen_request.replace(Some((request.method().as_str().to_owned(), request.uri().to_string())));
                Ok(spacetimedb::http::Response::builder()
                    .status(201)
                    .header("x-test", "yes")
                    .body(spacetimedb::http::Body::from("created"))
                    .expect("test response should be valid"))
            }
        })
        .build();
    let response = procedure
        .http
        .get("https://example.invalid/create")
        .expect("test HTTP responder should return a response");

    assert_eq!(response.status(), 201);
    assert_eq!(response.headers().get("x-test").unwrap(), "yes");
    assert_eq!(response.into_body().into_string().unwrap(), "created");
    assert_eq!(
        seen_request.borrow().as_ref(),
        Some(&("GET".to_owned(), "https://example.invalid/create".to_owned()))
    );

    let request = spacetimedb::http::Request::get("https://example.invalid/create")
        .body("")
        .unwrap();
    let response = procedure.http.send_streaming(request).unwrap();
    assert_eq!(response.status(), 201);
    let mut body = response.into_body();
    assert_eq!(body.next().unwrap().unwrap(), "created");
    assert!(body.next().is_none());
}

#[cfg(feature = "unstable")]
#[test]
fn procedure_context_http_responder_can_interleave_reducer() {
    let test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");

    let procedure = test
        .procedure_context_builder(TestAuth::internal())
        .http(|test, _request| {
            test.with_reducer_tx(TestAuth::internal(), |ctx| {
                ctx.db.test_utils_user().insert(TestUtilsUser {
                    id: 27,
                    name: "HTTP interleaved reducer".to_owned(),
                });
                Ok::<_, ()>(())
            })
            .expect("interleaved reducer should commit");

            Ok(spacetimedb::http::Response::builder()
                .status(200)
                .body(spacetimedb::http::Body::empty())
                .expect("test response should be valid"))
        })
        .build();
    procedure
        .http
        .get("https://example.invalid/interleave")
        .expect("test HTTP responder should return a response");

    assert_eq!(
        test.db.test_utils_user().iter().collect::<Vec<_>>(),
        vec![TestUtilsUser {
            id: 27,
            name: "HTTP interleaved reducer".to_owned(),
        }]
    );
}

#[cfg(feature = "unstable")]
#[test]
fn procedure_context_sleep_advances_test_clock() {
    let test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");
    let start = Timestamp::from_micros_since_unix_epoch(100);
    let wake_time = Timestamp::from_micros_since_unix_epoch(500);
    test.clock.set(start);
    let mut procedure = test.procedure_context(TestAuth::internal());

    procedure.sleep_until(wake_time);

    assert_eq!(procedure.timestamp, wake_time);
    assert_eq!(test.clock.now(), wake_time);
}

#[cfg(feature = "unstable")]
#[test]
fn procedure_context_on_sleep_hook_can_interleave_reducer() {
    let test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");
    let wake_time = Timestamp::from_micros_since_unix_epoch(500);
    let seen_wake_time = std::rc::Rc::new(std::cell::Cell::new(None));
    let hooks = spacetimedb::test_utils::ProcedureTestHooks::new().on_sleep({
        let seen_wake_time = seen_wake_time.clone();
        move |test, wake_time| {
            seen_wake_time.set(Some(wake_time));
            test.with_reducer_tx(TestAuth::internal(), |ctx| {
                ctx.db.test_utils_user().insert(TestUtilsUser {
                    id: 28,
                    name: "Sleep interleaved reducer".to_owned(),
                });
                Ok::<_, ()>(())
            })
            .expect("interleaved reducer should commit");
            Ok(())
        }
    });
    let mut procedure = test
        .procedure_context_builder(TestAuth::internal())
        .hooks(hooks)
        .build();

    procedure.sleep_until(wake_time);

    assert_eq!(seen_wake_time.get(), Some(wake_time));
    assert_eq!(procedure.timestamp, wake_time);
    assert_eq!(
        test.db.test_utils_user().iter().collect::<Vec<_>>(),
        vec![TestUtilsUser {
            id: 28,
            name: "Sleep interleaved reducer".to_owned(),
        }]
    );
}

#[cfg(feature = "unstable")]
#[test]
fn procedure_context_sleep_does_not_move_clock_back_after_hook() {
    let test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");
    let wake_time = Timestamp::from_micros_since_unix_epoch(500);
    let later_time = Timestamp::from_micros_since_unix_epoch(900);
    let hooks = spacetimedb::test_utils::ProcedureTestHooks::new().on_sleep(move |test, _wake_time| {
        test.clock.set(later_time);
        Ok(())
    });
    let mut procedure = test
        .procedure_context_builder(TestAuth::internal())
        .hooks(hooks)
        .build();

    procedure.sleep_until(wake_time);

    assert_eq!(procedure.timestamp, later_time);
    assert_eq!(test.clock.now(), later_time);
}

#[cfg(feature = "unstable")]
#[test]
fn ai_chat_stream_assembles_deltas_and_rejects_truncation() {
    use spacetimedb::ai::ChatRequest;
    use spacetimedb::http::{Body, Response};
    let test = spacetimedb::test_utils::TestContext::new().unwrap();
    let chat = |suffix: &'static str| {
        let procedure = test.procedure_context_builder(TestAuth::internal()).http(move |_, request| {
            assert_eq!(request.uri(), "https://ai.spacetime.internal/v1/chat/completions");
            let events = [
                ": ping",
                r#"data: {"choices":[{"delta":{"content":"hi"}}]}"#,
                r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"get","arguments":"{"}}]}}]}"#,
                r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"}"}}]},"finish_reason":"tool_calls"}]}"#,
                r#"data: {"choices":[],"usage":{"billing_pending":true}}"#,
                suffix, "",
            ].join("\r\n\r\n");
            Ok(Response::builder().body(Body::from(events)).unwrap())
        }).build();
        procedure.ai.chat_stream(&ChatRequest::default()).unwrap()
    };
    let mut stream = chat("data: [DONE]");
    assert_eq!(stream.next().unwrap().unwrap(), "hi");
    let reply = stream.reply().unwrap();
    assert_eq!(reply.text.as_deref(), Some("hi"));
    assert_eq!(reply.tool_calls[0].arguments, "{}");
    assert_eq!(reply.tool_calls[0].name, "get");
    assert!(reply.usage.billing_pending);
    assert_eq!(chat("").reply().unwrap_err().code, "upstream_error");
    assert_eq!(
        chat(r#"data: {"error":{"code":"timeout"}}"#).reply().unwrap_err().code,
        "timeout"
    );
}

#[cfg(feature = "unstable")]
#[test]
fn ai_chat_stream_preserves_json_errors_with_http_200() {
    use spacetimedb::ai::ChatRequest;
    use spacetimedb::http::{Body, Response};
    let test = spacetimedb::test_utils::TestContext::new().unwrap();
    let procedure = test
        .procedure_context_builder(TestAuth::internal())
        .http(|_, _| {
            Ok(Response::builder()
                .status(200)
                .header("content-type", "Application/JSON; charset=utf-8")
                .body(Body::from(r#"{"error":{"code":429,"message":"slow down"}}"#))
                .unwrap())
        })
        .build();
    let err = procedure
        .ai
        .openrouter("mine")
        .chat_stream(&ChatRequest::default())
        .err()
        .unwrap();
    assert_eq!(err.code, "rate_limit_exceeded");
    assert_eq!(err.message, "OpenRouter: slow down");
}

#[cfg(feature = "unstable")]
#[test]
fn shared_chat_stream_cases() {
    use spacetimedb::ai::{ChatRequest, Json};
    use spacetimedb::http::{Body, Response};
    let test = spacetimedb::test_utils::TestContext::new().unwrap();
    let cases: Vec<Json> = serde_json::from_str(include_str!("chat-stream.json")).unwrap();
    for case in cases {
        let mut events = String::from(": ping\r\n\r\n");
        for event in case["events"].as_array().unwrap() {
            events.push_str(&format!("data: {}\r\n\r\n", event.as_str().unwrap()));
        }
        let ctx = test
            .procedure_context_builder(TestAuth::internal())
            .http(move |_, _| Ok(Response::builder().body(Body::from(events.clone())).unwrap()))
            .build();
        let reply = ctx.ai.chat_stream(&ChatRequest::default()).unwrap().reply();
        if let Some(error) = case["error"].as_str() {
            assert_eq!(reply.err().unwrap().code, error);
        } else {
            let reply = reply.unwrap();
            if let Some(text) = case["text"].as_str() {
                assert_eq!(reply.text.as_deref(), Some(text));
                assert_eq!(reply.tool_calls[0].id, "a");
                assert_eq!(reply.tool_calls[0].name, "get");
                assert_eq!(reply.tool_calls[0].arguments, "{}");
                assert_eq!(reply.usage.energy_tev, 2.0);
                assert_eq!((reply.usage.prompt_tokens, reply.usage.completion_tokens), (3, 4));
            } else {
                assert!(reply.usage.billing_pending);
            }
        }
    }
    let ctx = test
        .procedure_context_builder(TestAuth::internal())
        .http(|_, _| panic!("unexpected request"))
        .build();
    let base64 = spacetimedb::ai::EmbedRequest {
        extra: serde_json::json!({"encoding_format":"base64"}).as_object().cloned(),
        ..Default::default()
    };
    assert_eq!(ctx.ai.embed(&base64).unwrap_err().code, "invalid_request");
    for extra in [
        serde_json::json!({"stream":true}),
        serde_json::json!({"n":2}),
        serde_json::json!({"tool_choice":"required","tools":[]}),
        serde_json::json!({"tool_choice":{"type":"function","function":{"name":"set"}},
            "tools":[{"type":"function","function":{"name":"get"}}]}),
    ] {
        let req = ChatRequest {
            extra: extra.as_object().cloned(),
            ..Default::default()
        };
        assert_eq!(ctx.ai.chat(&req).err().unwrap().code, "invalid_request");
        assert_eq!(
            ctx.ai.openrouter("mine").chat_stream(&req).err().unwrap().code,
            "invalid_request"
        );
    }
}

#[cfg(feature = "unstable")]
#[test]
fn ai_stream_limits_total_output_bytes() {
    use spacetimedb::ai::{json, ChatRequest};
    use spacetimedb::http::{Body, Response};
    let test = spacetimedb::test_utils::TestContext::new().unwrap();
    for (text, extra) in [("", 0), ("", 1), ("界", 0), ("界", 1)] {
        let mut events = String::new();
        for index in 0..16 {
            let mut arguments = r#"{"x":"界"}"#.to_owned();
            let id = format!("界{index}");
            let name = "get";
            let bytes = 512 * 1024 - text.len() - id.len() - name.len();
            arguments.push_str(&" ".repeat(bytes - arguments.len() + if index == 15 { extra } else { 0 }));
            let tool = json!({"index":index,"id":id,"function":{"name":name,"arguments":arguments}});
            let event = json!({"choices":[{"delta":{"content":text,"tool_calls":[tool]}}]});
            events.push_str(&format!("data: {event}\n\n"));
        }
        let repeated = json!({"index":0,"id":"界0","function":{"name":"get"}});
        let finish = json!({"choices":[{"delta":{"tool_calls":[repeated]},"finish_reason":"tool_calls"}]});
        events.push_str(&format!("data: {finish}\n\ndata: [DONE]\n\n"));
        let ctx = test
            .procedure_context_builder(TestAuth::internal())
            .http(move |_, _| Ok(Response::builder().body(Body::from(events.clone())).unwrap()))
            .build();
        let result = ctx
            .ai
            .openrouter("mine")
            .chat_stream(&ChatRequest::default())
            .unwrap()
            .reply();
        if extra == 0 {
            assert_eq!(result.unwrap().tool_calls.len(), 16);
        } else {
            assert_eq!(result.unwrap_err().code, "upstream_error");
        }
    }
}

#[test]
fn table_with_digit_ending_accessor_is_accessible_outside_tx() {
    let test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");
    test.with_reducer_tx::<_, ()>(TestAuth::internal(), |ctx| {
        ctx.db.test_utils_score2().insert(TestUtilsScore2 { id: 1 });
        assert_eq!(ctx.db.test_utils_score2().count(), 1);
        Ok(())
    })
    .expect("transaction should commit");

    assert_eq!(test.db.test_utils_score2().count(), 1);
    assert_eq!(test.anonymous_view_context().db.test_utils_score2().count(), 1);
    assert_eq!(
        test.view_context(TestAuth::internal()).db.test_utils_score2().count(),
        1
    );
    assert_eq!(test.db.test_utils_user().count(), 0);
}

#[test]
fn table_with_explicit_name_is_accessible_outside_tx() {
    let test = spacetimedb::test_utils::TestContext::new().expect("test context should initialize");
    test.with_reducer_tx::<_, ()>(TestAuth::internal(), |ctx| {
        ctx.db.test_utils_named().insert(TestUtilsNamed { id: 1 });
        assert_eq!(ctx.db.test_utils_named().count(), 1);
        Ok(())
    })
    .expect("transaction should commit");

    assert_eq!(test.db.test_utils_named().count(), 1);
    assert_eq!(test.anonymous_view_context().db.test_utils_named().count(), 1);
    assert_eq!(test.view_context(TestAuth::internal()).db.test_utils_named().count(), 1);
    assert_eq!(
        test.datastore().table_id("test_utils_named").unwrap(),
        test.datastore().table_id("test_utils_custom_name").unwrap(),
    );
    assert!(test
        .datastore()
        .table_id("test_utils_missing")
        .unwrap_err()
        .to_string()
        .contains("test_utils_missing"));
}
