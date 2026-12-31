use crate::eval::{defaults::default_schema_parity_scorers, scenario::scenario, BenchmarkSpec};
use anyhow::ensure;
use serde_json::json;

pub fn spec() -> BenchmarkSpec {
    BenchmarkSpec::from_tasks_auto(file!(), |lang, route, host| {
        let mut scorers = default_schema_parity_scorers(host, file!(), route);
        scorers.push(scenario(file!(), route, host, lang, |s| {
            let lookup = |name: &str| -> anyhow::Result<String> {
                let rows = s.owner_sql(&format!("{} WHERE name = '{name}'", s.query("note", &["reference"])))?;
                let file = rows[0][0].as_str().ok_or_else(|| anyhow::anyhow!("missing {name}"))?;
                ensure!(
                    file.len() == 64 && file.bytes().all(|b| b.is_ascii_hexdigit()),
                    "expected a hex reference"
                );
                Ok(file.to_owned())
            };
            let check = |file: &str, expected: Option<&str>| -> anyhow::Result<()> {
                let response = reqwest::blocking::get(format!("{}/v1/database/{}/files/{file}", s.server, s.db))?;
                if let Some(text) = expected {
                    ensure!(
                        response.status() == 200
                            && response
                                .headers()
                                .get("content-type")
                                .is_some_and(|v| v == "text/plain"),
                        "expected text file"
                    );
                    ensure!(response.bytes()?.as_ref() == text.as_bytes(), "wrong file contents");
                } else {
                    ensure!(response.status() == 404, "old reference still available");
                }
                Ok(())
            };
            let text = "café";
            s.call("save", json!(["a", text, false]))?;
            let original = lookup("a")?;
            check(&original, Some(text))?;
            s.reject("duplicate", json!(["missing", "b"]), "")?;
            s.call("duplicate", json!(["a", "b"]))?;
            let copy = lookup("b")?;
            ensure!(original != copy, "aliased copy");
            s.reject("duplicate", json!(["a", "b"]), "")?;
            s.reject("save", json!(["a", "cancelled", true]), "")?;
            ensure!(lookup("a")? == original, "lost the original");
            check(&original, Some(text))?;
            s.call("save", json!(["a", "new", false]))?;
            let replacement = lookup("a")?;
            check(&original, None)?;
            check(&replacement, Some("new"))?;
            s.call("remove", json!(["a"]))?;
            s.reject("remove", json!(["a"]), "")?;
            check(&replacement, None)?;
            check(&copy, Some(text))?;
            s.rows("note", &["name", "reference"], json!([["b", copy]]))?;
            Ok(())
        }));
        scorers
    })
}
