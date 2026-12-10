use spacetimedb::{AnonymousViewContext, Query, ReducerContext, Table};

#[spacetimedb::table(accessor = test_event, public, event)]
pub struct TestEvent {
    name: String,
    value: u64,
}

// A query view over an event table is an event view.
#[spacetimedb::view(accessor = test_events, public)]
pub fn test_events(ctx: &AnonymousViewContext) -> impl Query<TestEvent> {
    ctx.from.test_event()
}

#[spacetimedb::reducer]
pub fn emit_test_event(ctx: &ReducerContext, name: String, value: u64) {
    ctx.db.test_event().insert(TestEvent { name, value });
}
