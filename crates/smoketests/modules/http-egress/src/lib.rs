use spacetimedb::{ProcedureContext, Table};

#[spacetimedb::table(accessor = writes, public)]
pub struct Write {
    marker: String,
}

#[spacetimedb::procedure]
pub fn write_after_http(ctx: &mut ProcedureContext, url: String, marker: String) {
    if !url.is_empty() {
        let _ = ctx.http.get(url);
    }
    ctx.with_tx(|tx| {
        tx.db.writes().insert(Write { marker: marker.clone() });
    });
}

#[spacetimedb::procedure]
pub fn request_disallowed_ip(ctx: &mut ProcedureContext, url: String) -> Result<(), String> {
    match ctx.http.get(url) {
        Ok(_) => Err("request unexpectedly succeeded".to_owned()),
        Err(err) => {
            let message = err.to_string();
            if message.contains("refusing to connect to private or special-purpose addresses") {
                Ok(())
            } else {
                Err(format!("unexpected error from http request: {message}"))
            }
        }
    }
}
