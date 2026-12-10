use std::{
    collections::BTreeMap,
    io::{self, Read as _},
    path::{Path, PathBuf},
};

use spacetimedb_durability::TxOffset;
use spacetimedb_fs_utils::{compression::CompressReader, dir_trie::DirTrie};
use spacetimedb_lib::{bsatn, Identity};
use spacetimedb_paths::server::SnapshotDirPath;
use spacetimedb_primitives::TableId;
use spacetimedb_sats::{Deserialize, Serialize};
use spacetimedb_table::{
    page::Page,
    page_pool::PagePool,
    tiered::{self, BlobMap, ObjectKey, SnapshotObjectReader},
};

use crate::{
    common, remote::RawObjectProvider, BlobEntry, ObjectType, ParentRepo, SnapshotError, SnapshotReadKindMetrics,
    TableEntry, TablePages, CURRENT_MODULE_ABI_VERSION, MAGIC, ZERO_HASH_DENOTING_ABSENT_PAGE,
};

pub const SNAPSHOT_VERSION: u8 = 0;

#[derive(Clone, Serialize, Deserialize)]
pub struct Snapshot {
    /// A magic number: must be equal to [`MAGIC`].
    pub(crate) magic: [u8; 4],

    /// The snapshot version number. Must be equal to [`SNAPSHOT_VERSION`].
    pub(crate) version: u8,

    /// The identity of the snapshotted database.
    pub database_identity: Identity,
    /// The instance ID of the snapshotted database.
    pub replica_id: u64,

    /// ABI version of the module from which this snapshot was created, as [MAJOR, MINOR].
    ///
    /// As of this proposal, [7, 0].
    pub(crate) module_abi_version: [u16; 2],

    /// The transaction offset of the state this snapshot reflects.
    pub tx_offset: TxOffset,

    /// The hashes and reference counts of all objects in the blob store.
    pub(crate) blobs: Vec<BlobEntry>,

    /// For each table, its table ID followed by the hashes of all resident pages.
    ///
    /// It's necessary to store the table ID rather than relying on order
    /// because table IDs may be sparse (and will be, once we reserve a bunch of system table ids).
    pub(crate) tables: Vec<TableEntry>,
}

impl Snapshot {
    pub(super) const fn empty(database_identity: Identity, replica_id: u64, tx_offset: TxOffset) -> Self {
        Self {
            magic: MAGIC,
            version: SNAPSHOT_VERSION,
            database_identity,
            replica_id,
            module_abi_version: CURRENT_MODULE_ABI_VERSION,
            tx_offset,
            blobs: Vec::new(),
            tables: Vec::new(),
        }
    }

    pub(super) fn set_capture(&mut self, captured: tiered::Snapshot) -> Result<(), SnapshotError> {
        self.blobs = captured
            .blobs
            .into_iter()
            .map(|blob| {
                let uses = u32::try_from(blob.uses)
                    .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "V0 blob reference count out of range"))?;

                Ok(BlobEntry { hash: blob.hash, uses })
            })
            .collect::<io::Result<_>>()?;
        self.tables = captured
            .tables
            .into_iter()
            .map(|table| TableEntry {
                table_id: table.id,
                pages: table
                    .pages
                    .into_iter()
                    .map(|page| page.map_or(ZERO_HASH_DENOTING_ABSENT_PAGE, |page| page.hash.into()))
                    .collect(),
            })
            .collect();

        Ok(())
    }

    pub fn objects(&self) -> impl Iterator<Item = ObjectKey> {
        self.blobs.iter().map(|entry| ObjectKey::from(entry.hash)).chain(
            self.tables
                .iter()
                .flat_map(|table| table.present_pages().map(Into::into)),
        )
    }

    /// Obtain an iterator over the [`PathBuf`]s of all objects
    pub fn files<'a>(&'a self, repo: &'a SnapshotRepo) -> impl Iterator<Item = (blake3::Hash, PathBuf)> + 'a {
        self.objects().map(|key| (key.into(), repo.file_path(key)))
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

    pub fn total_objects(&self) -> usize {
        self.blobs.len()
            + self
                .tables
                .iter()
                .map(|table| table.present_pages().count())
                .sum::<usize>()
    }

    pub(super) fn reconstruct_blobs(
        &self,
        repo: &(impl SnapshotObjectReader + ?Sized),
        metrics: &mut SnapshotReadKindMetrics,
    ) -> Result<BlobMap, SnapshotError> {
        common::reconstruct_blob_store(
            self.blobs.iter().map(|entry| (entry.hash, u64::from(entry.uses))),
            repo,
            metrics,
        )
    }

    pub(super) fn reconstruct_tables(
        &self,
        repo: &(impl SnapshotObjectReader + ?Sized),
        page_pool: &PagePool,
        metrics: &mut SnapshotReadKindMetrics,
    ) -> Result<BTreeMap<TableId, TablePages>, SnapshotError> {
        // V0 encodes empty slots as the all-zero hash, so map absent pages to
        // `None` here.
        let slots = self.tables.iter().map(|table| {
            (
                table.table_id,
                table
                    .pages
                    .iter()
                    .map(|&hash| (hash != ZERO_HASH_DENOTING_ABSENT_PAGE).then_some(hash)),
            )
        });

        common::reconstruct_tables(slots, repo, page_pool, metrics)
    }

    pub(super) fn repo(&self, dir: &SnapshotDirPath) -> io::Result<SnapshotRepo> {
        SnapshotRepo::open(dir)
    }
}

#[derive(Clone)]
pub struct SnapshotRepo {
    root: SnapshotDirPath,
    pub(super) inner: DirTrie,
}

impl SnapshotRepo {
    pub fn open(dir: &SnapshotDirPath) -> io::Result<Self> {
        DirTrie::open(dir.objects().0).map(|inner| Self {
            root: dir.clone(),
            inner,
        })
    }

    pub fn root(&self) -> &Path {
        self.inner.root()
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
        self.inner.file_path(key.as_bytes())
    }

    pub(crate) fn parent(&self) -> Result<Option<ParentRepo>, SnapshotError> {
        common::parent_repo(&self.root)
    }

    pub(super) fn verify_existing_object(&self, key: ObjectKey) -> io::Result<()> {
        let mut reader = self.object_reader(key)?;

        // Page addresses hash the decoded page. Blob addresses hash the raw blob bytes.
        let matches_key = match key {
            ObjectKey::Page(hash) => {
                let mut bytes = Vec::new();
                reader.read_to_end(&mut bytes)?;
                PagePool::new(Some(size_of::<Page>()))
                    .take_deserialize_from(&bytes)
                    .is_ok_and(|page| page.content_hash().as_bytes() == hash.as_bytes())
            }
            ObjectKey::Blob(hash) => {
                let mut hasher = blake3::Hasher::new();
                hasher.update_reader(reader)?.finalize().as_bytes() == hash.as_bytes()
            }
        };

        if !matches_key {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("{} contains a different object", self.file_path(key).display()),
            ));
        }

        Ok(())
    }

    pub(super) async fn untyped_object_reader(
        &self,
        hash: blake3::Hash,
    ) -> io::Result<<Self as RawObjectProvider>::Reader> {
        tokio::fs::File::open(self.inner.file_path(hash.as_bytes()))
            .await
            .map(tokio::io::BufReader::new)
    }
}

impl RawObjectProvider for SnapshotRepo {
    type Reader = <DirTrie as RawObjectProvider>::Reader;

    fn raw_object_reader(&self, key: ObjectKey) -> impl Future<Output = io::Result<Self::Reader>> + Send {
        self.inner.raw_object_reader(key)
    }
}

impl SnapshotObjectReader for SnapshotRepo {
    type Reader = CompressReader;

    fn object_reader(&self, key: ObjectKey) -> io::Result<Self::Reader> {
        self.inner.open_entry_reader(key.as_bytes())
    }
}
