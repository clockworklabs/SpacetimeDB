//! File Storage: the records of files whose bytes live in the database's file store.
//!
//! `st_file` holds one row per file and is the only strong reference to a file's bytes.
//! Module code reaches it only through the host's file syscalls, because its rows hold read secrets
//! and because the host must not lose track of which content hashes are live.
//!
//! Deleting a file moves its row to `st_file_deleted`, marked with the offset of the deleting
//! transaction. A deleted file is no longer a file to modules, but its row keeps the bytes alive, and
//! every snapshot lists them, for as long as history from before the deletion can be reverted to.
//! Once that history is gone, the host purges the row, and reclamation can then delete the bytes.
//!
//! `st_file_staged` holds the bytes of files that a reducer created and the host has not yet persisted
//! to the file store. Keeping them in a table puts them in the commitlog with the transaction that
//! created them, so a crash before the upload finishes loses nothing. The host deletes the row once
//! the bytes are persisted.
//!
//! `st_file_storage` holds one row with the count and total size of the files in `st_file`, updated
//! in the same transaction as every change to `st_file`, so that measuring File Storage doesn't scan
//! every file. A database with no row has no files.
use super::*;

pub const ST_FILE_ID: TableId = TableId(28);
pub const ST_FILE_NAME: &str = "st_file";
pub const ST_FILE_STAGED_ID: TableId = TableId(29);
pub const ST_FILE_STAGED_NAME: &str = "st_file_staged";
pub const ST_UPLOAD_ID: TableId = TableId(30);
pub const ST_UPLOAD_NAME: &str = "st_upload";
pub const ST_FILE_DELETED_ID: TableId = TableId(31);
pub const ST_FILE_DELETED_NAME: &str = "st_file_deleted";
pub const ST_FILE_STORAGE_ID: TableId = TableId(32);
pub const ST_FILE_STORAGE_NAME: &str = "st_file_storage";

st_fields_enum!(enum StFileFields {
    "file_id", FileId = 0,
    "read_secret", ReadSecret = 1,
    "content_hash", ContentHash = 2,
    "size", Size = 3,
    "created_at", CreatedAt = 4,
    "content_type", ContentType = 5,
});

/// A row of `st_file`: one live file.
#[derive(Debug, Clone, PartialEq, Eq, SpacetimeType)]
#[sats(crate = spacetimedb_lib)]
pub struct StFileRow {
    pub file_id: FileIdViaU128,
    /// The secret a `FileRef` must carry to read this file.
    pub read_secret: u128,
    /// The BLAKE3 hash of the file's contents, and its key in the file store.
    pub content_hash: Hash,
    pub size: u64,
    pub created_at: TimestampViaI64,
    /// Declared by the uploader or module, and never verified.
    pub content_type: Option<String>,
}

impl StFileRow {
    pub fn file_ref(&self) -> spacetimedb_lib::FileRef {
        spacetimedb_lib::FileRef::new(self.file_id.0, self.read_secret)
    }

    pub fn metadata(&self) -> spacetimedb_lib::FileMetadata {
        spacetimedb_lib::FileMetadata::new(
            self.file_ref(),
            self.content_hash,
            self.size,
            self.created_at.0,
            self.content_type.clone(),
        )
    }
}

impl TryFrom<RowRef<'_>> for StFileRow {
    type Error = DatastoreError;
    fn try_from(row: RowRef<'_>) -> Result<Self, Self::Error> {
        read_via_bsatn(row)
    }
}

impl From<StFileRow> for ProductValue {
    fn from(row: StFileRow) -> Self {
        to_product_value(&row)
    }
}

st_fields_enum!(enum StFileDeletedFields {
    "file_id", FileId = 0,
    "read_secret", ReadSecret = 1,
    "content_hash", ContentHash = 2,
    "size", Size = 3,
    "created_at", CreatedAt = 4,
    "content_type", ContentType = 5,
    "deleted_at_offset", DeletedAtOffset = 6,
});

/// A row of `st_file_deleted`: a deleted file whose bytes history may still need.
#[derive(Debug, Clone, PartialEq, Eq, SpacetimeType)]
#[sats(crate = spacetimedb_lib)]
pub struct StFileDeletedRow {
    pub file_id: FileIdViaU128,
    pub read_secret: u128,
    pub content_hash: Hash,
    pub size: u64,
    pub created_at: TimestampViaI64,
    pub content_type: Option<String>,
    /// The offset of the transaction that deleted the file.
    pub deleted_at_offset: u64,
}

impl StFileDeletedRow {
    pub fn new(file: StFileRow, deleted_at_offset: u64) -> Self {
        let StFileRow {
            file_id,
            read_secret,
            content_hash,
            size,
            created_at,
            content_type,
        } = file;
        Self {
            file_id,
            read_secret,
            content_hash,
            size,
            created_at,
            content_type,
            deleted_at_offset,
        }
    }

    /// The file as it was before it was deleted.
    pub fn file(self) -> StFileRow {
        StFileRow {
            file_id: self.file_id,
            read_secret: self.read_secret,
            content_hash: self.content_hash,
            size: self.size,
            created_at: self.created_at,
            content_type: self.content_type,
        }
    }
}

impl TryFrom<RowRef<'_>> for StFileDeletedRow {
    type Error = DatastoreError;
    fn try_from(row: RowRef<'_>) -> Result<Self, Self::Error> {
        read_via_bsatn(row)
    }
}

st_fields_enum!(enum StFileStagedFields {
    "content_hash", ContentHash = 0,
    "bytes", Bytes = 1,
});

/// A row of `st_file_staged`: the bytes of a file created in a reducer, until they are persisted.
#[derive(Debug, Clone, PartialEq, Eq, SpacetimeType)]
#[sats(crate = spacetimedb_lib)]
pub struct StFileStagedRow {
    pub content_hash: Hash,
    pub bytes: Box<[u8]>,
}

impl TryFrom<RowRef<'_>> for StFileStagedRow {
    type Error = DatastoreError;
    fn try_from(row: RowRef<'_>) -> Result<Self, Self::Error> {
        read_via_bsatn(row)
    }
}

impl From<StFileStagedRow> for ProductValue {
    fn from(row: StFileStagedRow) -> Self {
        to_product_value(&row)
    }
}

st_fields_enum!(enum StUploadFields {
    "sender", Sender = 0,
    "idempotency_key", IdempotencyKey = 1,
    "file_id", FileId = 2,
    "completed_at", CompletedAt = 3,
});

/// A row of `st_upload`: an upload that completed with an `Idempotency-Key`, so that retrying it
/// returns the same file instead of creating another. Rows expire after a day.
#[derive(Debug, Clone, PartialEq, Eq, SpacetimeType)]
#[sats(crate = spacetimedb_lib)]
pub struct StUploadRow {
    /// The uploader. Keys are scoped to their sender.
    pub sender: IdentityViaU256,
    pub idempotency_key: String,
    /// The file the upload created.
    pub file_id: FileIdViaU128,
    pub completed_at: TimestampViaI64,
}

impl TryFrom<RowRef<'_>> for StUploadRow {
    type Error = DatastoreError;
    fn try_from(row: RowRef<'_>) -> Result<Self, Self::Error> {
        read_via_bsatn(row)
    }
}

impl From<StUploadRow> for ProductValue {
    fn from(row: StUploadRow) -> Self {
        to_product_value(&row)
    }
}

st_fields_enum!(enum StFileStorageFields {
    "num_files", NumFiles = 0,
    "bytes_used_by_files", BytesUsedByFiles = 1,
});

/// The single row of `st_file_storage`: totals over `st_file`. Each file counts at its full size,
/// even when it shares its content with another file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, SpacetimeType)]
#[sats(crate = spacetimedb_lib)]
pub struct StFileStorageRow {
    pub num_files: u64,
    pub bytes_used_by_files: u64,
}

impl StFileStorageRow {
    pub fn with_file_added(self, size: u64) -> Self {
        Self {
            num_files: self.num_files.checked_add(1).expect("file count overflows a u64"),
            bytes_used_by_files: self
                .bytes_used_by_files
                .checked_add(size)
                .expect("file bytes overflow a u64"),
        }
    }

    /// Removing a file the totals don't include means they're out of step with `st_file`.
    pub fn with_file_removed(self, size: u64) -> Self {
        assert!(self.num_files > 0, "removing a file from empty File Storage totals");
        assert!(
            self.bytes_used_by_files >= size,
            "removing {size} bytes from File Storage totals of {}",
            self.bytes_used_by_files
        );
        Self {
            num_files: self.num_files - 1,
            bytes_used_by_files: self.bytes_used_by_files - size,
        }
    }
}

impl TryFrom<RowRef<'_>> for StFileStorageRow {
    type Error = DatastoreError;
    fn try_from(row: RowRef<'_>) -> Result<Self, Self::Error> {
        read_via_bsatn(row)
    }
}

impl From<StFileStorageRow> for ProductValue {
    fn from(row: StFileStorageRow) -> Self {
        to_product_value(&row)
    }
}

pub(super) fn register_tables(builder: &mut RawModuleDefV9Builder) {
    let ty = builder.add_type::<StFileRow>();
    builder
        .build_table(ST_FILE_NAME, *ty.as_ref().expect("system row must be a product"))
        .with_type(TableType::System)
        .with_access(v9::TableAccess::Private)
        .with_primary_key(StFileFields::FileId)
        .with_unique_constraint(StFileFields::FileId)
        .with_index_no_accessor_name(btree(StFileFields::FileId))
        .with_index_no_accessor_name(btree(StFileFields::ContentHash));

    let ty = builder.add_type::<StFileStagedRow>();
    builder
        .build_table(ST_FILE_STAGED_NAME, *ty.as_ref().expect("system row must be a product"))
        .with_type(TableType::System)
        .with_access(v9::TableAccess::Private)
        .with_primary_key(StFileStagedFields::ContentHash)
        .with_unique_constraint(StFileStagedFields::ContentHash)
        .with_index_no_accessor_name(btree(StFileStagedFields::ContentHash));

    let ty = builder.add_type::<StUploadRow>();
    let key = col_list![StUploadFields::Sender, StUploadFields::IdempotencyKey];
    builder
        .build_table(ST_UPLOAD_NAME, *ty.as_ref().expect("system row must be a product"))
        .with_type(TableType::System)
        .with_access(v9::TableAccess::Private)
        .with_unique_constraint(key.clone())
        .with_index_no_accessor_name(btree(key));

    let ty = builder.add_type::<StFileDeletedRow>();
    builder
        .build_table(
            ST_FILE_DELETED_NAME,
            *ty.as_ref().expect("system row must be a product"),
        )
        .with_type(TableType::System)
        .with_access(v9::TableAccess::Private)
        .with_primary_key(StFileDeletedFields::FileId)
        .with_unique_constraint(StFileDeletedFields::FileId)
        .with_index_no_accessor_name(btree(StFileDeletedFields::FileId))
        .with_index_no_accessor_name(btree(StFileDeletedFields::ContentHash));

    let ty = builder.add_type::<StFileStorageRow>();
    builder
        .build_table(
            ST_FILE_STORAGE_NAME,
            *ty.as_ref().expect("system row must be a product"),
        )
        .with_type(TableType::System)
        .with_access(v9::TableAccess::Private);
}

pub(crate) fn st_file_schema() -> TableSchema {
    st_schema(ST_FILE_NAME, ST_FILE_ID)
}

pub(crate) fn st_file_staged_schema() -> TableSchema {
    st_schema(ST_FILE_STAGED_NAME, ST_FILE_STAGED_ID)
}

pub(crate) fn st_upload_schema() -> TableSchema {
    st_schema(ST_UPLOAD_NAME, ST_UPLOAD_ID)
}

pub(crate) fn st_file_deleted_schema() -> TableSchema {
    st_schema(ST_FILE_DELETED_NAME, ST_FILE_DELETED_ID)
}

pub(crate) fn st_file_storage_schema() -> TableSchema {
    st_schema(ST_FILE_STORAGE_NAME, ST_FILE_STORAGE_ID)
}

/// The file tables are reachable from module code only through the file syscalls.
pub(super) fn is_file_table(table: TableId) -> bool {
    matches!(
        table,
        ST_FILE_ID | ST_FILE_STAGED_ID | ST_UPLOAD_ID | ST_FILE_DELETED_ID | ST_FILE_STORAGE_ID
    )
}

/// The indexes of [`is_file_table`] tables, as assigned in `INDEX_IDS`.
pub(super) fn is_file_index(index: IndexId) -> bool {
    matches!(index, IndexId(39..=44))
}
