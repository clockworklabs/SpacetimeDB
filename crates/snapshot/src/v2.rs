//! Snapshot version 2: version 1 plus persisted indexes.
//!
//! The manifest gains an `indexes` section listing every persisted index and pointer map,
//! each as the root of a sorted [run](crate::run) of index pages.
//! Index pages live in their own `objects/indexes` directory, next to `pages` and `blobs`.
//! The manifest names only each run's root, so listing a snapshot's objects walks every run.

use std::{
    collections::BTreeMap,
    io,
    ops::Deref,
    path::{Path, PathBuf},
};

use spacetimedb_durability::TxOffset;
use spacetimedb_fs_utils::dir_trie::{CountCreated, DirTrie};
use spacetimedb_lib::{
    bsatn,
    de::{self, Deserializer},
    ser::Serializer,
    Identity,
};
use spacetimedb_paths::server::SnapshotDirPath;
use spacetimedb_primitives::{IndexId, TableId};
use spacetimedb_sats::{AlgebraicValue, Deserialize, Serialize};
use spacetimedb_table::{
    page_pool::PagePool,
    table::Table,
    tiered::{BlobMap, BlobScan, IndexPageHash, ObjectKey},
};

use crate::{
    common, remote::ObjectProvider, run, v0, BlobEntry, ObjectType, ParentRepo, SnapshotError, SnapshotReadKindMetrics,
    TableEntry, TablePages,
};

pub const SNAPSHOT_VERSION: u8 = 2;

/// What a [`PersistedIndex`] holds the entries of.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum IndexTarget {
    /// The index with this ID.
    Index(IndexId),
    /// The table's pointer map.
    PointerMap,
}

/// How a [`PersistedIndex`] stores its entries.
///
/// A sum type, so that other kinds of index can add variants without a new snapshot version.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum IndexData {
    /// A sorted run, by the hash of its root page. `None` is an empty index.
    SortedRun(Option<blake3::Hash>),
}

impl IndexData {
    /// Returns the root page of this index's run, or `None` if the index is empty.
    pub fn root(&self) -> Option<IndexPageHash> {
        match self {
            Self::SortedRun(root) => root.map(|hash| IndexPageHash::from_bytes(*hash.as_bytes())),
        }
    }

    pub fn from_root(root: Option<IndexPageHash>) -> Self {
        Self::SortedRun(root.map(blake3::Hash::from))
    }
}

/// An index or pointer map of a table, as persisted in a snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedIndex {
    pub table_id: TableId,
    pub target: IndexTarget,
    /// The [`run::FORMAT_VERSION`] this index was written with.
    pub format_version: u32,
    pub data: IndexData,
}

#[derive(Clone)]
pub struct Snapshot {
    base: v0::Snapshot,
    /// Every persisted index and pointer map, of every tiered table.
    pub(crate) indexes: Vec<PersistedIndex>,
}

/// The manifest's encoding: version 1's fields, then `indexes`.
#[derive(Serialize)]
struct SnapshotRef<'a> {
    magic: [u8; 4],
    version: u8,
    database_identity: Identity,
    replica_id: u64,
    module_abi_version: [u16; 2],
    tx_offset: TxOffset,
    blobs: &'a [BlobEntry],
    tables: &'a [TableEntry],
    indexes: &'a [PersistedIndex],
}

/// The owned form of [`SnapshotRef`], for decoding.
#[derive(Deserialize)]
struct SnapshotOwned {
    magic: [u8; 4],
    version: u8,
    database_identity: Identity,
    replica_id: u64,
    module_abi_version: [u16; 2],
    tx_offset: TxOffset,
    blobs: Vec<BlobEntry>,
    tables: Vec<TableEntry>,
    indexes: Vec<PersistedIndex>,
}

impl Snapshot {
    pub(super) fn new(mut base: v0::Snapshot) -> Self {
        base.version = self::SNAPSHOT_VERSION;
        assert!(base.blobs.is_empty());
        assert!(base.tables.is_empty());
        Self {
            base,
            indexes: Vec::new(),
        }
    }

    pub(super) fn tx_offset_mut(&mut self) -> &mut TxOffset {
        &mut self.base.tx_offset
    }

    pub(super) fn database_identity_mut(&mut self) -> &mut Identity {
        &mut self.base.database_identity
    }

    #[cfg(test)]
    pub fn get_mut(&mut self) -> &mut v0::Snapshot {
        &mut self.base
    }

    /// Returns `base` as a version 2 manifest with `indexes`, for tests converting between versions.
    #[cfg(test)]
    pub fn from_parts(mut base: v0::Snapshot, indexes: Vec<PersistedIndex>) -> Self {
        base.version = self::SNAPSHOT_VERSION;
        Self { base, indexes }
    }

    /// The persisted indexes and pointer maps.
    pub fn indexes(&self) -> &[PersistedIndex] {
        &self.indexes
    }

    /// The roots of every non-empty run.
    pub fn index_roots(&self) -> impl Iterator<Item = IndexPageHash> + '_ {
        self.indexes.iter().filter_map(|index| index.data.root())
    }

    /// The objects the manifest names: blobs, pages, and the root page of each run.
    ///
    /// The other pages of each run are found by walking it from its root; see [`Self::objects`].
    pub fn listed_objects(&self) -> impl Iterator<Item = ObjectKey> + '_ {
        self.base.objects().chain(self.index_roots().map(ObjectKey::Index))
    }

    /// Every object of this snapshot, walking each run in `repo` from its root.
    ///
    /// Fails if an index page is missing from `repo` or corrupt.
    pub fn objects(&self, repo: &SnapshotRepo) -> Result<Vec<ObjectKey>, SnapshotError> {
        let mut objects: Vec<ObjectKey> = self.base.objects().collect();
        for root in self.index_roots() {
            repo.walk_run(root, |hash| objects.push(ObjectKey::Index(hash)))?;
        }
        Ok(objects)
    }

    /// The number of objects the manifest names, counting each run once, by its root.
    pub fn total_listed_objects(&self) -> usize {
        self.base.total_objects() + self.index_roots().count()
    }

    pub fn files(&self, repo: &SnapshotRepo) -> Result<Vec<(blake3::Hash, PathBuf)>, SnapshotError> {
        Ok(self
            .objects(repo)?
            .into_iter()
            .map(|key| (key.into(), repo.file_path(key)))
            .collect())
    }

    /// Writes the blobs, table pages and index runs of this snapshot into `repo`,
    /// hardlinking them from `parent` when it holds them.
    ///
    /// Only a version 2 `parent` is used: a snapshot hardlinks objects only within a version.
    pub(super) fn write_objects<'db, 'a>(
        &mut self,
        repo: &SnapshotRepo,
        parent: Option<&ParentRepo>,
        tables: impl Iterator<Item = &'db mut Table>,
        blobs: BlobScan<'a>,
        counter: &mut CountCreated,
    ) -> Result<(), SnapshotError> {
        let parent = parent.and_then(|parent| match parent {
            ParentRepo::V2(parent) => Some(parent),
            ParentRepo::V0(_) | ParentRepo::V1(_) => None,
        });
        common::write_blobs(
            &repo.blobs,
            parent.map(|parent| &parent.blobs),
            |entry| self.base.blobs.push(entry),
            counter,
            blobs,
        )?;
        let mut tables: Vec<&'db mut Table> = tables.collect();
        common::write_tables(
            &repo.pages,
            parent.map(|parent| &parent.pages),
            |entry| self.base.tables.push(entry),
            counter,
            tables.iter_mut().map(|table| &mut **table),
        )?;
        for table in tables {
            write_table_indexes(repo, parent, table, counter, |index| self.indexes.push(index))?;
        }

        Ok(())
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
}

impl Deref for Snapshot {
    type Target = v0::Snapshot;

    fn deref(&self) -> &Self::Target {
        &self.base
    }
}

impl Serialize for Snapshot {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let base = &self.base;
        SnapshotRef {
            magic: base.magic,
            version: base.version,
            database_identity: base.database_identity,
            replica_id: base.replica_id,
            module_abi_version: base.module_abi_version,
            tx_offset: base.tx_offset,
            blobs: &base.blobs,
            tables: &base.tables,
            indexes: &self.indexes,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Snapshot {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let owned = SnapshotOwned::deserialize(deserializer)?;
        if owned.version != self::SNAPSHOT_VERSION {
            return Err(de::Error::custom(format!(
                "snapshot manifest version mismatch: expected {}, encountered: {}",
                self::SNAPSHOT_VERSION,
                owned.version
            )));
        }

        Ok(Self {
            base: v0::Snapshot {
                magic: owned.magic,
                version: owned.version,
                database_identity: owned.database_identity,
                replica_id: owned.replica_id,
                module_abi_version: owned.module_abi_version,
                tx_offset: owned.tx_offset,
                blobs: owned.blobs,
                tables: owned.tables,
            },
            indexes: owned.indexes,
        })
    }
}

pub struct SnapshotRepo {
    root: SnapshotDirPath,
    pub(super) pages: DirTrie,
    pub(super) blobs: DirTrie,
    pub(super) indexes: DirTrie,
}

impl SnapshotRepo {
    pub fn open(dir: &SnapshotDirPath) -> io::Result<Self> {
        let objects = dir.objects();
        Ok(Self {
            root: dir.clone(),
            pages: DirTrie::open(objects.pages().0)?,
            blobs: DirTrie::open(objects.blobs().0)?,
            indexes: DirTrie::open(objects.indexes().0)?,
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
        common::reconstruct_blob_store(&manifest.blobs, &self.blobs, metrics)
    }

    pub fn reconstruct_tables(
        &self,
        manifest: &Snapshot,
        page_pool: &PagePool,
        metrics: &mut SnapshotReadKindMetrics,
    ) -> Result<BTreeMap<TableId, TablePages>, SnapshotError> {
        common::reconstruct_tables(&manifest.tables, &self.pages, page_pool, metrics)
    }

    pub fn file_path(&self, key: ObjectKey) -> PathBuf {
        match key {
            ObjectKey::Blob(hash) => self.blobs.file_path(hash.as_bytes()),
            ObjectKey::Page(hash) => self.pages.file_path(hash.as_bytes()),
            ObjectKey::Index(hash) => self.indexes.file_path(hash.as_bytes()),
        }
    }

    /// Returns the bytes of the index page `hash`, decompressed if needed.
    /// The caller checks them against `hash`.
    pub(crate) fn read_index_page(&self, hash: IndexPageHash) -> io::Result<Vec<u8>> {
        self.indexes.read_entry(hash.as_bytes())
    }

    /// Calls `visit` on every page of the run rooted at `root`, parents before children,
    /// checking each page's hash.
    pub(crate) fn walk_run(
        &self,
        root: IndexPageHash,
        mut visit: impl FnMut(IndexPageHash),
    ) -> Result<(), SnapshotError> {
        run::walk_pages(root, |hash| self.read_index_page(hash), |hash, _| visit(hash))
            .map_err(|e| index_read_error(e, self.indexes.root()))
    }

    pub(crate) fn parent(&self) -> Result<Option<ParentRepo>, SnapshotError> {
        common::parent_repo(&self.root)
    }

    pub(super) async fn untyped_object_reader(
        &self,
        hash: blake3::Hash,
    ) -> io::Result<<Self as ObjectProvider>::Reader> {
        let open = |trie: &DirTrie| {
            let path = trie.file_path(hash.as_bytes());
            async move { tokio::fs::File::open(path).await.map(tokio::io::BufReader::new) }
        };
        let (pages, blobs, indexes) =
            futures::future::join3(open(&self.pages), open(&self.blobs), open(&self.indexes)).await;

        let mut found = Vec::new();
        let mut error = None;
        for (kind, result) in [("page", pages), ("blob", blobs), ("index page", indexes)] {
            match result {
                Ok(reader) => found.push((kind, reader)),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => {
                    error.get_or_insert(io::Error::new(e.kind(), format!("failed to open {kind} {hash}: {e}")));
                }
            }
        }
        match found.len() {
            1 => Ok(found.pop().unwrap().1),
            0 => Err(error.unwrap_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("object {hash} not found in repository"),
                )
            })),
            _ => {
                let kinds: Vec<_> = found.iter().map(|(kind, _)| *kind).collect();
                Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{hash} resolves to more than one object: {kinds:?}"),
                ))
            }
        }
    }
}

/// Persists every index of `table`, and its pointer map if it has one, as runs in `repo`,
/// and hands each to `on_index`. Only tiered tables are persisted.
///
/// A run recorded as unmodified is reused if it is empty or `parent` holds its root,
/// hardlinking its pages from `parent`. Otherwise a new run is written from the in-memory entries,
/// and recorded as unmodified.
///
/// A table with an index that cannot be persisted, such as a hash index, gets no persisted indexes,
/// so restore rebuilds all of them from its rows.
fn write_table_indexes(
    repo: &SnapshotRepo,
    parent: Option<&SnapshotRepo>,
    table: &mut Table,
    counter: &mut CountCreated,
    mut on_index: impl FnMut(PersistedIndex),
) -> Result<(), SnapshotError> {
    if !table.is_tiered() {
        return Ok(());
    }
    if table.indexes.values().any(|index| index.iter_entries().is_none()) {
        log::debug!(
            "not persisting the indexes of table {}: it has an index that cannot be persisted",
            table.schema.table_id
        );
        return Ok(());
    }
    let table_id = table.schema.table_id;
    let persisted = |target, root| PersistedIndex {
        table_id,
        target,
        format_version: run::FORMAT_VERSION,
        data: IndexData::from_root(root),
    };

    let mut index_roots = Vec::with_capacity(table.indexes.len());
    for (&index_id, index) in &table.indexes {
        let reused = table
            .unmodified_index_run(index_id)
            .filter(|&root| reuse_run(repo, parent, root, counter));
        let root = match reused {
            Some(root) => root,
            None => {
                let entries = index.iter_entries().expect("checked that every index can be persisted");
                write_run(repo, parent, entries.map(|(key, ptr)| (key, ptr.0)), counter)?
            }
        };
        on_index(persisted(IndexTarget::Index(index_id), root));
        index_roots.push((index_id, root));
    }
    for (index_id, root) in index_roots {
        table.set_unmodified_index_run(index_id, root);
    }

    if let Some(entries) = table.pointer_map_entries() {
        let reused = table
            .unmodified_pointer_map_run()
            .filter(|&root| reuse_run(repo, parent, root, counter));
        let root = match reused {
            Some(root) => root,
            None => {
                let entries = entries.into_iter().map(|(hash, row)| (AlgebraicValue::U64(hash), row));
                write_run(repo, parent, entries, counter)?
            }
        };
        on_index(persisted(IndexTarget::PointerMap, root));
        table.set_unmodified_pointer_map_run(root);
    }

    Ok(())
}

/// Writes `entries`, in physical-key order, as a run in `repo`, hardlinking each page from `parent`
/// if it holds it, and returns the run's root.
///
/// Each page is stored after the pages it points to.
fn write_run(
    repo: &SnapshotRepo,
    parent: Option<&SnapshotRepo>,
    entries: impl Iterator<Item = (AlgebraicValue, u64)>,
    counter: &mut CountCreated,
) -> Result<Option<IndexPageHash>, SnapshotError> {
    let mut writer = run::RunWriter::new(|hash: IndexPageHash, page: &[u8]| {
        repo.indexes
            .hardlink_or_write(
                parent.map(|parent| &parent.indexes),
                hash.as_bytes(),
                || Ok(page),
                counter,
            )
            .map_err(|cause| SnapshotError::WriteObject {
                ty: ObjectType::Index(hash.into()),
                dest_repo: repo.indexes.root().to_path_buf(),
                source_repo: parent.map(|parent| parent.indexes.root().to_path_buf()),
                cause,
            })
    });
    for (key, row) in entries {
        writer.push(key, row)?;
    }
    writer.finish()
}

/// Hardlinks every page of the run rooted at `root` from `parent` into `repo`.
///
/// Returns whether `repo` now holds the whole run, which it does trivially for an empty run.
/// Returns `false` if there is no `parent` or it lacks a page, and the caller then writes a new run.
///
/// A stored page means every page under it is stored, so checking the root is enough to decide,
/// but each page must still be linked. Directory pages are read to find their children.
/// All leaves of a run are at the same depth, so leaves are linked without being read.
fn reuse_run(
    repo: &SnapshotRepo,
    parent: Option<&SnapshotRepo>,
    root: Option<IndexPageHash>,
    counter: &mut CountCreated,
) -> bool {
    let Some(root) = root else {
        return true;
    };
    let Some(parent) = parent else {
        return false;
    };
    if !parent.indexes.contains_entry(root.as_bytes()) {
        return false;
    }

    let link = |hash: IndexPageHash, counter: &mut CountCreated| -> io::Result<bool> {
        if repo.indexes.contains_entry(hash.as_bytes()) {
            return Ok(true);
        }
        let linked = repo.indexes.try_hardlink_from(&parent.indexes, hash.as_bytes())?;
        if linked {
            counter.objects_hardlinked += 1;
        }
        Ok(linked)
    };

    let mut stack = vec![(root, 0u32)];
    let mut leaf_depth = None;
    // Each iteration links one page, and a run is finite.
    while let Some((hash, depth)) = stack.pop() {
        assert!(depth < run::LEVELS_MAX);
        match link(hash, counter) {
            Ok(true) => {}
            Ok(false) => return false,
            Err(e) => {
                log::warn!("failed to hardlink index page {hash:?} of a reused run, writing a new run: {e}");
                return false;
            }
        }
        if leaf_depth == Some(depth) {
            continue;
        }

        let children = repo.read_index_page(hash).map_err(|e| e.to_string()).and_then(|bytes| {
            let computed = IndexPageHash::hash_from_bytes(&bytes);
            if computed != hash {
                return Err(format!("hashes to {computed:?}"));
            }
            run::child_pages(&bytes)
        });
        let children = match children {
            Ok(children) => children,
            Err(e) => {
                log::warn!("failed to read index page {hash:?} of a reused run, writing a new run: {e}");
                return false;
            }
        };
        if children.is_empty() {
            assert!(
                leaf_depth.is_none_or(|leaf_depth| leaf_depth == depth),
                "all leaves are at one depth"
            );
            leaf_depth = Some(depth);
        }
        stack.extend(children.into_iter().rev().map(|child| (child, depth + 1)));
    }
    true
}

/// Converts an error reading a run from the index trie at `repo` into a [`SnapshotError`].
pub(crate) fn index_read_error(error: run::RunReadError<io::Error>, repo: &Path) -> SnapshotError {
    let repo = repo.to_path_buf();
    match error {
        run::RunReadError::Read(hash, cause) => SnapshotError::read_object(ObjectType::Index(hash.into()), repo, cause),
        run::RunReadError::HashMismatch { expected, computed } => SnapshotError::hash_mismatch(
            ObjectType::Index(expected.into()),
            *expected.as_bytes(),
            *computed.as_bytes(),
            repo,
        ),
        run::RunReadError::Malformed(hash, reason) => SnapshotError::read_object(
            ObjectType::Index(hash.into()),
            repo,
            io::Error::new(io::ErrorKind::InvalidData, reason),
        ),
    }
}

impl ObjectProvider for SnapshotRepo {
    type Reader = <DirTrie as ObjectProvider>::Reader;

    fn object_reader(&self, key: ObjectKey) -> impl Future<Output = io::Result<Self::Reader>> + Send {
        match key {
            ObjectKey::Page(_) => self.pages.object_reader(key),
            ObjectKey::Blob(_) => self.blobs.object_reader(key),
            ObjectKey::Index(_) => self.indexes.object_reader(key),
        }
    }
}
