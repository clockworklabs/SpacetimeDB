use std::{collections::BTreeMap, io, path::Path, sync::Arc};

use spacetimedb_primitives::TableId;

use crate::{
    blob_store::BlobHash,
    page::PageMetadata,
    table::Table,
    tiered::{
        blob_set::BlobData,
        error::SnapshotError,
        page_manager::PageBlobReferences,
        page_set::PageSnapshot,
        storage::{write_atomically, DiskObject},
        EvictionPolicy, Fsync, Object, ObjectKey, ObjectStoreError, PageHash, TieredDatabaseStorage, TieredStorage,
    },
};

pub struct Snapshot {
    pub blobs: Vec<SnapshotBlob>,
    pub tables: Vec<SnapshotTable>,
}

pub struct SnapshotTable {
    pub id: TableId,
    pub pages: Vec<Option<SnapshotPage>>,
    pub blob_bytes: u64,
}

pub struct SnapshotPage {
    pub hash: PageHash,
    pub metadata: PageMetadata,
    pub blob_refs: PageBlobReferences,
}

pub struct SnapshotBlob {
    pub hash: BlobHash,
    pub size_bytes: u64,
    // NOTE: This is the refcount of blobs actually referenced from pages in the
    // snapshot. That is, it can be smaller than the refcount in the BlobSet,
    // because view and event tables are not snapshotted.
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

pub struct CapturedSnapshot {
    pub catalog: Snapshot,
    pub objects: Arc<[SnapshotObject]>,
}

impl CapturedSnapshot {
    pub(super) fn capture<'a, 'b>(
        database_storage: &'a TieredDatabaseStorage,
        tables: impl IntoIterator<Item = &'b mut Table>,
    ) -> Result<Self, SnapshotError> {
        let mut objects = Vec::new();

        let mut blob_counts = BTreeMap::<BlobHash, BlobCounts>::new();
        let mut captured_tables = Vec::new();
        for table in tables {
            let id = table.schema.table_id;
            let blob_bytes = table.blob_store_bytes();
            let page_set = table.pages_mut();
            let policy = page_set.eviction_policy;
            let mut pages = Vec::new();

            // Collect only references from captured pages. Catalog counts can
            // also include omitted tables and stale references from V0.
            for page in page_set.snapshot() {
                let Some(page) = page else {
                    pages.push(None);
                    continue;
                };
                for &(hash, count) in page.blob_references.as_slice() {
                    let counts = blob_counts.entry(hash).or_default();
                    let count = u64::from(count);
                    counts.uses += count;
                    match policy {
                        EvictionPolicy::Never => counts.memory_pins += count,
                        EvictionPolicy::Memory => counts.disk_pins += count,
                        EvictionPolicy::Disk => {}
                    }
                }
                let object = match page.object {
                    PageSnapshot::Memory(object) => SnapshotObject::Memory(object),
                    PageSnapshot::Stored(backing) => {
                        SnapshotObject::from_backing(backing, database_storage.store.clone())?
                    }
                };
                let hash = *object.key().as_page_hash().expect("object key must be a page hash");
                objects.push(object);
                pages.push(Some(SnapshotPage {
                    hash,
                    metadata: page.metadata,
                    blob_refs: page.blob_references,
                }));
            }

            captured_tables.push(SnapshotTable { id, pages, blob_bytes });
        }
        captured_tables.sort_unstable_by_key(|table| table.id);

        let scan = database_storage.blobs.scan();
        let mut blobs = Vec::with_capacity(blob_counts.len());
        for (hash, counts) in blob_counts {
            let blob = scan
                .get(hash)
                .expect("captured blob reference must have a catalog entry");
            let object = match blob.data {
                BlobData::Stored { backing }
                | BlobData::Resident {
                    backing: Some(backing), ..
                } => SnapshotObject::from_backing(backing, database_storage.store.clone())?,
                BlobData::Resident { bytes, backing: None } => SnapshotObject::Memory(bytes.into()),
            };
            objects.push(object);
            blobs.push(SnapshotBlob {
                hash,
                size_bytes: blob.size_bytes,
                uses: counts.uses,
                memory_pins: counts.memory_pins,
                disk_pins: counts.disk_pins,
            });
        }

        Ok(Self {
            catalog: Snapshot {
                blobs,
                tables: captured_tables,
            },
            objects: objects.into(),
        })
    }
}

pub enum SnapshotObject {
    Memory(Object),
    Local(LocalObject),
    Remote(RemoteObject),
}

impl SnapshotObject {
    pub fn key(&self) -> ObjectKey {
        match self {
            Self::Memory(inner) => inner.key(),
            Self::Local(inner) => inner.object.key(),
            Self::Remote(inner) => inner.key,
        }
    }

    pub fn write(&self, dst: impl AsRef<Path>, fsync: Fsync) -> io::Result<()> {
        match self {
            Self::Memory(inner) => write_atomically(inner.as_bytes(), dst.as_ref(), fsync),
            Self::Local(inner) => inner.hardlink_or_write(dst, fsync),
            Self::Remote(inner) => inner.write(dst, fsync),
        }
    }

    pub fn fault_blocking(&self) -> Result<Object, ObjectStoreError> {
        match self {
            Self::Memory(object) => Ok(object.clone()),
            Self::Local(inner) => inner.store.fault_object_blocking(inner.object.key()),
            Self::Remote(inner) => inner.store.fault_object_blocking(inner.key),
        }
    }

    pub async fn fault(&self) -> Result<Object, ObjectStoreError> {
        match self {
            Self::Memory(object) => Ok(object.clone()),
            Self::Local(inner) => inner.store.fault_object(inner.object.key()).await,
            Self::Remote(inner) => inner.store.fault_object(inner.key).await,
        }
    }

    pub fn is_remote(&self) -> bool {
        matches!(self, Self::Remote(_))
    }

    pub fn as_resident(&self) -> Option<&Object> {
        match self {
            Self::Memory(object) => Some(object),
            Self::Local(_) | Self::Remote(_) => None,
        }
    }

    fn from_backing(mut backing: DiskObject, store: Arc<TieredStorage>) -> Result<Self, SnapshotError> {
        // If we determined the object to be local, ensure it stays local until written.
        backing.pin();

        let this = if store.stat_local(&backing)?.is_some() {
            Self::Local(LocalObject { object: backing, store })
        } else {
            // If we have a backing object, but it's not present in the local
            // tier, then it must be present in the remote tier as per our
            // eviction contract.
            //
            // The [SnapshotObjectWriter] will have to verify this before
            // committing the manifest.
            Self::Remote(RemoteObject {
                key: backing.key(),
                store,
            })
        };

        Ok(this)
    }
}

pub struct LocalObject {
    object: DiskObject,
    store: Arc<TieredStorage>,
}

impl LocalObject {
    pub fn hardlink_or_write(&self, dst: impl AsRef<Path>, fsync: Fsync) -> io::Result<()> {
        self.store.hardlink_or_write(&self.object, dst, fsync)
    }
}

pub struct RemoteObject {
    key: ObjectKey,
    store: Arc<TieredStorage>,
}

impl RemoteObject {
    pub fn write(&self, dst: impl AsRef<Path>, fsync: Fsync) -> io::Result<()> {
        let object = self.store.fault_object_blocking(self.key).map_err(io::Error::other)?;
        write_atomically(object.as_bytes(), dst.as_ref(), fsync)
    }
}

/// Read a snapshot object.
///
/// The object is decompressed on the fly if it is compressed.
pub trait SnapshotObjectReader {
    type Reader: io::Read + Send;

    fn object_reader(&self, key: ObjectKey) -> io::Result<Self::Reader>;
}

impl<T: SnapshotObjectReader + ?Sized> SnapshotObjectReader for Arc<T> {
    type Reader = T::Reader;

    fn object_reader(&self, key: ObjectKey) -> io::Result<Self::Reader> {
        (**self).object_reader(key)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    use async_trait::async_trait;
    use proptest::prelude::*;
    use spacetimedb_lib::Identity;
    use spacetimedb_memory_usage::MemoryUsage;
    use spacetimedb_sats::{product, AlgebraicType, AlgebraicValue};
    use spacetimedb_schema::schema::TableSchema;

    use super::*;
    use crate::{
        indexes::SquashedOffset,
        tiered::{
            metrics::{Metrics, ObjectType, OperationMetrics},
            AsyncObjectStore, BackingStore, ByteBudget, MemoryObjectStore, ObjectBytes, ObjectMetadata, ObjectStore,
            ObjectStoreError, TieredStorageConfig,
        },
    };

    #[derive(Debug, Default)]
    struct Remote {
        objects: MemoryObjectStore,
        reads: AtomicU64,
        writes: AtomicU64,
    }

    impl Remote {
        fn persist_snapshot(&self, captured: CapturedSnapshot) -> io::Result<Snapshot> {
            for object in captured.objects.iter() {
                if self.stat(object.key())?.is_none() {
                    self.write(object.fault_blocking()?)?;
                }
            }

            Ok(captured.catalog)
        }
    }

    impl MemoryUsage for Remote {
        fn heap_usage(&self) -> usize {
            self.objects.heap_usage()
        }
    }

    impl ObjectStore for Remote {
        fn stat(&self, key: ObjectKey) -> Result<Option<ObjectMetadata>, ObjectStoreError> {
            self.objects.stat(key)
        }

        fn read(&self, key: ObjectKey) -> Result<Option<ObjectBytes>, ObjectStoreError> {
            self.reads.fetch_add(1, Relaxed);
            self.objects.read(key)
        }

        fn write(&self, object: Object) -> Result<ObjectKey, ObjectStoreError> {
            self.writes.fetch_add(1, Relaxed);
            self.objects.write(object)
        }
    }

    #[async_trait]
    impl AsyncObjectStore for Remote {
        async fn async_stat(&self, key: ObjectKey) -> Result<Option<ObjectMetadata>, ObjectStoreError> {
            self.stat(key)
        }

        async fn async_read(&self, key: ObjectKey) -> Result<Option<ObjectBytes>, ObjectStoreError> {
            self.read(key)
        }

        async fn async_write(&self, object: Object) -> Result<ObjectKey, ObjectStoreError> {
            self.write(object)
        }
    }

    fn table(storage: &TieredDatabaseStorage, id: u32, policy: EvictionPolicy) -> Table {
        let mut schema = TableSchema::from_product_type([AlgebraicType::U64, AlgebraicType::String].into());
        schema.table_id = TableId(id);
        Table::new(
            schema.into(),
            SquashedOffset::COMMITTED_STATE,
            storage.pages().clone(),
            policy,
        )
    }

    fn capture_and_persist<'a>(
        storage: &TieredDatabaseStorage,
        remote: &Remote,
        tables: impl IntoIterator<Item = &'a mut Table>,
    ) -> io::Result<Snapshot> {
        let captured = storage.capture_snapshot(tables).map_err(io::Error::other)?;
        remote.persist_snapshot(captured)
    }

    #[test]
    fn snapshot_reuses_resident_blob_summary_until_the_page_changes() {
        let storage = TieredDatabaseStorage::empty(TieredStorageConfig::new_for_test());
        let mut table = table(&storage, 1, EvictionPolicy::Never);
        let remote = Remote::default();
        let payload = "x".repeat(1024);
        let hash = BlobHash::hash_from_bytes(payload.as_bytes());
        table.insert(storage.blobs(), &product![0u64, payload.clone()]).unwrap();

        // Both captures hold a reference to the same summary allocation.
        let first = capture_and_persist(&storage, &remote, [&mut table]).unwrap();
        let second = capture_and_persist(&storage, &remote, [&mut table]).unwrap();
        let first_summary = first.tables[0].pages[0].as_ref().unwrap().blob_refs.as_slice();
        let second_summary = second.tables[0].pages[0].as_ref().unwrap().blob_refs.as_slice();
        assert_eq!(first_summary, &[(hash, 1)]);
        assert!(std::ptr::eq(first_summary, second_summary));

        // Updating the page refreshes its summary without changing past captures.
        table.insert(storage.blobs(), &product![1u64, payload]).unwrap();
        let third = capture_and_persist(&storage, &remote, [&mut table]).unwrap();
        assert_eq!(
            third.tables[0].pages[0].as_ref().unwrap().blob_refs.as_slice(),
            &[(hash, 2)]
        );
        assert_eq!(first_summary, &[(hash, 1)]);
    }

    #[test]
    fn snapshot_reuses_remote_pages_without_faulting_or_transferring_payloads() {
        let remote = Arc::new(Remote::default());
        let faults = Arc::new(AtomicU64::default());
        let metrics = Metrics::new(Identity::ZERO, 0, || 0, {
            let faults = faults.clone();
            move |_, observation| {
                if matches!(
                    observation,
                    Some(OperationMetrics::FaultFinished {
                        object: ObjectType::Page,
                        ..
                    })
                ) {
                    faults.fetch_add(1, Relaxed);
                }
            }
        });
        let mut config = TieredStorageConfig::new_for_test().with_metrics(metrics);
        config.remote_store = Some(BackingStore {
            object_store: Box::new(remote.clone()),
            budget: ByteBudget::unlimited(),
        });
        let storage = TieredDatabaseStorage::empty(config);
        let mut tables = [1, 2].map(|id| table(&storage, id, EvictionPolicy::Disk));
        let payload = "x".repeat(1024);
        let hash = BlobHash::hash_from_bytes(payload.as_bytes());
        for table in &mut tables {
            table
                .insert(
                    storage.blobs(),
                    &product![u64::from(table.schema.table_id.0), payload.clone()],
                )
                .unwrap();
        }

        // Every live object is remote-only, and the snapshot shares that
        // destination. Any payload request or cache promotion is observable.
        tables[0].pages().evict(0).unwrap();
        assert_ne!(storage.store().evict(0).unwrap(), 0);
        let [(_, memory), (_, disk)] = storage.budgets();
        assert_eq!(memory.usage().accounted_bytes(), 0);
        assert_eq!(disk.usage().accounted_bytes(), 0);
        let writes = remote.writes.load(Relaxed);

        let snapshot = capture_and_persist(&storage, &remote, tables.iter_mut()).unwrap();
        assert_eq!(faults.load(Relaxed), 0);
        assert_eq!(remote.reads.load(Relaxed), 0);
        assert_eq!(remote.writes.load(Relaxed), writes);
        assert_eq!(memory.usage().accounted_bytes(), 0);
        assert_eq!(disk.usage().accounted_bytes(), 0);
        assert_eq!(snapshot.blobs[0].uses, 2);
        for table in &snapshot.tables {
            let page = table.pages[0].as_ref().unwrap();
            assert!(remote.stat(page.hash.into()).unwrap().is_some());
            assert_eq!(page.blob_refs.as_slice(), &[(hash, 1)]);
        }

        // A write invalidates the first page's summary. Capturing it again
        // refreshes only that page and still reuses the second page by key.
        tables[0].insert(storage.blobs(), &product![3u64, payload]).unwrap();
        let reads = remote.reads.load(Relaxed);
        let writes = remote.writes.load(Relaxed);
        let faults_before_capture = faults.load(Relaxed);
        let snapshot = capture_and_persist(&storage, &remote, tables.iter_mut()).unwrap();
        assert_eq!(remote.reads.load(Relaxed), reads);
        assert_eq!(remote.writes.load(Relaxed), writes + 1);
        assert_eq!(faults.load(Relaxed), faults_before_capture);
        assert_eq!(snapshot.blobs[0].uses, 3);
        assert_eq!(
            snapshot.tables[0].pages[0].as_ref().unwrap().blob_refs.as_slice(),
            &[(hash, 2)]
        );
        assert_eq!(
            snapshot.tables[1].pages[0].as_ref().unwrap().blob_refs.as_slice(),
            &[(hash, 1)]
        );
    }

    #[test]
    fn snapshot_counts_new_sum_variant_written_to_an_existing_page() {
        let storage = TieredDatabaseStorage::empty(TieredStorageConfig::new_for_test());
        let schema =
            TableSchema::from_product_type([AlgebraicType::sum([AlgebraicType::String, AlgebraicType::U64])].into());
        let mut table = Table::new(
            schema.into(),
            SquashedOffset::COMMITTED_STATE,
            storage.pages().clone(),
            EvictionPolicy::Disk,
        );
        table
            .insert(storage.blobs(), &product![AlgebraicValue::sum(1, 0u64.into())])
            .unwrap();
        table.pages().evict(0).unwrap();

        // Extending the sum preserves the page layout but requires a visitor
        // that understands the newly added variant on existing slots.
        let mut columns = table.schema.columns().to_vec();
        columns[0].col_type = AlgebraicType::sum([AlgebraicType::String, AlgebraicType::U64, AlgebraicType::String]);
        table.change_columns_to(columns).unwrap();
        let payload = "x".repeat(1024);
        let hash = BlobHash::hash_from_bytes(payload.as_bytes());
        table
            .insert(storage.blobs(), &product![AlgebraicValue::sum(2, payload.into())])
            .unwrap();

        let snapshot = capture_and_persist(&storage, &Remote::default(), [&mut table]).unwrap();
        let page = snapshot.tables[0].pages[0].as_ref().unwrap();
        assert_eq!(page.metadata.num_rows, 2);
        assert_eq!(page.blob_refs.as_slice(), &[(hash, 1)]);
    }

    proptest! {
        #[test]
        fn capture_counts_live_refs_after_writes_and_eviction(
            // Repeated row IDs alternate insertion and deletion. Eviction at
            // different points exercises both fault-in and dirty summaries.
            policy in prop_oneof![Just(EvictionPolicy::Never), Just(EvictionPolicy::Disk)],
            changes in proptest::collection::vec((0u64..12, any::<bool>()), 1..36),
        ) {
            let storage = TieredDatabaseStorage::empty(TieredStorageConfig::new_for_test());
            let mut table = table(&storage, 1, policy);
            let mut live = BTreeMap::new();
            let payload = "x".repeat(1024);
            let hash = BlobHash::hash_from_bytes(payload.as_bytes());
            let remote = Remote::default();
            for (id, evict) in changes {
                if let Some(pointer) = live.remove(&id) {
                    table.delete(storage.blobs(), pointer, |_| ()).unwrap().unwrap();
                } else {
                    let value = if id % 2 == 0 { payload.as_str() } else { "" };
                    let (_, row) = table.insert(storage.blobs(), &product![id, value]).unwrap();
                    live.insert(id, row.pointer());
                }
                if evict && policy == EvictionPolicy::Disk {
                    table.pages().evict(0).unwrap();
                }

                let snapshot = capture_and_persist(&storage, &remote, [&mut table]).unwrap();
                let expected = live.keys().filter(|id| *id % 2 == 0).count() as u16;
                let actual = snapshot.tables[0].pages.iter().flatten()
                    .flat_map(|page| page.blob_refs.as_slice())
                    .copied().collect::<Vec<_>>();
                let entries = if expected == 0 { vec![] } else { vec![(hash, expected)] };
                prop_assert_eq!(actual, entries);
                prop_assert_eq!(snapshot.blobs.first().map_or(0, |blob| blob.uses), u64::from(expected));
                prop_assert_eq!(snapshot.tables[0].blob_bytes, payload.len() as u64 * u64::from(expected));
            }
        }
    }
}
