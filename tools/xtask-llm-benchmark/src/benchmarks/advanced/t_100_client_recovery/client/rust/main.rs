#[rustfmt::skip]
mod candidate;
mod module_bindings;
use candidate::ClientApp;
use serde_json::{json, Value};
use spacetimedb_sdk::DbContext;

fn main() {
    let mut client = None;
    for line in std::io::stdin().lines() {
        let req: Value = serde_json::from_str(&line.unwrap()).unwrap();
        if req["command"] == "start" {
            client = Some(ClientApp::new(
                req["uri"].as_str().unwrap(),
                req["database"].as_str().unwrap(),
            ));
        }
        let app = client.as_mut().unwrap();
        match req["command"].as_str().unwrap() {
            "add" => app.add(req["delta"].as_i64().unwrap() as i32),
            "stop" => app.stop(),
            "snapshot" | "start" => (),
            _ => unreachable!(),
        }
        app.tick();
        println!(
            "EVAL:{}",
            json!({
                "id": req["id"], "ready": app.ready(), "changes": app.changes(),
                "value": app.value(), "outcome": app.outcome(),
                "identity": app.connection.try_identity().map(|id| id.to_string()),
            })
        );
    }
}
