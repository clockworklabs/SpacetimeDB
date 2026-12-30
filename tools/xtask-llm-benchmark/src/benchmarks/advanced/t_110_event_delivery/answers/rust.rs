use spacetimedb::{ReducerContext, Table};

#[spacetimedb::table(accessor = notice, public, event)]
pub struct Notice {
    message: String,
}

#[spacetimedb::reducer]
pub fn emit(ctx: &ReducerContext, message: String, abort: bool) -> Result<(), String> {
    ctx.db.notice().insert(Notice { message });
    if abort {
        return Err("cancelled".into());
    }
    Ok(())
}
