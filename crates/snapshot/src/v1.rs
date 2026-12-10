use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

use futures::future;
use spacetimedb_durability::TxOffset;
use spacetimedb_fs_utils::{compression::CompressReader, dir_trie::DirTrie};
use spacetimedb_lib::{
    bsatn,
    de::{self, Deserializer},
    ser::Serializer,
    Identity,
};
use spacetimedb_paths::server::SnapshotDirPath;
use spacetimedb_primitives::TableId;
use spacetimedb_sats::{Deserialize, Serialize};
use spacetimedb_table::{
    blob_store::BlobHash,
    page::PageMetadata,
    page_pool::PagePool,
    tiered::{BlobMap, ObjectKey, PageHash, SnapshotObjectReader},
};

use crate::{
    common, remote::RawObjectProvider, ObjectType, ParentRepo, SnapshotError, SnapshotReadKindMetrics, TablePages,
    CURRENT_MODULE_ABI_VERSION, MAGIC,
};

pub const SNAPSHOT_VERSION: u8 = 1;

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
        let path = repo.root.snapshot_file(self.tx_offset);
        let snapshot_bsatn = bsatn::to_vec(&self).map_err(|cause| SnapshotError::Serialize {
            ty: ObjectType::Snapshot,
            cause,
        })?;

        common::write_snapshot_file(path, &snapshot_bsatn, overwrite)
    }

    pub(super) fn repo(&self, dir: &SnapshotDirPath) -> io::Result<SnapshotRepo> {
        SnapshotRepo::open(dir)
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

#[derive(Clone)]
pub struct SnapshotRepo {
    root: SnapshotDirPath,
    pub(super) pages: DirTrie,
    pub(super) blobs: DirTrie,
}

impl SnapshotRepo {
    pub fn open(dir: &SnapshotDirPath) -> io::Result<Self> {
        let objects = dir.objects();
        let pages = DirTrie::open(objects.pages().0)?;
        let blobs = DirTrie::open(objects.blobs().0)?;

        Ok(Self {
            root: dir.clone(),
            pages,
            blobs,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root.0
    }

    pub fn reconstruct_blobs(
        &self,
        manifest: &Snapshot,
        metrics: &mut SnapshotReadKindMetrics,
    ) -> Result<BlobMap, SnapshotError> {
        manifest.reconstruct_blobs(self, metrics)
    }

    pub fn reconstruct_tables(
        &self,
        manifest: &Snapshot,
        page_pool: &PagePool,
        metrics: &mut SnapshotReadKindMetrics,
    ) -> Result<BTreeMap<TableId, TablePages>, SnapshotError> {
        manifest.reconstruct_tables(self, page_pool, metrics)
    }

    pub fn file_path(&self, key: ObjectKey) -> PathBuf {
        match key {
            ObjectKey::Blob(hash) => self.blobs.file_path(hash.as_bytes()),
            ObjectKey::Page(hash) => self.pages.file_path(hash.as_bytes()),
        }
    }

    pub(crate) fn parent(&self) -> Result<Option<ParentRepo>, SnapshotError> {
        common::parent_repo(&self.root)
    }

    pub(super) async fn untyped_object_reader(
        &self,
        hash: blake3::Hash,
    ) -> io::Result<<Self as RawObjectProvider>::Reader> {
        let reader = |trie: &DirTrie| {
            let path = trie.file_path(hash.as_bytes());
            async move { tokio::fs::File::open(path).await.map(tokio::io::BufReader::new) }
        };
        // Try both DirTries concurrently.
        match future::join(reader(&self.pages), reader(&self.blobs)).await {
            // The snapshot is corrupted -- the object is in both tries.
            (Ok(_), Ok(_)) => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{hash} resolves to both a page and a blob"),
            )),
            // Found a page.
            (Ok(page), _) => Ok(page),
            // Found a blob.
            (_, Ok(blob)) => Ok(blob),
            (Err(pages), Err(blobs)) => match (pages.kind(), blobs.kind()) {
                // Definitely not found.
                (io::ErrorKind::NotFound, io::ErrorKind::NotFound) => Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("object {hash} not found in repository"),
                )),
                // Not found in pages, some other error in blobs.
                // Report the blobs error.
                (io::ErrorKind::NotFound, kind) => Err(io::Error::new(
                    kind,
                    format!("failed to open reader for blob {hash}: {blobs}"),
                )),
                // Not found in blobs, some other error in pages.
                // Report the pages error.
                (kind, io::ErrorKind::NotFound) => Err(io::Error::new(
                    kind,
                    format!("failed to open reader for page {hash}: {pages}"),
                )),
                // Any error for both tries.
                // Aribtrarily report the pages error.
                _ => Err(pages),
            },
        }
    }
}

impl RawObjectProvider for SnapshotRepo {
    type Reader = <DirTrie as RawObjectProvider>::Reader;

    fn raw_object_reader(&self, key: ObjectKey) -> impl Future<Output = io::Result<Self::Reader>> + Send {
        match key {
            ObjectKey::Page(_) => self.pages.raw_object_reader(key),
            ObjectKey::Blob(_) => self.blobs.raw_object_reader(key),
        }
    }
}

impl SnapshotObjectReader for SnapshotRepo {
    type Reader = CompressReader;

    fn object_reader(&self, key: ObjectKey) -> io::Result<Self::Reader> {
        match key {
            ObjectKey::Page(_) => self.pages.open_entry_reader(key.as_bytes()),
            ObjectKey::Blob(_) => self.blobs.open_entry_reader(key.as_bytes()),
        }
    }
}
