use spacetimedb::{ReducerContext, Table};

#[spacetimedb::table(accessor = item, public)]
pub struct Item {
    #[primary_key]
    id: u32,
    quantity: i32,
}

#[spacetimedb::reducer]
pub fn seed(ctx: &ReducerContext) {
    for (id, quantity) in [(3, 0), (9, 123456)] {
        ctx.db.item().insert(Item { id, quantity });
    }
}

#[spacetimedb::reducer]
pub fn add(ctx: &ReducerContext, id: u32, quantity: i32) {
    ctx.db.item().insert(Item { id, quantity });
}
