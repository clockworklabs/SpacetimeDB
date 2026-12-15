use spacetimedb::{AnonymousViewContext, Identity, Query, ReducerContext, Table, ViewContext};

#[spacetimedb::table(accessor = item, public)]
pub struct Item {
    #[index(btree)]
    id: u32,
    owner: Identity,
    value: u32,
}

#[spacetimedb::reducer]
pub fn add_item(ctx: &ReducerContext, id: u32, value: u32) {
    ctx.db.item().insert(Item {
        id,
        owner: ctx.sender(),
        value,
    });
}

/// An anonymous view with an argument: each `id` is its own instance.
#[spacetimedb::view(accessor = by_id, public)]
fn by_id(ctx: &AnonymousViewContext, id: u32) -> Vec<Item> {
    ctx.db.item().id().filter(id).collect()
}

/// `by_id`, returning a query instead of rows.
#[spacetimedb::view(accessor = by_id_query, public)]
fn by_id_query(ctx: &AnonymousViewContext, id: u32) -> impl Query<Item> {
    ctx.from.item().r#where(|item| item.id.eq(id))
}

/// A sender-scoped view with an argument: each (caller, `id`) is its own instance.
#[spacetimedb::view(accessor = mine_by_id, public)]
fn mine_by_id(ctx: &ViewContext, id: u32) -> Vec<Item> {
    ctx.db
        .item()
        .id()
        .filter(id)
        .filter(|item| item.owner == ctx.sender())
        .collect()
}

#[spacetimedb::table(accessor = player, public)]
pub struct Player {
    #[primary_key]
    id: u32,
}

/// A query view with an argument: it inherits `player`'s key.
#[spacetimedb::view(accessor = player_query, public)]
fn player_query(ctx: &AnonymousViewContext, id: u32) -> impl Query<Player> {
    ctx.from.player().r#where(|player| player.id.eq(id))
}

/// `player_query`, returning rows: it gets no key.
#[spacetimedb::view(accessor = player_rows, public)]
fn player_rows(ctx: &AnonymousViewContext, id: u32) -> Vec<Player> {
    ctx.db.player().id().find(id).into_iter().collect()
}
