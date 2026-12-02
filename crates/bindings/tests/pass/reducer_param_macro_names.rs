// Every reducer emits outbox typecheck macros named after it and its parameters.
// `add` with a parameter `name` must not clash with a reducer named `add_name`.

#[spacetimedb::reducer]
pub fn add(_: &spacetimedb::ReducerContext, name: String) {
    let _ = name;
}

#[spacetimedb::reducer]
pub fn add_name(_: &spacetimedb::ReducerContext, value: u32) {
    let _ = value;
}

fn main() {}
