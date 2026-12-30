use spacetimedb::{FileId, FileRef, ReducerContext, Table};

#[spacetimedb::table(accessor = note, public)]
pub struct Note {
    #[primary_key]
    name: String,
    reference: String,
}

impl Note {
    fn file(&self) -> FileId {
        self.reference.parse::<FileRef>().unwrap().id_unchecked()
    }
}

fn record(ctx: &ReducerContext, name: String, id: FileId) {
    ctx.db.note().insert(Note {
        name,
        reference: ctx.files().reference(id).unwrap().to_string(),
    });
}

#[spacetimedb::reducer]
pub fn save(ctx: &ReducerContext, name: String, text: String, abort: bool) -> Result<(), String> {
    if ctx.db.note().name().find(&name).is_some() {
        remove(ctx, name.clone())?;
    }
    let id = ctx
        .files()
        .create(text.into_bytes(), Some("text/plain".into()))
        .map_err(|e| e.to_string())?;
    record(ctx, name, id);
    if abort {
        return Err("cancelled".into());
    }
    Ok(())
}

#[spacetimedb::reducer]
pub fn duplicate(ctx: &ReducerContext, name: String, destination: String) -> Result<(), String> {
    let note = ctx.db.note().name().find(name).ok_or("missing note")?;
    if ctx.db.note().name().find(&destination).is_some() {
        return Err("occupied".into());
    }
    let id = ctx.files().copy(note.file()).map_err(|e| e.to_string())?;
    record(ctx, destination, id);
    Ok(())
}

#[spacetimedb::reducer]
pub fn remove(ctx: &ReducerContext, name: String) -> Result<(), String> {
    let note = ctx.db.note().name().find(&name).ok_or("missing note")?;
    ctx.files().delete(note.file()).map_err(|e| e.to_string())?;
    ctx.db.note().name().delete(name);
    Ok(())
}
