use crate::module_bindings::*;
use spacetimedb_sdk::{DbContext, TableWithPrimaryKey};
use std::sync::{Arc, Mutex};

struct Status {
    ready: bool,
    changes: usize,
    outcome: &'static str,
}

pub struct ClientApp {
    pub connection: DbConnection,
    state: Arc<Mutex<Status>>,
}

impl ClientApp {
    pub fn new(uri: &str, database: &str) -> Self {
        let state = Arc::new(Mutex::new(Status {
            ready: false,
            changes: 0,
            outcome: "idle",
        }));
        let down = state.clone();
        let connection = DbConnection::builder()
            .with_uri(uri)
            .with_database_name(database)
            .with_automatic_reconnect()
            .on_disconnect(move |_, _, _| {
                let mut status = down.lock().unwrap();
                status.ready = false;
                if status.outcome == "pending" {
                    status.outcome = "unknown";
                }
            })
            .build()
            .unwrap();
        let changes = state.clone();
        connection
            .db
            .counter()
            .on_update(move |_, _, _| changes.lock().unwrap().changes += 1);
        let applied = state.clone();
        connection
            .subscription_builder()
            .on_applied(move |_| applied.lock().unwrap().ready = true)
            .subscribe("SELECT * FROM counter");
        Self { connection, state }
    }

    pub fn tick(&mut self) {
        let _ = self.connection.frame_tick();
    }
    pub fn ready(&self) -> bool {
        self.state.lock().unwrap().ready
    }
    pub fn changes(&self) -> usize {
        self.state.lock().unwrap().changes
    }
    pub fn outcome(&self) -> &'static str {
        self.state.lock().unwrap().outcome
    }
    pub fn value(&self) -> Option<i32> {
        self.connection.db.counter().id().find(&0).map(|r| r.value)
    }

    pub fn add(&mut self, delta: i32) {
        let state = self.state.clone();
        state.lock().unwrap().outcome = "pending";
        self.connection
            .reducers
            .add_then(delta, move |_, result| {
                state.lock().unwrap().outcome = match result {
                    Ok(Ok(())) => "committed",
                    Ok(Err(_)) => "failed",
                    Err(_) => "unknown",
                };
            })
            .unwrap();
    }

    pub fn stop(&mut self) {
        self.state.lock().unwrap().ready = false;
        self.connection.disconnect().unwrap();
    }
}
