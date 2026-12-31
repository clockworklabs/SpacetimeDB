use spacetimedb::{FileId, FileRef, Identity, ReducerContext, Table, UploadRequest};

#[spacetimedb::table(accessor = pending)]
pub struct Pending {
    #[primary_key]
    file: FileId,
    owner: Identity,
}

#[spacetimedb::table(accessor = attachment, public)]
pub struct Attachment {
    #[primary_key]
    reference: String,
    owner: Identity,
}

#[spacetimedb::reducer(allow_file_upload)]
pub fn check_upload(ctx: &ReducerContext, request: UploadRequest) -> Result<(), String> {
    if request.size > 1024 || request.content_type.as_deref() != Some("text/plain") {
        return Err("invalid upload".into());
    }
    ctx.db.pending().insert(Pending {
        file: request.file_id,
        owner: ctx.sender(),
    });
    Ok(())
}

#[spacetimedb::reducer]
pub fn claim(ctx: &ReducerContext, reference: String) -> Result<(), String> {
    let file_ref: FileRef = reference.parse().map_err(|_| "invalid reference")?;
    let file = ctx.files().id(file_ref).ok_or("missing file")?;
    let upload = ctx.db.pending().file().find(file).ok_or("no pending upload")?;
    if upload.owner != ctx.sender() {
        return Err("wrong owner".into());
    }
    ctx.db.pending().file().delete(file);
    ctx.db.attachment().insert(Attachment {
        reference,
        owner: upload.owner,
    });
    Ok(())
}
