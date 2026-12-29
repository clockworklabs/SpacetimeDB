use std::{collections::BTreeMap, path::PathBuf};

use spacetimedb_durability::TxOffset;
use spacetimedb_lib::{
    bsatn,
    de::{self, Deserializer},
    ser::Serializer,
    Identity,
};
use spacetimedb_primitives::TableId;
use spacetimedb_sats::{Deserialize, Serialize};
use spacetimedb_table::{
    blob_store::BlobHash,
    page::PageMetadata,
    page_pool::PagePool,
    tiered::{BlobMap, ObjectKey, PageHash, SnapshotObjectReader},
};

use crate::{
    common, v1::SnapshotRepo, ObjectType, SnapshotError, SnapshotReadKindMetrics, TablePages,
    CURRENT_MODULE_ABI_VERSION, MAGIC,
};

pub const SNAPSHOT_VERSION: u8 = 2;

#[derive(Clone, Copy)]
struct Version;

impl Serialize for Version {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(SNAPSHOT_VERSION)
    }
}

impl<'de> Deserialize<'de> for Version {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let version = u8::deserialize(deserializer)?;
        if version != SNAPSHOT_VERSION {
            return Err(de::Error::custom(format!(
                "snapshot manifest version mismatch: expected {SNAPSHOT_VERSION}, encountered: {version}"
            )));
        }

        Ok(Self)
    }
}

/// V2 snapshot manifest.
///
/// Adds page metadata, blob references and pin counts needed for lazy loading.
/// The storage format remains unchanged from V1 (separate page and object
/// namespaces).
#[derive(Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub(crate) magic: [u8; 4],
    version: Version,
    pub database_identity: Identity,
    pub replica_id: u64,
    pub(crate) module_abi_version: [u16; 2],
    pub tx_offset: TxOffset,
    pub blobs: Vec<BlobEntry>,
    pub tables: Vec<TableEntry>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct BlobEntry {
    pub hash: BlobHash,
    /// Uncompressed size of the blob.
    pub size_bytes: u64,
    pub uses: u64,
    pub memory_pins: u64,
    pub disk_pins: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct TableEntry {
    pub table_id: TableId,
    /// Slots are indexed by the original page index.
    pub pages: Vec<Option<PageEntry>>,
    /// Sum of all blobs referenced by this table.
    /// Each reference is counted, without deduplication.
    pub blob_bytes: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct PageEntry {
    pub hash: blake3::Hash,
    pub metadata: PageMetadata,
    /// Sorted blob hashes and their uses on this page.
    pub blob_refs: Vec<(BlobHash, u16)>,
}

impl Snapshot {
    pub(super) fn empty(database_identity: Identity, replica_id: u64, tx_offset: TxOffset) -> Self {
        Self {
            magic: MAGIC,
            version: Version,
            database_identity,
            replica_id,
            module_abi_version: CURRENT_MODULE_ABI_VERSION,
            tx_offset,
            blobs: Vec::new(),
            tables: Vec::new(),
        }
    }

    pub(super) fn set_capture(&mut self, captured: spacetimedb_table::tiered::Snapshot) {
        self.blobs = captured
            .blobs
            .into_iter()
            .map(|blob| BlobEntry {
                hash: blob.hash,
                size_bytes: blob.size_bytes,
                uses: blob.uses,
                memory_pins: blob.memory_pins,
                disk_pins: blob.disk_pins,
            })
            .collect();

        self.tables = captured
            .tables
            .into_iter()
            .map(|table| TableEntry {
                table_id: table.id,
                blob_bytes: table.blob_bytes,
                pages: table
                    .pages
                    .into_iter()
                    .map(|page| {
                        page.map(|page| PageEntry {
                            hash: page.hash.into(),
                            metadata: page.metadata,
                            blob_refs: page.blob_refs.as_slice().to_vec(),
                        })
                    })
                    .collect(),
            })
            .collect();
    }

    pub fn files<'a>(&'a self, repo: &'a SnapshotRepo) -> impl Iterator<Item = (blake3::Hash, PathBuf)> {
        self.objects().map(|key| (key.into(), repo.file_path(key)))
    }

    pub fn objects(&self) -> impl Iterator<Item = ObjectKey> {
        self.blobs
            .iter()
            .map(|entry| ObjectKey::from(entry.hash))
            .chain(self.page_hashes().map(|hash| {
                // SAFETY: The manifest identifies this hash as a page address.
                unsafe { PageHash::from_blake3(hash) }.into()
            }))
    }

    pub(super) fn page_hashes(&self) -> impl Iterator<Item = blake3::Hash> + '_ {
        self.tables
            .iter()
            .flat_map(|table| table.pages.iter().flatten().map(|page| page.hash))
    }

    pub fn total_objects(&self) -> usize {
        self.blobs.len() + self.page_hashes().count()
    }

    pub fn write_snapshot_file(self, repo: &SnapshotRepo, overwrite: bool) -> Result<(), SnapshotError> {
        let path = repo.snapshot_file(self.tx_offset);
        let snapshot_bsatn = bsatn::to_vec(&self).map_err(|cause| SnapshotError::Serialize {
            ty: ObjectType::Snapshot,
            cause,
        })?;

        common::write_snapshot_file(path, &snapshot_bsatn, overwrite)
    }

    pub(super) fn reconstruct_blobs(
        &self,
        repo: &(impl SnapshotObjectReader + ?Sized),
        metrics: &mut SnapshotReadKindMetrics,
    ) -> Result<BlobMap, SnapshotError> {
        common::reconstruct_blob_store(self.blobs.iter().map(|entry| (entry.hash, entry.uses)), repo, metrics)
    }

    pub(super) fn reconstruct_tables(
        &self,
        repo: &(impl SnapshotObjectReader + ?Sized),
        page_pool: &PagePool,
        metrics: &mut SnapshotReadKindMetrics,
    ) -> Result<BTreeMap<TableId, TablePages>, SnapshotError> {
        let slots = self.tables.iter().map(|table| {
            (
                table.table_id,
                table.pages.iter().map(|page| page.as_ref().map(|page| page.hash)),
            )
        });

        common::reconstruct_tables(slots, repo, page_pool, metrics)
    }
}
