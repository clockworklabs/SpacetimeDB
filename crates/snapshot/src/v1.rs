use std::{
    collections::BTreeMap,
    io,
    ops::Deref,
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
use spacetimedb_paths::server::{SnapshotDirPath, SnapshotFilePath};
use spacetimedb_primitives::TableId;
use spacetimedb_sats::{Deserialize, Serialize};
use spacetimedb_table::{
    page_pool::PagePool,
    tiered::{BlobMap, ObjectKey, PageHash, SnapshotObjectReader},
};

use crate::{common, remote::RawObjectProvider, v0, ObjectType, SnapshotError, SnapshotReadKindMetrics, TablePages};

pub const SNAPSHOT_VERSION: u8 = 1;

/// V1 snapshot manifest.
///
/// The manifest remains unchanged from V0.
/// The storage format uses separate namespaces for pages and blobs.
#[derive(Clone)]
pub struct Snapshot(v0::Snapshot);

impl Snapshot {
    pub(super) fn empty(database_identity: Identity, replica_id: u64, tx_offset: TxOffset) -> Self {
        let mut manifest = v0::Snapshot::empty(database_identity, replica_id, tx_offset);
        manifest.version = SNAPSHOT_VERSION;
        Self(manifest)
    }

    pub(super) fn tx_offset_mut(&mut self) -> &mut TxOffset {
        &mut self.0.tx_offset
    }

    pub(super) fn set_capture(&mut self, captured: spacetimedb_table::tiered::Snapshot) -> Result<(), SnapshotError> {
        self.0.set_capture(captured)
    }

    pub fn files<'a>(&'a self, repo: &'a SnapshotRepo) -> impl Iterator<Item = (blake3::Hash, PathBuf)> {
        self.objects().map(|key| (key.into(), repo.file_path(key)))
    }

    pub fn objects(&self) -> impl Iterator<Item = ObjectKey> {
        self.blobs
            .iter()
            .map(|entry| ObjectKey::from(entry.hash))
            .chain(self.page_hashes().map(ObjectKey::from))
    }

    fn page_hashes(&self) -> impl Iterator<Item = PageHash> + '_ {
        self.tables.iter().flat_map(|table| table.present_pages())
    }

    pub fn total_objects(&self) -> usize {
        self.blobs.len() + self.page_hashes().count()
    }

    pub fn write_snapshot_file(&self, repo: &SnapshotRepo, overwrite: bool) -> Result<(), SnapshotError> {
        let path = repo.root.snapshot_file(self.tx_offset);
        let snapshot_bsatn = bsatn::to_vec(self).map_err(|cause| SnapshotError::Serialize {
            ty: ObjectType::Snapshot,
            cause,
        })?;
        common::write_snapshot_file(path, &snapshot_bsatn, overwrite)
    }

    pub(super) fn database_identity_mut(&mut self) -> &mut Identity {
        &mut self.0.database_identity
    }
}

impl Deref for Snapshot {
    type Target = v0::Snapshot;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Serialize for Snapshot {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Snapshot {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let manifest = v0::Snapshot::deserialize(deserializer)?;
        if manifest.version != self::SNAPSHOT_VERSION {
            return Err(de::Error::custom(format!(
                "snapshot manifest version mismatch: expected {}, encountered: {}",
                self::SNAPSHOT_VERSION,
                manifest.version
            )));
        }

        Ok(Self(manifest))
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

    pub(super) fn snapshot_file(&self, offset: TxOffset) -> SnapshotFilePath {
        self.root.snapshot_file(offset)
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
