//! Capturing version 2 snapshots: persisting and reusing index runs.

use std::collections::BTreeMap;

use spacetimedb_primitives::{ColId, ColList, IndexId};
use spacetimedb_sats::{product, AlgebraicType, AlgebraicValue, ProductType};
use spacetimedb_schema::schema::TableSchema;
use spacetimedb_table::{
    indexes::SquashedOffset,
    table_index::{IndexKind, TableIndex},
    tiered::{EvictionPolicy, IndexPageHash, TieredDatabaseStorage, TieredStorageConfig},
};
use tempfile::tempdir;

use super::*;

const TIERED: TableId = TableId(20);
const NOT_TIERED: TableId = TableId(21);
const WITH_HASH_INDEX: TableId = TableId(22);
const INDEX: IndexId = IndexId(1);
const HASH_INDEX: IndexId = IndexId(2);
const OFFSET: TxOffset = 100;

fn row_type() -> ProductType {
    ProductType::from([AlgebraicType::U64, AlgebraicType::String])
}

/// Returns a table of `(u64, string)` rows with a non-unique B-tree index on column 0,
/// and so a pointer map, plus an index of `kind` under `extra` if given.
fn new_table(
    id: TableId,
    policy: EvictionPolicy,
    storage: &TieredDatabaseStorage,
    extra: Option<(IndexId, IndexKind)>,
) -> Table {
    let mut schema = TableSchema::from_product_type(row_type());
    schema.table_id = id;
    let mut table = Table::new(
        schema.into(),
        SquashedOffset::COMMITTED_STATE,
        storage.pages().clone(),
        policy,
    );
    let indexes = [(INDEX, IndexKind::BTree)].into_iter().chain(extra);
    for (index_id, kind) in indexes {
        let index = TableIndex::new(&row_type(), ColList::from(ColId(0)), kind, false).unwrap();
        // SAFETY: The index was built for the table's row type.
        unsafe { table.add_index(index_id, index) };
    }
    table
}

struct Fixture {
    _temp: tempfile::TempDir,
    root: SnapshotsPath,
    repo: SnapshotRepository,
    storage: TieredDatabaseStorage,
    tables: Vec<Table>,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempdir().unwrap();
        let root = SnapshotsPath::from_path_unchecked(temp.path());
        let repo = SnapshotRepository::open(root.clone(), Identity::ZERO, 7).unwrap();
        let storage = TieredDatabaseStorage::empty(TieredStorageConfig::new_for_test());
        let tables = vec![
            new_table(TIERED, EvictionPolicy::Memory, &storage, None),
            new_table(NOT_TIERED, EvictionPolicy::Never, &storage, None),
            new_table(
                WITH_HASH_INDEX,
                EvictionPolicy::Memory,
                &storage,
                Some((HASH_INDEX, IndexKind::Hash)),
            ),
        ];
        let mut this = Self {
            _temp: temp,
            root,
            repo,
            storage,
            tables,
        };
        for i in 0..5000u64 {
            this.insert(product![i % 100, format!("row {i}")]);
        }
        this
    }

    fn insert(&mut self, row: spacetimedb_sats::ProductValue) {
        for table in &mut self.tables {
            table.insert(self.storage.blobs(), &row).unwrap();
        }
    }

    /// Captures and syncs a snapshot at `offset`, returning its manifest.
    fn capture(&mut self, offset: TxOffset) -> v2::Snapshot {
        let pending = self
            .repo
            .create_snapshot(self.tables.iter_mut(), self.storage.blobs().scan(), offset)
            .unwrap();
        pending.sync_all().unwrap();
        let file = self.root.snapshot_dir(offset).snapshot_file(offset);
        match Snapshot::read_from_file(&file).unwrap().0 {
            Snapshot::V2(manifest) => manifest,
            _ => panic!("capture writes version 2"),
        }
    }

    fn table(&self, id: TableId) -> &Table {
        self.tables.iter().find(|table| table.schema.table_id == id).unwrap()
    }

    fn repo_v2(&self, offset: TxOffset) -> v2::SnapshotRepo {
        v2::SnapshotRepo::open(&self.root.snapshot_dir(offset)).unwrap()
    }
}

/// Reads the run rooted at `root` from `repo`, with keys typed at `key_type`.
fn read_run(
    repo: &v2::SnapshotRepo,
    root: Option<IndexPageHash>,
    key_type: &AlgebraicType,
) -> Vec<(AlgebraicValue, u64)> {
    let mut entries = Vec::new();
    if let Some(root) = root {
        run::read_entries(
            root,
            key_type,
            |hash| repo.read_index_page(hash),
            |key, row| entries.push((key, row)),
        )
        .unwrap();
    }
    entries
}

fn roots(manifest: &v2::Snapshot) -> BTreeMap<(TableId, v2::IndexTarget), Option<IndexPageHash>> {
    manifest
        .indexes()
        .iter()
        .map(|index| ((index.table_id, index.target), index.data.root()))
        .collect()
}

#[test]
fn capture_persists_indexes_and_pointer_maps_of_tiered_tables() {
    let mut fixture = Fixture::new();
    let manifest = fixture.capture(OFFSET);

    // Only the tiered table with persistable indexes has persisted indexes.
    let roots = roots(&manifest);
    let targets: Vec<_> = roots.keys().copied().collect();
    assert_eq!(
        targets,
        [
            (TIERED, v2::IndexTarget::Index(INDEX)),
            (TIERED, v2::IndexTarget::PointerMap)
        ]
    );
    for index in manifest.indexes() {
        assert_eq!(index.format_version, run::FORMAT_VERSION);
    }

    // Each run holds exactly its in-memory structure's entries.
    let repo = fixture.repo_v2(OFFSET);
    let table = fixture.table(TIERED);
    let index = &table.indexes[&INDEX];
    let expected: Vec<_> = index.iter_entries().unwrap().map(|(key, ptr)| (key, ptr.0)).collect();
    assert_eq!(expected.len(), 5000);
    let root = roots[&(TIERED, v2::IndexTarget::Index(INDEX))];
    assert_eq!(read_run(&repo, root, index.key_type()), expected);

    let expected: Vec<_> = table
        .pointer_map_entries()
        .unwrap()
        .into_iter()
        .map(|(hash, row)| (AlgebraicValue::U64(hash), row))
        .collect();
    let root = roots[&(TIERED, v2::IndexTarget::PointerMap)];
    assert_eq!(read_run(&repo, root, &AlgebraicType::U64), expected);

    // The runs are bigger than one 64 KiB page, so they have directory pages,
    // and listing finds all their pages.
    let writable = Snapshot::V2(manifest.clone())
        .into_writable(&fixture.root.snapshot_dir(OFFSET))
        .unwrap();
    let index_pages = writable
        .objects()
        .unwrap()
        .into_iter()
        .filter(|key| matches!(key, ObjectKey::Index(_)))
        .count();
    assert!(index_pages > manifest.index_roots().count());

    // Capture recorded the runs as unmodified.
    assert_eq!(
        table.unmodified_index_run(INDEX),
        Some(roots[&(TIERED, v2::IndexTarget::Index(INDEX))])
    );
    assert_eq!(
        table.unmodified_pointer_map_run(),
        Some(roots[&(TIERED, v2::IndexTarget::PointerMap)])
    );
}

#[test]
fn unchanged_indexes_reuse_their_runs() {
    let mut fixture = Fixture::new();
    let first = fixture.capture(OFFSET);
    let second = fixture.capture(OFFSET + 1);
    assert_eq!(roots(&first), roots(&second));

    // Every index page of the child is a hardlink to the parent's.
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let writable = Snapshot::V2(second)
            .into_writable(&fixture.root.snapshot_dir(OFFSET + 1))
            .unwrap();
        let mut index_pages = 0;
        for key in writable.objects().unwrap() {
            if let ObjectKey::Index(_) = key {
                index_pages += 1;
                assert!(writable.file_path(key).metadata().unwrap().nlink() >= 2);
            }
        }
        assert!(index_pages > 0);
    }
}

#[test]
fn row_changes_make_capture_write_new_runs() {
    let mut fixture = Fixture::new();
    let first = fixture.capture(OFFSET);
    fixture.insert(product![5u64, "one more row".to_string()]);
    let second = fixture.capture(OFFSET + 1);

    let (first, second) = (roots(&first), roots(&second));
    for target in [v2::IndexTarget::Index(INDEX), v2::IndexTarget::PointerMap] {
        assert_ne!(first[&(TIERED, target)], second[&(TIERED, target)]);
    }

    // The new runs match the tables.
    let repo = fixture.repo_v2(OFFSET + 1);
    let index = &fixture.table(TIERED).indexes[&INDEX];
    let expected: Vec<_> = index.iter_entries().unwrap().map(|(key, ptr)| (key, ptr.0)).collect();
    assert_eq!(expected.len(), 5001);
    let root = second[&(TIERED, v2::IndexTarget::Index(INDEX))];
    assert_eq!(read_run(&repo, root, index.key_type()), expected);
}

#[test]
fn a_reused_run_missing_from_the_parent_is_rewritten() {
    let mut fixture = Fixture::new();
    let first = fixture.capture(OFFSET);

    // Lose the parent's copy of the index run: the next capture cannot reuse it.
    let root = roots(&first)[&(TIERED, v2::IndexTarget::Index(INDEX))].unwrap();
    let parent = fixture.repo_v2(OFFSET);
    fs::remove_file(parent.file_path(ObjectKey::Index(root))).unwrap();

    let second = fixture.capture(OFFSET + 1);
    assert_eq!(roots(&first), roots(&second));
    let repo = fixture.repo_v2(OFFSET + 1);
    assert!(repo.read_index_page(root).is_ok());
    let index = &fixture.table(TIERED).indexes[&INDEX];
    assert_eq!(read_run(&repo, Some(root), index.key_type()).len(), 5000);
}

#[test]
fn empty_indexes_persist_as_empty_runs() {
    let temp = tempdir().unwrap();
    let root = SnapshotsPath::from_path_unchecked(temp.path());
    let repo = SnapshotRepository::open(root.clone(), Identity::ZERO, 7).unwrap();
    let storage = TieredDatabaseStorage::empty(TieredStorageConfig::new_for_test());
    let mut tables = [new_table(TIERED, EvictionPolicy::Memory, &storage, None)];
    repo.create_snapshot(tables.iter_mut(), storage.blobs().scan(), OFFSET)
        .unwrap()
        .sync_all()
        .unwrap();
    let (Snapshot::V2(manifest), _) =
        Snapshot::read_from_file(&root.snapshot_dir(OFFSET).snapshot_file(OFFSET)).unwrap()
    else {
        panic!("capture writes version 2");
    };
    assert_eq!(manifest.indexes().len(), 2);
    assert!(manifest.indexes().iter().all(|index| index.data.root().is_none()));
    assert_eq!(tables[0].unmodified_index_run(INDEX), Some(None));
}
