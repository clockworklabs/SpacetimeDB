use crate::eval::{defaults::default_schema_parity_scorers, scenario::scenario, BenchmarkSpec};
use anyhow::ensure;
use serde_json::json;

pub fn spec() -> BenchmarkSpec {
    BenchmarkSpec::from_tasks_auto(file!(), |lang, route, host| {
        let mut scorers = default_schema_parity_scorers(host, file!(), route);
        scorers.push(scenario(file!(), route, host, lang, |s| {
            let table = s.relation("notice");
            let query = format!("SELECT * FROM \"{table}\"");
            s.call("emit", json!(["past", false]))?;
            for message in ["first", "next"] {
                let (initial, update) = s.watch_subscription(&query, || {
                    s.reject("emit", json!(["cancelled", true]), "cancelled")?;
                    s.call("emit", json!([message, false]))
                })?;
                let initial: serde_json::Value = serde_json::from_str(&initial)?;
                let update: serde_json::Value = serde_json::from_str(&update)?;
                ensure!(
                    initial[&table]["inserts"].as_array().is_none_or(Vec::is_empty),
                    "replayed: {initial}"
                );
                let inserts = update[&table]["inserts"]
                    .as_array()
                    .ok_or_else(|| anyhow::anyhow!("no events: {update}"))?;
                ensure!(inserts.len() == 1, "expected one notice: {update}");
                let fields = inserts[0]
                    .as_object()
                    .ok_or_else(|| anyhow::anyhow!("invalid event: {update}"))?;
                ensure!(
                    fields
                        .iter()
                        .any(|(key, value)| key.eq_ignore_ascii_case("message") && value == message),
                    "unexpected delivery: {update}"
                );
                s.rows("notice", &["message"], json!([]))?;
            }
            Ok(())
        }));
        scorers
    })
}
