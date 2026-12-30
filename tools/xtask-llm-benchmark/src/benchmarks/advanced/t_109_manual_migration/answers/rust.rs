use spacetimedb::{MigrationContext, ReducerContext, Table};

#[spacetimedb::table(accessor = item, public)]
pub struct Item {
    #[primary_key]
    id: u32,
    quantity: u64,
}

#[spacetimedb::reducer]
pub fn add(ctx: &ReducerContext, id: u32, quantity: u64) {
    ctx.db.item().insert(Item { id, quantity });
}

#[spacetimedb::migration(function = migrate, hash = 0xf495dad60c7c5af2f5668e5b8aecf0d83a8c753bc36e6db4a1d5bb39e544b38f)]
mod dropped {
    #[spacetimedb::table(accessor = item, public)]
    pub struct Item {
        #[primary_key]
        pub id: u32,
        pub quantity: i32,
    }
}

fn migrate(ctx: &MigrationContext<Dropped>) -> Result<(), String> {
    for old in ctx.dropped.item().iter() {
        let quantity = u64::try_from(old.quantity).map_err(|_| "negative quantity")?;
        ctx.db.item().insert(Item { id: old.id, quantity });
    }
    Ok(())
}
