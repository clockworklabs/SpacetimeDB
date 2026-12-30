use crate::eval::{defaults::default_schema_parity_scorers, scenario::scenario, BenchmarkSpec};
use anyhow::ensure;
use serde_json::json;

pub fn spec() -> BenchmarkSpec {
    BenchmarkSpec::from_tasks_auto(file!(), |lang, route, host| {
        let mut scorers = default_schema_parity_scorers(host, file!(), route);
        scorers.push(scenario(file!(), route, host, lang, |s| {
            let (owner, id) = s.new_user()?;
            let (other, _) = s.new_user()?;
            let client = reqwest::blocking::Client::new();
            let upload = |kind: &str, size| {
                client
                    .post(format!("{}/v1/database/{}/files", s.server, s.db))
                    .bearer_auth(&owner)
                    .header("Content-Type", kind)
                    .body(vec![b'a'; size])
                    .send()
            };
            ensure!(upload("image/png", 10)?.status() == 403, "accepted the wrong type");
            ensure!(
                upload("text/plain", 1025)?.status() == 403,
                "accepted an oversized file"
            );
            s.owner_rows("pending", &["owner"], json!([]))?;
            let response = upload("text/plain", 1024)?;
            ensure!(
                response.status() == 201,
                "rejected a valid upload: {}",
                response.text()?
            );
            let body: serde_json::Value = response.json()?;
            let file = body["file_ref"]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("missing file reference"))?;
            let forged = format!("{}{}", if file.starts_with('0') { "1" } else { "0" }, &file[1..]);
            s.expect_rejected_as(&other, "claim", json!([file]), "")?;
            s.expect_rejected_as(&owner, "claim", json!([forged]), "")?;
            s.expect_rejected_as(&owner, "claim", json!(["invalid"]), "")?;
            s.rows("attachment", &["reference"], json!([]))?;
            s.owner_rows("pending", &["owner"], json!([[[id["__identity__"]]]]))?;
            s.expect_call_as(&owner, "claim", json!([file]), None)?;
            s.expect_rejected_as(&owner, "claim", json!([file]), "")?;
            s.owner_rows("pending", &["owner"], json!([]))?;
            s.rows(
                "attachment",
                &["reference", "owner"],
                json!([[file, [id["__identity__"]]]]),
            )?;
            Ok(())
        }));
        scorers
    })
}
