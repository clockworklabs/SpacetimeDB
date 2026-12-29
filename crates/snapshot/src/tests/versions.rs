use std::{collections::BTreeSet, sync::Arc};

use proptest::{collection::vec, prelude::*};
use spacetimedb_sats::{product, AlgebraicType};
use spacetimedb_schema::schema::TableSchema;
use spacetimedb_table::{
    indexes::SquashedOffset,
    table::Table,
    tiered::{EvictionPolicy, TieredDatabaseStorage, TieredStorageConfig},
};
use tempfile::tempdir;

use super::*;
use crate::remote::{synchronize_snapshot, RawObjectProvider};

const TABLE: TableId = TableId(17);
const EMPTY_TABLE: TableId = TableId(99);
const OFFSET: TxOffset = 42;
const BLOB_USES: u16 = 2;

#[derive(Clone, Copy, Debug)]
enum Version {
    V0,
    V1,
    V2,
}

const VERSIONS: [Version; 3] = [Version::V0, Version::V1, Version::V2];

impl Version {
    fn number(self) -> u8 {
        match self {
            Self::V0 => 0,
            Self::V1 => 1,
            Self::V2 => 2,
        }
    }
}

fn new_table(id: TableId, storage: &TieredDatabaseStorage) -> Table {
    table_with_policy(id, storage, EvictionPolicy::Never)
}

fn table_with_policy(id: TableId, storage: &TieredDatabaseStorage, policy: EvictionPolicy) -> Table {
    let mut schema =
        TableSchema::from_product_type([AlgebraicType::U64, AlgebraicType::String, AlgebraicType::String].into());
    schema.table_id = id;
    Table::new(
        schema.into(),
        SquashedOffset::COMMITTED_STATE,
        storage.pages().clone(),
        policy,
    )
}

fn fixture_payload(bytes: &[u8]) -> String {
    format!("{}{bytes:x?}", "x".repeat(1024))
}

fn capture(
    root: &SnapshotsPath,
    version: Version,
    offset: TxOffset,
    bytes: &[u8],
    row: u64,
) -> anyhow::Result<Snapshot> {
    let dir = root.snapshot_dir(offset);
    let lockfile = Lockfile::for_file(&dir)?;
    dir.create()?;
    let manifest = match version {
        Version::V0 => Snapshot::V0(v0::Snapshot::empty(Identity::ZERO, 7, offset)),
        Version::V1 => Snapshot::V1(v1::Snapshot::empty(Identity::ZERO, 7, offset)),
        Version::V2 => Snapshot::V2(v2::Snapshot::empty(Identity::ZERO, 7, offset)),
    };
    let writable = manifest.into_writable(&dir)?;

    let storage = TieredDatabaseStorage::empty(TieredStorageConfig::new_for_test());
    let mut tables = [new_table(TABLE, &storage), new_table(EMPTY_TABLE, &storage)];
    let payload = fixture_payload(bytes);
    tables[0].insert(storage.blobs(), &product![row, payload.clone(), payload])?;

    let mut captured = storage.capture_snapshot(tables.iter_mut())?;
    // Exercise sparse slots without writing or fetching an object for the hole.
    captured.catalog.tables[0].pages.push(None);

    assert!(!dir.snapshot_file(offset).0.exists());
    persist_snapshot_blocking(writable, captured, lockfile)?;
    let (manifest, _) = Snapshot::read_from_file(&dir.snapshot_file(offset))?;

    Ok(manifest)
}

fn assert_layout(root: &SnapshotsPath, manifest: &Snapshot, version: Version) -> anyhow::Result<()> {
    let dir = root.snapshot_dir(manifest.tx_offset());
    let writable = manifest.clone().into_writable(&dir)?;
    let mut expected = BTreeSet::new();
    for key in writable.objects() {
        // Construct expected paths independently of the repository's path resolver.
        let hash = key.to_string();
        let namespace = match (version, key) {
            (Version::V0, _) => dir.objects().0,
            (Version::V1 | Version::V2, ObjectKey::Page(_)) => dir.objects().pages().0,
            (Version::V1 | Version::V2, ObjectKey::Blob(_)) => dir.objects().blobs().0,
        };
        let path = namespace.join(&hash[..2]).join(&hash[2..]);
        assert_eq!(writable.file_path(key), path);
        assert!(path.is_file(), "missing object at {}", path.display());
        expected.insert(path);
    }
    assert_eq!(expected.len(), 2);

    // Compare the full object tree so a correct copy cannot hide extra files in
    // the wrong layout or an object for the absent-page sentinel.
    let mut actual = BTreeSet::new();
    let mut directories = vec![dir.objects().0];
    let mut visited = 0u32;
    while let Some(directory) = directories.pop() {
        visited += 1;
        assert!(visited <= 8, "fixture has at most eight object directories");
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                directories.push(entry.path());
            } else {
                actual.insert(entry.path());
            }
        }
    }
    assert_eq!(actual, expected);

    Ok(())
}

fn assert_restored(root: &SnapshotsPath, offset: TxOffset, bytes: &[u8], row: u64) -> anyhow::Result<()> {
    let repo = SnapshotRepository::open(root.clone(), Identity::ZERO, 7)?;
    let pool = PagePool::new_for_test();
    let mut restored = repo.read_snapshot(offset, &pool)?;
    assert_eq!(restored.database_identity, Identity::ZERO);
    assert_eq!(restored.replica_id, 7);
    assert_eq!(restored.module_abi_version, CURRENT_MODULE_ABI_VERSION);
    assert_eq!(restored.tx_offset, offset);
    assert_eq!(restored.read_metrics.blob.files, 1);
    assert_eq!(restored.read_metrics.page.files, 1);
    assert_eq!(restored.read_metrics.absent_pages, 1);
    let payload = fixture_payload(bytes);
    let blobs = restored.blob_store.iter().collect::<Vec<_>>();
    assert_eq!(blobs.len(), 1);
    assert_eq!(*blobs[0].0, BlobHash::hash_from_bytes(payload.as_bytes()).into());
    assert_eq!(blobs[0].1.blob.as_ref(), payload.as_bytes());
    assert_eq!(blobs[0].1.uses.get() as u64, u64::from(BLOB_USES));

    // Verify reconstructed row contents as well as metadata and page hashes.
    assert_eq!(restored.tables.len(), 2);
    assert!(restored.tables.remove(&EMPTY_TABLE).unwrap().is_empty());
    let pages = restored.tables.remove(&TABLE).unwrap();
    assert_eq!(pages.len(), 2);
    assert!(pages[0].is_some());
    assert!(pages[1].is_none());
    let storage = TieredDatabaseStorage::from_snapshot(TieredStorageConfig::new_for_test(), restored.blob_store);
    let mut table = new_table(TABLE, &storage);
    // SAFETY: The fixture was captured from a table with this same schema.
    unsafe { table.set_pages(pages, storage.blobs())? };
    let mut rows = table.scan_rows(storage.blobs());
    assert_eq!(
        rows.next().unwrap()?.to_product_value(),
        product![row, payload.clone(), payload]
    );
    assert!(rows.next().is_none());

    Ok(())
}

#[test]
fn v1_writes_separate_page_and_blob_namespaces() -> anyhow::Result<()> {
    let temp = tempdir()?;
    let root = SnapshotsPath::from_path_unchecked(temp.path());
    let manifest = capture(&root, Version::V1, OFFSET, b"v1 blob", 123)?;
    assert_layout(&root, &manifest, Version::V1)?;
    let names = fs::read_dir(root.snapshot_dir(OFFSET).objects().0)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<io::Result<BTreeSet<_>>>()?;
    assert_eq!(names, ["pages".into(), "blobs".into()].into());

    Ok(())
}

proptest! {
    #[test]
    fn reads_all_versions(
        bytes in vec(any::<u8>(), 0..1024),
        row in any::<u64>(),
        offset in any::<u64>(),
        compressed in any::<bool>(),
    ) {
        for version in VERSIONS {
            let temp = tempdir().unwrap();
            let root = SnapshotsPath::from_path_unchecked(temp.path());
            let expected = capture(&root, version, offset, &bytes, row).unwrap();
            if compressed {
                SnapshotRepository::compress_snapshot(None, &(offset, root.snapshot_dir(offset)))
                    .unwrap();
            }

            // Exercise each format through metadata decoding and the public restore API.
            let file = root.snapshot_dir(offset).snapshot_file(offset);
            let (decoded, compression) = Snapshot::read_from_file(&file).unwrap();
            prop_assert_eq!(decoded.version(), version.number());
            prop_assert_eq!(compression.is_compressed(), compressed);
            prop_assert_eq!(bsatn::to_vec(&decoded).unwrap(), bsatn::to_vec(&expected).unwrap());
            assert_layout(&root, &decoded, version).unwrap();
            assert_restored(&root, offset, &bytes, row).unwrap();
        }
    }
}

#[test]
fn v1_matches_released_manifest_encoding() -> anyhow::Result<()> {
    let temp = tempdir()?;
    let root = SnapshotsPath::from_path_unchecked(temp.path());
    let bytes = b"released v1 layout";
    let manifest = capture(&root, Version::V1, OFFSET, bytes, 123)?;
    let page_hash = manifest
        .object_keys()
        .find_map(|key| match key {
            ObjectKey::Page(hash) => Some(blake3::Hash::from(hash)),
            ObjectKey::Blob(_) => None,
        })
        .expect("fixture has a page");
    let blob_hash = BlobHash::hash_from_bytes(fixture_payload(bytes).as_bytes());

    // Encode the fields and widths released in 2.19.0 independently of the manifest types.
    let released = bsatn::to_vec(&(
        (MAGIC, 1u8, Identity::ZERO, 7u64, CURRENT_MODULE_ABI_VERSION, OFFSET),
        vec![(blob_hash, u32::from(BLOB_USES))],
        vec![
            (TABLE, vec![page_hash, blake3::Hash::from([0; 32])]),
            (EMPTY_TABLE, vec![]),
        ],
    ))?;
    assert_eq!(released, bsatn::to_vec(&manifest)?);

    Ok(())
}

#[test]
fn versioned_deserializers_require_their_wire_version() -> anyhow::Result<()> {
    let mut v1 = bsatn::to_vec(&v1::Snapshot::empty(Identity::ZERO, 7, OFFSET))?;
    let mut v2 = bsatn::to_vec(&v2::Snapshot::empty(Identity::ZERO, 7, OFFSET))?;

    // Exhaust the version byte. Empty manifests exercise the version check
    // even when the remaining fields have identical encodings.
    for version in 0..=u8::MAX {
        v1[common::VERSION_OFFSET] = version;
        v2[common::VERSION_OFFSET] = version;
        assert_eq!(bsatn::from_slice::<v1::Snapshot>(&v1).is_ok(), version == 1);
        assert_eq!(bsatn::from_slice::<v2::Snapshot>(&v2).is_ok(), version == 2);
    }

    Ok(())
}

#[test]
fn rejects_unsupported_versions() -> anyhow::Result<()> {
    for version in [3, u8::MAX] {
        let temp = tempdir()?;
        let root = SnapshotsPath::from_path_unchecked(temp.path());
        let mut manifest = capture(&root, Version::V0, OFFSET, b"blob", 123)?;
        let Snapshot::V0(inner) = &mut manifest else {
            unreachable!()
        };
        inner.version = version;
        let file = root.snapshot_dir(OFFSET).snapshot_file(OFFSET);
        fs::remove_file(&file)?;
        common::write_snapshot_file(file.clone(), &bsatn::to_vec(&manifest)?, false)?;

        for error in [
            Snapshot::read_from_file(&file)
                .err()
                .expect("unsupported metadata version"),
            SnapshotRepository::open(root.clone(), Identity::ZERO, 7)?
                .read_snapshot(OFFSET, &PagePool::new_for_test())
                .err()
                .expect("unsupported restore version"),
        ] {
            assert!(matches!(error, SnapshotError::BadVersion { version: actual, .. }
                if actual == version));
        }
    }

    Ok(())
}

#[tokio::test]
async fn remote_selects_layout_from_received_version() -> anyhow::Result<()> {
    let bytes = b"a remotely transferred blob";
    for version in VERSIONS {
        let source = tempdir()?;
        let source_root = SnapshotsPath::from_path_unchecked(source.path());
        capture(&source_root, version, OFFSET, bytes, 123)?;

        // Transfer the source's persisted manifest unchanged. Its version must
        // determine the receiver's layout, regardless of the current write version.
        let source_dir = source_root.snapshot_dir(OFFSET);
        let (received, _) = Snapshot::read_from_file(&source_dir.snapshot_file(OFFSET))?;
        assert_eq!(received.version(), version.number());
        let provider = received.clone().into_writable(&source_dir)?;
        let target = tempdir()?;
        let root = SnapshotsPath::from_path_unchecked(target.path());
        let stats = synchronize_snapshot(provider, root.clone(), received.clone()).await?;
        assert_eq!(stats.objects_written, 2);
        assert_eq!(stats.objects_hardlinked, 0);
        assert_layout(&root, &received, version)?;
        assert_restored(&root, OFFSET, bytes, 123)?;

        // Read back the destination's manifest and verify its objects through
        // the destination's provider, including version-specific object routing.
        let (decoded, _) = Snapshot::read_from_file(&root.snapshot_dir(OFFSET).snapshot_file(OFFSET))?;
        assert_eq!(decoded.version(), received.version());
        assert_eq!(bsatn::to_vec(&decoded)?, bsatn::to_vec(&received)?);
        let destination = decoded.clone().into_writable(&root.snapshot_dir(OFFSET))?;
        remote::verify_snapshot(destination, root, decoded).await?;
    }

    Ok(())
}

fn no_fetch() -> impl RawObjectProvider {
    struct NoFetch;

    impl RawObjectProvider for NoFetch {
        type Reader = tokio::io::Empty;

        async fn raw_object_reader(&self, _: ObjectKey) -> io::Result<Self::Reader> {
            Err(io::Error::other("existing objects must not be fetched"))
        }
    }

    NoFetch
}

#[tokio::test]
async fn remote_hardlinks_across_versions_and_skips_existing_objects() -> anyhow::Result<()> {
    struct Test {
        bytes: &'static [u8],
        manifests: [Snapshot; VERSIONS.len()],
        provider: Arc<WritableSnapshot>,
    }

    impl Test {
        async fn run(&self, parent_version: Version, child_version: Version) -> anyhow::Result<()> {
            let target = tempdir()?;
            let root = SnapshotsPath::from_path_unchecked(target.path());
            let parent = self.manifests[usize::from(parent_version.number())].clone();
            // Seed the target with the parent snapshot.
            synchronize_snapshot(self.provider.clone(), root.clone(), parent).await?;
            let mut child = self.manifests[usize::from(child_version.number())].clone();
            *child.tx_offset_mut() = OFFSET + 1;

            let stats = if matches!(
                (parent_version, child_version),
                (Version::V1 | Version::V2, Version::V0)
            ) {
                let stats = synchronize_snapshot(self.provider.clone(), root.clone(), child.clone()).await?;
                // A split namespace can contain hash collisions in the V0 layout.
                assert_eq!(stats.objects_hardlinked, 0);
                assert_eq!(stats.objects_written, 2);
                stats
            } else {
                // All other combinations should hardlink, so use `no_fetch()`
                // as the provider, which always fails.
                let stats = synchronize_snapshot(no_fetch(), root.clone(), child.clone()).await?;
                assert_eq!(stats.objects_hardlinked, 2);
                assert_eq!(stats.objects_written, 0);
                stats
            };

            assert_eq!(stats.objects_skipped, 0);
            assert_layout(&root, &child, child_version)?;
            assert_restored(&root, OFFSET + 1, self.bytes, 123)?;

            // Transfer again. All objects are already present, so nothing
            // should be written nor hardlinked.
            let stats = synchronize_snapshot(no_fetch(), root.clone(), child).await?;
            assert_eq!(stats.objects_skipped, 2);
            assert_eq!(stats.objects_hardlinked, 0);
            assert_eq!(stats.objects_written, 0);

            Ok(())
        }
    }

    let bytes = b"a blob shared across snapshot formats";
    let source = tempdir()?;
    let source_root = SnapshotsPath::from_path_unchecked(source.path());
    let source_v0 = tempdir()?;
    let legacy = capture(
        &SnapshotsPath::from_path_unchecked(source_v0.path()),
        Version::V0,
        OFFSET,
        bytes,
        123,
    )?;
    let source_v1 = tempdir()?;
    let released = capture(
        &SnapshotsPath::from_path_unchecked(source_v1.path()),
        Version::V1,
        OFFSET,
        bytes,
        123,
    )?;
    let original = capture(&source_root, Version::V2, OFFSET, bytes, 123)?;
    let provider = Arc::new(original.clone().into_writable(&source_root.snapshot_dir(OFFSET))?);

    let test = Test {
        bytes,
        manifests: [legacy, released, original],
        provider,
    };

    for parent_version in VERSIONS {
        for child_version in VERSIONS {
            test.run(parent_version, child_version).await?;
        }
    }

    drop(source);

    Ok(())
}

#[test]
fn v0_parent_hardlink_rejects_an_occupied_object_path() -> anyhow::Result<()> {
    let temp = tempdir()?;
    let root = SnapshotsPath::from_path_unchecked(temp.path());
    let bytes = b"parent blob";
    capture(&root, Version::V0, OFFSET, bytes, 123)?;

    let offset = OFFSET + 1;
    let dir = root.snapshot_dir(offset);
    dir.create()?;
    let manifest = Snapshot::V0(v0::Snapshot::empty(Identity::ZERO, 7, offset));
    let writable = manifest.into_writable(&dir)?;

    // A V0 path can already hold a different object because pages and blobs
    // share one namespace.
    let storage = TieredDatabaseStorage::empty(TieredStorageConfig::new_for_test());
    let payload = fixture_payload(bytes);
    let blob = storage.blobs().insert(EvictionPolicy::Memory, payload.as_bytes())?;
    let object = tiered::Object::from(&blob);
    let path = writable.file_path(object.key());
    fs::create_dir_all(path.parent().unwrap())?;
    fs::write(&path, b"wrong object")?;

    let error = writable
        .write_snapshot_object(tiered::SnapshotObject::Memory(object))
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&path)?, b"wrong object");

    // Reusing the same key is safe once the file holds the expected blob.
    fs::write(&path, payload.as_bytes())?;
    writable.write_snapshot_object(tiered::SnapshotObject::Memory(tiered::Object::from(&blob)))?;

    Ok(())
}

#[test]
fn v0_reuses_a_matching_page_at_an_occupied_path() -> anyhow::Result<()> {
    let temp = tempdir()?;
    let root = SnapshotsPath::from_path_unchecked(temp.path());
    let dir = root.snapshot_dir(OFFSET);
    dir.create()?;
    let manifest = Snapshot::V0(v0::Snapshot::empty(Identity::ZERO, 7, OFFSET));
    let writable = manifest.into_writable(&dir)?;
    let mut page = Page::new(spacetimedb_sats::layout::Size(8));

    // Repeated page keys must remain usable in the shared namespace.
    writable.write_snapshot_object(tiered::SnapshotObject::Memory(tiered::Object::from(&mut *page)))?;
    writable.write_snapshot_object(tiered::SnapshotObject::Memory(tiered::Object::from(&mut *page)))?;

    Ok(())
}

#[test]
fn v2_records_metadata_and_counts_only_captured_blob_references() -> anyhow::Result<()> {
    let temp = tempdir()?;
    let root = SnapshotsPath::from_path_unchecked(temp.path());
    let repo = SnapshotRepository::open(root.clone(), Identity::ZERO, 7)?;
    let storage = TieredDatabaseStorage::empty(TieredStorageConfig::new_for_test());
    let mut tables = [
        new_table(TABLE, &storage),
        table_with_policy(TableId(18), &storage, EvictionPolicy::Memory),
    ];
    let mut omitted = table_with_policy(TableId(19), &storage, EvictionPolicy::Memory);
    let shared = fixture_payload(b"shared");
    let excluded = fixture_payload(b"excluded");
    tables[0].insert(storage.blobs(), &product![0u64, shared.clone(), shared.clone()])?;
    tables[1].insert(storage.blobs(), &product![1u64, shared.clone(), ""])?;
    omitted.insert(storage.blobs(), &product![2u64, shared.clone(), excluded.clone()])?;
    // An inherited V0 catalog reference can outlive the row that owned it.
    storage.blobs().insert(EvictionPolicy::Disk, shared.as_bytes())?;

    // Exercise V2 independently of the write version selected for this release.
    let dir = root.snapshot_dir(OFFSET);
    let lockfile = Lockfile::for_file(&dir)?;
    dir.create()?;
    let manifest = Snapshot::V2(v2::Snapshot::empty(Identity::ZERO, 7, OFFSET));
    let writable = manifest.into_writable(&dir)?;
    let captured = storage.capture_snapshot(tables.iter_mut())?;
    persist_snapshot_blocking(writable, captured, lockfile)?;

    let (manifest, _) = Snapshot::read_from_file(&dir.snapshot_file(OFFSET))?;
    let Snapshot::V2(manifest) = manifest else {
        panic!("expected a V2 manifest");
    };
    let restored = repo.read_snapshot(OFFSET, &PagePool::new_for_test())?;

    let size = shared.len() as u64;
    let hash = BlobHash::hash_from_bytes(shared.as_bytes());
    assert_eq!(manifest.tables[0].blob_bytes, 2 * size);
    assert_eq!(manifest.tables[1].blob_bytes, size);
    assert_eq!(manifest.blobs.len(), 1);
    let blob = &manifest.blobs[0];
    assert_eq!(blob.hash, hash);
    assert_eq!(
        (blob.size_bytes, blob.uses, blob.memory_pins, blob.disk_pins),
        (size, 3, 2, 1)
    );
    assert_eq!(restored.blob_store.iter().next().unwrap().1.uses.get(), 3);
    for (table, count) in manifest.tables.iter().zip([2, 1]) {
        let entry = table.pages[0].as_ref().unwrap();
        let page = restored.tables[&table.table_id][0].as_ref().unwrap();
        assert_eq!(entry.metadata, page.metadata(tables[0].row_size()));
        assert_eq!(entry.blob_refs, [(hash, count)]);
    }

    let writable = Snapshot::V2(manifest).into_writable(&dir)?;
    assert!(!writable
        .file_path(BlobHash::hash_from_bytes(excluded.as_bytes()).into())
        .exists());

    Ok(())
}
