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
                if !reason.contains("the migration returned an error") && !reason.contains("negative quantity") {
                    panic!("unexpected migration failure: {reason}");
                }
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
                reason.contains("negative quantity")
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
