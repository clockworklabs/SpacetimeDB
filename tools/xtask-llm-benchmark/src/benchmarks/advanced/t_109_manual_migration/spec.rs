use crate::bench::{
    runner::with_build_cleanup, templates::materialize_project, utils::sanitize_db_name, Publisher,
    SpacetimeRustPublisher,
};
use crate::eval::{defaults::default_schema_parity_scorers, scenario::scenario, BenchmarkSpec};
use crate::eval::{scorers::call_reducer_json_out, Lang, ScoreDetails, Scorer};
use serde_json::json;

pub fn spec() -> BenchmarkSpec {
    BenchmarkSpec::from_tasks_auto(file!(), |lang, route, host| {
        let mut scorers = default_schema_parity_scorers(host, file!(), route);
        scorers.push(scenario(file!(), route, host, lang, |s| {
            s.rows("item", &["id", "quantity"], json!([[3, 0], [9, 123456]]))?;
            s.call("add", json!([11, 5000000000u64]))?;
            s.rows(
                "item",
                &["id", "quantity"],
                json!([[3, 0], [9, 123456], [11, 5000000000u64]]),
            )?;
            Ok(())
        }));
        scorers.push(Box::new(Rollback {
            host: host.into(),
            route: route.into(),
        }));
        scorers
    })
}

struct Rollback {
    host: String,
    route: String,
}

impl Scorer for Rollback {
    fn id(&self) -> &'static str {
        "migration_rollback"
    }

    fn score(&self, output: &str) -> ScoreDetails {
        std::thread::scope(|scope| scope.spawn(|| self.check(output)).join().unwrap())
    }
}

impl Rollback {
    fn check(&self, output: &str) -> ScoreDetails {
        let task = "t_109_manual_migration";
        let db = sanitize_db_name(&format!("{task}-{}-rollback", self.route));
        let publish = |phase, code, clear| {
            let dir = materialize_project("rust", "advanced", task, phase, &self.route, code)?;
            with_build_cleanup(&dir, Lang::Rust, || {
                SpacetimeRustPublisher.publish(&self.host, &dir, &db, clear)
            })
        };
        let original = publish("old", include_str!("setup/rust.rs"), true).expect("publish previous schema");
        let add = |id, qty| call_reducer_json_out(&db, "add", &[json!(id), json!(qty)], Some(&self.host));
        add(4, 32).expect("seed positive");
        add(7, -1).expect("seed negative");
        let pass = match publish("rollback", output, false) {
            Ok(updated) => {
                original.relinquish();
                updated.delete().expect("delete unexpected migration");
                false
            }
            Err(error) => {
                let reason = format!("{error:#}");
                let expected = expected_rejection(&reason).expect("unexpected migration publish failure");
                add(8, -2).expect("old reducer unavailable after migration rejection");
                let response = reqwest::blocking::Client::new()
                    .post(format!("{}/v1/database/{db}/sql", self.host))
                    .body("SELECT id, quantity FROM item")
                    .send()
                    .and_then(|r| r.error_for_status())
                    .expect("inspect old data")
                    .json::<serde_json::Value>()
                    .expect("decode rows");
                original.delete().expect("delete previous schema");
                let rows = response[0]["rows"].as_array().expect("old rows");
                expected
                    && rows.len() == 3
                    && [json!([4, 32]), json!([7, -1]), json!([8, -2])]
                        .iter()
                        .all(|r| rows.contains(r))
            }
        };
        ScoreDetails {
            pass,
            partial: if pass { 1.0 } else { 0.0 },
            notes: json!({"rejected_and_preserved": pass}),
        }
    }
}

// Only an explicit rejection earns credit. A Wasm trap also rolls back the transaction.
fn expected_rejection(reason: &str) -> Option<bool> {
    for line in reason.lines() {
        if let Some(message) = line.strip_prefix("Error: the migration returned an error: ") {
            return Some(message == "negative quantity");
        }
        if line.starts_with("Error: Failed to create or update the database: error while executing at wasm backtrace")
            || line.starts_with("Error: Failed to create or update the database: wasm trap:")
        {
            return Some(false);
        }
    }
    None
}

#[test]
fn only_an_explicit_negative_quantity_error_passes_rollback() {
    assert_eq!(
        expected_rejection("Error: the migration returned an error: negative quantity"),
        Some(true)
    );
    assert_eq!(
        expected_rejection("Error: the migration returned an error: wrong reason"),
        Some(false)
    );
    assert_eq!(
        expected_rejection("Error: Failed to create or update the database: error while executing at wasm backtrace:"),
        Some(false)
    );
    assert_eq!(expected_rejection("Error: connection refused"), None);
}

#[test]
#[ignore = "requires a local CLI and server and builds two Rust modules"]
fn migration_trap_fails_only_the_answer_and_deletes_the_database() {
    let server = spacetimedb_guard::SpacetimeDbGuard::spawn_in_temp_data_dir();
    let scorer = Rollback {
        host: server.host_url.clone(),
        route: "trap-test".into(),
    };
    let answer = include_str!("answers/rust.rs");
    let trap = answer.replace(r#".map_err(|_| "negative quantity")?"#, ".unwrap()");
    assert_ne!(trap, answer);
    assert!(!scorer.score(&trap).pass);
    let db = sanitize_db_name("t_109_manual_migration-trap-test-rollback");
    let response = reqwest::blocking::get(format!("{}/v1/database/{db}/schema?version=9", server.host_url)).unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::NOT_FOUND);
}
