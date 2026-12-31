use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

use futures::future;
use spacetimedb_durability::TxOffset;
use spacetimedb_fs_utils::dir_trie::{CountCreated, DirTrie};
use spacetimedb_lib::{bsatn, Identity};
use spacetimedb_paths::server::SnapshotDirPath;
use spacetimedb_primitives::TableId;
use spacetimedb_sats::{de, ser::Serializer, Deserialize, Serialize};
use spacetimedb_table::{
    blob_store::BlobHash,
    page::PageMetadata,
    page_pool::PagePool,
    table::Table,
    tiered::{BlobMap, BlobSet, EvictionPolicy, ObjectKey, PageHash},
};

use crate::{
    common, remote::ObjectProvider, v0, ObjectType, ParentRepo, SnapshotError, SnapshotReadKindMetrics, TableEntry,
    TablePages, ZERO_HASH_DENOTING_ABSENT_PAGE,
};

pub const SNAPSHOT_VERSION: u8 = 1;

#[derive(Clone)]
struct Version;

impl Serialize for Version {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        SNAPSHOT_VERSION.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Version {
    fn deserialize<D: de::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let version = u8::deserialize(deserializer)?;
        if version != SNAPSHOT_VERSION {
            return Err(de::Error::custom(format!(
                "snapshot manifest version mismatch: expected {SNAPSHOT_VERSION}, encountered {version}"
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
    pub blobs: Vec<BlobEntryV1>,
    pub tables: Vec<TableEntryV1>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct TableEntryV1 {
    pub table_id: TableId,
    /// Slots are indexed by the original page index. Absent pages retain their slots.
    pub pages: Vec<Option<PageEntryV1>>,
    /// Logical bytes used by this table's references to blobs.
    pub blob_store_bytes: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct PageEntryV1 {
    pub hash: blake3::Hash,
    pub metadata: PageMetadata,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct BlobEntryV1 {
    pub hash: BlobHash,
    /// Uncompressed payload length.
    pub size_bytes: u64,
    /// Reference count across the captured tables.
    pub uses: u64,
    pub memory_pins: u64,
    pub disk_pins: u64,
}

#[derive(Default)]
struct BlobCounts {
    uses: u64,
    memory_pins: u64,
    disk_pins: u64,
}

impl Snapshot {
    pub(super) fn new(manifest: v0::Snapshot) -> Self {
        assert!(manifest.tables.is_empty());
        assert!(manifest.blobs.is_empty());
        Self {
            magic: manifest.magic,
            version: Version,
            database_identity: manifest.database_identity,
            replica_id: manifest.replica_id,
            module_abi_version: manifest.module_abi_version,
            tx_offset: manifest.tx_offset,
            blobs: Vec::new(),
            tables: Vec::new(),
        }
    }

    pub(super) fn tx_offset_mut(&mut self) -> &mut TxOffset {
        &mut self.tx_offset
    }

    pub fn files<'a>(&'a self, repo: &'a SnapshotRepo) -> impl Iterator<Item = (blake3::Hash, PathBuf)> {
        self.objects().map(|key| (key.into(), repo.file_path(key)))
    }

    fn present_pages(&self) -> impl Iterator<Item = PageHash> {
        self.tables.iter().flat_map(|table| {
            table.pages.iter().flatten().map(|entry| {
                // SAFETY: This entry describes a page in the manifest.
                unsafe { PageHash::from_blake3(entry.hash) }
            })
        })
    }

    pub fn objects(&self) -> impl Iterator<Item = ObjectKey> {
        self.blobs
            .iter()
            .map(|entry| entry.hash.into())
            .chain(self.present_pages().map(Into::into))
    }

    pub(super) fn write_objects<'db>(
        &mut self,
        repo: &SnapshotRepo,
        parent: Option<&ParentRepo>,
        tables: impl Iterator<Item = &'db mut Table>,
        blobs: &BlobSet,
        counter: &mut CountCreated,
    ) -> Result<(), SnapshotError> {
        let (parent_pages, parent_blobs) = match parent {
            None => (None, None),
            Some(ParentRepo::V0(parent)) => (Some(&parent.inner), Some(&parent.inner)),
            Some(ParentRepo::V1(parent)) => (Some(&parent.pages), Some(&parent.blobs)),
        };

        let mut blob_counts = BTreeMap::<BlobHash, BlobCounts>::new();
        for table in tables {
            let row_size = table.row_size();
            let policy = table.eviction_policy();
            let pages = table.capture_snapshot_pages(
                |hash, page| {
                    let bytes = || bsatn::to_vec(page).map_err(io::Error::other);
                    write_object(&repo.pages, parent_pages, ObjectType::Page(hash), bytes, counter)?;
                    let metadata = page.metadata(row_size);
                    Ok::<_, SnapshotError>(PageEntryV1 { hash, metadata })
                },
                |hash| {
                    let counts = blob_counts.entry(hash).or_default();
                    counts.uses += 1;
                    match policy {
                        EvictionPolicy::Never => counts.memory_pins += 1,
                        EvictionPolicy::Memory => counts.disk_pins += 1,
                        EvictionPolicy::Disk => {}
                    }
                },
            )?;
            self.tables.push(TableEntryV1 {
                table_id: table.schema.table_id,
                pages,
                blob_store_bytes: table.blob_store_bytes(),
            });
        }
        // Tables and blobs arrive in hash-map order. Sort them so the manifest is deterministic.
        self.tables.sort_unstable_by_key(|table| table.table_id);

        // Page faults during capture may evict blobs, which requires the
        // catalog write lock. Scan only after all page faults are complete.
        // Only blobs referenced by the captured tables are written.
        let scan = blobs.scan();
        for blob in scan.iter() {
            let Some(counts) = blob_counts.remove(&blob.hash) else {
                continue;
            };
            let bytes = || blob.data().map_err(io::Error::other);
            write_object(&repo.blobs, parent_blobs, ObjectType::Blob(blob.hash), bytes, counter)?;
            self.blobs.push(BlobEntryV1 {
                hash: blob.hash,
                size_bytes: blob.size(),
                uses: counts.uses,
                memory_pins: counts.memory_pins,
                disk_pins: counts.disk_pins,
            });
        }
        assert!(blob_counts.is_empty(), "referenced blob missing from store");
        self.blobs.sort_unstable_by_key(|blob| blob.hash);
        Ok(())
    }

    pub fn write_snapshot_file(self, repo: &SnapshotRepo, overwrite: bool) -> Result<(), SnapshotError> {
        let path = repo.root.snapshot_file(self.tx_offset);
        // Serialize and hash the in-memory `Snapshot` object.
        let snapshot_bsatn = bsatn::to_vec(&self).map_err(|cause| SnapshotError::Serialize {
            ty: ObjectType::Snapshot,
            cause,
        })?;
        common::write_snapshot_file(path, &snapshot_bsatn, overwrite)
    }

    pub(super) fn repo(&self, dir: &SnapshotDirPath) -> io::Result<SnapshotRepo> {
        SnapshotRepo::open(dir)
    }

    pub(super) fn database_identity_mut(&mut self) -> &mut Identity {
        &mut self.database_identity
    }

    pub fn total_objects(&self) -> usize {
        self.blobs.len() + self.present_pages().count()
    }
}

/// Write one object into `repo`, hardlinking it from `parent` when it's already there.
fn write_object<B: AsRef<[u8]>>(
    repo: &DirTrie,
    parent: Option<&DirTrie>,
    ty: ObjectType,
    contents: impl FnOnce() -> io::Result<B>,
    counter: &mut CountCreated,
) -> Result<(), SnapshotError> {
    let file_id = match &ty {
        ObjectType::Blob(hash) => &hash.data,
        ObjectType::Page(hash) => hash.as_bytes(),
        ObjectType::Snapshot => unreachable!("the snapshot file is not an object"),
    };
    repo.hardlink_or_write(parent, file_id, contents, counter)
        .map_err(|cause| SnapshotError::WriteObject {
            ty,
            dest_repo: repo.root().to_path_buf(),
            source_repo: parent.map(|src| src.root().to_path_buf()),
            cause,
        })
}

pub struct SnapshotRepo {
    root: SnapshotDirPath,
    pages: DirTrie,
    blobs: DirTrie,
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
        let blobs = manifest.blobs.iter().map(|entry| (&entry.hash, entry.uses));
        common::reconstruct_blob_store(blobs, &self.blobs, metrics)
    }

    pub fn reconstruct_tables(
        &self,
        manifest: &Snapshot,
        page_pool: &PagePool,
        metrics: &mut SnapshotReadKindMetrics,
    ) -> Result<BTreeMap<TableId, TablePages>, SnapshotError> {
        let tables = manifest.tables.iter().map(|table| TableEntry {
            table_id: table.table_id,
            pages: table
                .pages
                .iter()
                .map(|slot| slot.as_ref().map_or(ZERO_HASH_DENOTING_ABSENT_PAGE, |page| page.hash))
                .collect(),
        });
        common::reconstruct_tables(&tables.collect::<Vec<_>>(), &self.pages, page_pool, metrics)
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
    ) -> io::Result<<Self as ObjectProvider>::Reader> {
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

impl ObjectProvider for SnapshotRepo {
    type Reader = <DirTrie as ObjectProvider>::Reader;

    fn object_reader(&self, key: ObjectKey) -> impl Future<Output = io::Result<Self::Reader>> + Send {
        match key {
            ObjectKey::Page(_) => self.pages.object_reader(key),
            ObjectKey::Blob(_) => self.blobs.object_reader(key),
        }
    }
}
