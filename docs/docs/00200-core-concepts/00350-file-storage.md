---
title: File Storage
slug: /file-storage
---


**File Storage** lets a [database](./00100-databases.md) keep files, such as images, documents and other binary data, outside its tables.
Clients upload files over HTTP, and the database's module decides which uploads to accept and where each file is used.
Tables then refer to files by their IDs, so rows stay small while subscriptions, transactions and permissions work as they do for any other value.

:::note
File Storage is currently available in Rust modules and the Rust client SDK.
Support for TypeScript, C# and C++ is coming.
Until then, see [Storing Files in Tables](./00300-tables/00210-file-storage.md) for those languages.
:::

## How File Storage works

A file is a sequence of immutable bytes plus a record of the file in the database.
SpacetimeDB stores the bytes separately from your tables, and the record holds the file's size, content type and creation time.
Maincloud keeps the bytes in object storage, while a self-hosted server always keeps them on its local disk.

A typical upload goes like this:

1. A client sends a file to the database over HTTP.
2. Before any bytes are accepted, SpacetimeDB runs the module's [`allow_file_upload`](#accepting-uploads) reducer, which can refuse the upload.
3. Once the file is stored, the client receives a [`FileRef`](#fileid-and-fileref) for it.
4. The client passes the `FileRef` to one of your reducers, which checks it and stores it in a table.
5. Other clients see the `FileRef` through their subscriptions, and use it to download the file.

Files can't be changed once they're created. To replace a file, store a new one and delete the old one.

## FileId and FileRef

SpacetimeDB identifies each file in two ways:

| Type      | What it is                                    | Grants read access? | Text form       |
| --------- | --------------------------------------------- | ------------------- | --------------- |
| `FileId`  | A random 128-bit identifier for the file      | No                  | 32 hex digits   |
| `FileRef` | The file's `FileId` plus a 128-bit read secret | **Yes**             | 64 hex digits   |

A **`FileRef` is a read capability**. Anyone who holds one can download the file, the same way anyone with an unlisted link can open it.
Treat a `FileRef` as you would treat the file's bytes: storing one in a table means that every client who can read that row can download the file.

A **`FileId`** only names the file. Use it wherever a row is visible to more people than the file should be, and wherever the module only needs to recognize a file, such as primary keys, indexes and ownership records.

The module converts between the two:

```rust
use spacetimedb::{FileId, FileRef, ReducerContext};

fn convert(ctx: &ReducerContext, id: FileId, file_ref: FileRef) {
    // FileId -> FileRef: only for files the requester may read.
    let file_ref: Option<FileRef> = ctx.files().reference(id);

    // FileRef -> FileId, checking the secret. `None` if the reference is forged or the file was deleted.
    let id: Option<FileId> = ctx.files().id(file_ref);
}
```

A `FileRef` that a client sends can carry any secret, so always check it with `ctx.files().id(file_ref)` before acting on it.
A `FileRef` that the module read from its own tables is already trusted, and `file_ref.id_unchecked()` returns its `FileId` without a lookup.

Both types can be used as table columns and reducer arguments, like any other [column type](./00300-tables/00200-column-types.md).

## Accepting uploads

A database accepts uploads only if its module defines an `allow_file_upload` lifecycle reducer.
It takes an `UploadRequest` and runs before any bytes are accepted. Returning `Err` refuses the upload, and the client receives your error message with HTTP status 403.

```rust
use spacetimedb::{FileId, Identity, ReducerContext, Table, UploadRequest};

const MAX_AVATAR_BYTES: u64 = 2 * 1024 * 1024;

/// Uploads that `allow_file_upload` accepted, and that haven't been used yet.
#[spacetimedb::table(accessor = avatar_upload)]
pub struct AvatarUpload {
    #[primary_key]
    file: FileId,
    uploader: Identity,
}

#[spacetimedb::reducer(allow_file_upload)]
fn allow_file_upload(ctx: &ReducerContext, upload: UploadRequest) -> Result<(), String> {
    if !upload.content_type.as_deref().is_some_and(|ty| ty.starts_with("image/")) {
        return Err("avatars must be images".into());
    }
    if upload.size > MAX_AVATAR_BYTES {
        return Err(format!("avatars are limited to {MAX_AVATAR_BYTES} bytes"));
    }
    // Remember who uploaded the file, so that only they can use it.
    ctx.db.avatar_upload().insert(AvatarUpload {
        file: upload.file_id,
        uploader: ctx.sender(),
    });
    Ok(())
}
```

The `UploadRequest` contains:

| Field          | Description                                                                                       |
| -------------- | ------------------------------------------------------------------------------------------------- |
| `file_id`      | The `FileId` the file will have once the upload completes.                                        |
| `size`         | The size the client declared, in bytes. The upload fails if the body is a different size.         |
| `content_type` | The content type the client declared, if any. SpacetimeDB doesn't verify it.                      |
| `token`        | The `?upload_token=` query parameter from the upload URL, if any.                                 |

`ctx.sender()` is the uploader's identity, and `ctx.sender_auth()` holds their token's claims, as in any reducer called by a client.
An upload runs like a reducer called over HTTP: the uploader connects for the duration of the call, so your [`client_connected` and `client_disconnected`](./00200-functions/00300-reducers/00500-lifecycle.md) reducers run around it.
If your module tracks whether users are online, count their connections in a table rather than setting a flag, or a finished upload will mark the user offline.

SpacetimeDB refuses uploads larger than 5 GiB before `allow_file_upload` runs. Check `upload.size` in `allow_file_upload` to set a lower limit.

## Using an uploaded file

An upload creates a file but doesn't attach it to anything in your tables.
After uploading, the client calls one of your reducers with the `FileRef` it received, and that reducer records where the file is used:

```rust
use spacetimedb::{FileRef, Identity, ReducerContext};

#[spacetimedb::table(accessor = user, public)]
pub struct User {
    #[primary_key]
    identity: Identity,
    avatar: Option<FileRef>,
}

/// Makes `file`, an image the caller uploaded, their avatar.
#[spacetimedb::reducer]
fn set_avatar(ctx: &ReducerContext, file: FileRef) -> Result<(), String> {
    // `file` comes from the client, so check its secret before trusting its ID.
    let id = ctx.files().id(file).ok_or("no such file")?;
    let upload = ctx.db.avatar_upload().file().find(id).ok_or("not an avatar upload")?;
    // Otherwise anyone could adopt someone else's upload.
    if upload.uploader != ctx.sender() {
        return Err("you can only use your own uploads".into());
    }
    ctx.db.avatar_upload().file().delete(id);

    let user = ctx.db.user().identity().find(ctx.sender()).ok_or("unknown user")?;
    // Avatars are replaced, so delete the previous one.
    if let Some(old) = user.avatar {
        ctx.files().delete(old.id_unchecked()).map_err(|e| e.to_string())?;
    }
    ctx.db.user().identity().update(User { avatar: Some(file), ..user });
    Ok(())
}
```

`user` is a public table, so every subscriber receives each user's `FileRef` and can download their avatar.
To keep a file private, store its `FileId` in the public row instead, and give the `FileRef` only to clients who may read it, for example through a [view](./00200-functions/00500-views.md).

## Creating and copying files in a module

Reducers work with files through `ctx.files()`, and procedures through the transaction context in `ctx.with_tx(|tx| tx.files())`:

| Method                              | Description                                                                         |
| ----------------------------------- | ----------------------------------------------------------------------------------- |
| `create(bytes, content_type)`       | Creates a file from bytes and returns its `FileId`.                                 |
| `copy(id)`                          | Creates a new file with the same bytes and content type, and its own ID and secret. |
| `delete(id)`                        | Deletes a file. Returns `false` if there was no live file.                          |
| `metadata(id)`                      | The file's `FileRef`, size, content hash, creation time and content type.           |
| `reference(id)`                     | The file's `FileRef`.                                                               |
| `id(file_ref)`                      | Checks a `FileRef` and returns its `FileId`.                                        |

```rust
use spacetimedb::{FileId, ReducerContext, Table};

#[spacetimedb::table(accessor = report, public)]
pub struct Report {
    #[primary_key]
    #[auto_inc]
    id: u64,
    file: FileId,
}

#[spacetimedb::reducer]
fn export_report(ctx: &ReducerContext, csv: String) -> Result<(), String> {
    let file = ctx
        .files()
        .create(csv.into_bytes(), Some("text/csv".into()))
        .map_err(|e| e.to_string())?;
    ctx.db.report().insert(Report { id: 0, file });
    Ok(())
}
```

File operations take part in the reducer's transaction. If the reducer fails, the files it created, copied or deleted are rolled back with the rest of its changes.

A file created with `create` is saved in the database's commit log with its transaction, so `create` is meant for small files: see [Limits](../00300-resources/00500-limits.md#file-storage).
Larger files should be uploaded by clients.

`copy` doesn't duplicate the bytes in storage. Use it when the same content needs an independent lifetime, for example when a user shares a file that its owner may later delete.

[Views](./00200-functions/00500-views.md) can read files with `ctx.files()`, which provides `id`, `metadata` and `reference`. A view that reads a file is re-evaluated when that file changes.

## Deleting files

A module can always delete files with `ctx.files().delete(id)`.

Clients can delete files over HTTP only if the module defines an `allow_file_delete` lifecycle reducer.
It runs in the same transaction as the deletion, after the file is gone, so it can also remove the module's own references to the file.
Returning `Err` refuses the deletion with HTTP status 403 and rolls back the whole transaction, the file included.

```rust
use spacetimedb::{FileId, ReducerContext};

#[spacetimedb::reducer(allow_file_delete)]
fn allow_file_delete(ctx: &ReducerContext, file: FileId) -> Result<(), String> {
    let user = ctx.db.user().identity().find(ctx.sender()).ok_or("unknown user")?;
    if !user.avatar.is_some_and(|avatar| avatar.id_unchecked() == file) {
        return Err("you can only delete your own avatar".into());
    }
    ctx.db.user().identity().update(User { avatar: None, ..user });
    Ok(())
}
```

Deleting a file revokes access to it immediately: downloads and metadata requests for it return 404.
Its bytes are kept as long as the database's history needs them, so restoring the database to a point before the deletion restores the file too.

## Uploading and downloading from clients

Files travel over HTTP, alongside the WebSocket that carries subscriptions and reducer calls.
In the Rust client SDK, `conn.files()` returns a handle that authenticates as the connection does:

```rust
use spacetimedb_sdk::{ServeOptions, UploadOptions};

// Upload, then attach the file with a reducer call.
let options = UploadOptions { content_type: Some("image/png".into()), ..Default::default() };
let avatar = conn.files().upload(bytes, options).await?;
conn.reducers.set_avatar(avatar)?;

// A URL that anyone holding the FileRef can open, for example in a browser.
let url = conn.files().url(avatar);
let download_url = conn.files().url_with(
    avatar,
    ServeOptions { download_name: Some("avatar.png".into()), ..Default::default() },
);

// Download the bytes, or a range of them.
if let Some(stream) = conn.files().download(avatar, None).await? {
    // ...
}

// Delete, if the module's `allow_file_delete` agrees.
conn.files().delete(avatar).await?;
```

`upload` returns once the file is durable. It retries failed attempts with the same idempotency key, so a retry never creates a second file.

Other clients can use the HTTP API directly. All routes are under `/v1/database/:name_or_identity/`:

| Route                          | Description                                                                                                                         |
| ------------------------------ | ----------------------------------------------------------------------------------------------------------------------------------- |
| `POST files`                   | Uploads one file. Requires `Content-Length`. Authenticate with a bearer token, or pass `?upload_token=` for `allow_file_upload`.    |
| `GET files/:file_ref`          | Downloads a file. The `FileRef` is the only authorization needed.                                                                   |
| `HEAD files/:file_ref`         | The file's headers, without its body.                                                                                               |
| `GET files/:file_ref/metadata` | The file's metadata as JSON.                                                                                                        |
| `DELETE files/:file_ref`       | Deletes a file, if `allow_file_delete` agrees. Requires a bearer token.                                                             |

Uploads accept these optional headers:

- `Content-Type`: the content type to store and serve the file with.
- `Idempotency-Key`: a key that makes retries of the same upload return the same file instead of creating another.
- `Content-Digest: sha-256=...`: the upload fails if the bytes don't match.

Downloads support `Range` requests and `ETag`/`If-None-Match`, and accept `?download=<name>` to have browsers save the file under that name.

## Inspecting files

The database's owner can query its files with [SQL](../00300-resources/00400-sql-reference.md), from the CLI or the dashboard.
Files are listed in the `st_file` system table, and `FileId` and `FileRef` values are written as hex literals:

```sql
SELECT file_id, size, content_type, created_at FROM st_file;
SELECT * FROM report WHERE file = 0x4f2a...;
```

On Maincloud, the **Files** page of your database's dashboard lists its files, previews them, and uploads and deletes files through your module's `allow_file_upload` and `allow_file_delete` reducers.
Files uploaded from the dashboard aren't attached to anything by a follow-up reducer call, so they're only meaningful to your app if `allow_file_upload` records them itself.

## Best practices

- **Default to storing `FileId`.** Store a `FileRef` only in rows whose readers may all download the file, and hand out `FileRef`s deliberately, for example from a view that checks the requester.
- **Check every `FileRef` that a client sends** with `ctx.files().id(file_ref)`. Holding a reference is permission to read a file, not to adopt, copy or delete it inside your module.
- **Record uploads in `allow_file_upload`.** Store the `FileId` and uploader in a private table, then check that record when the client attaches the file. Otherwise any client that learns a `FileRef` can claim someone else's upload.
- **Enforce sizes and types in `allow_file_upload`.** It runs before any bytes are sent, so refusing there costs nothing. Remember that the declared content type isn't verified: don't trust it for anything security-sensitive.
- **Clean up unused files.** An upload that the client never attaches still takes up storage. Delete stale entries from your uploads table, and their files, for example from a [scheduled reducer](./00300-tables/00500-schedule-tables.md).
- **Delete files you replace**, as `set_avatar` does above, in the same transaction that removes their last reference.
- **Upload large files from clients.** `ctx.files().create` is for small files that a module produces itself.
- **Serve files with a download name** (`?download=<name>`) when they shouldn't be displayed inline by browsers, such as user-supplied HTML or SVG.

## Limits

Uploads are limited in size, concurrency, and duration, and files that modules create are limited in size.
See [Limits](../00300-resources/00500-limits.md#file-storage) for the current values.
