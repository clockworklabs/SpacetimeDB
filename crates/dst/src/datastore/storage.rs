//! Table storage for one datastore run: unlimited memory, or tiny tiered
//! budgets so pages and blobs move between memory, a local tier and a remote
//! tier all the time.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use spacetimedb_memory_usage::MemoryUsage;
use spacetimedb_table::indexes::PAGE_DATA_SIZE;
use spacetimedb_table::page_pool::PagePool;
use spacetimedb_table::tiered::metrics::CacheTier;
use spacetimedb_table::tiered::{
    BackingStore, ByteBudget, ByteBudgetConfig, MemoryObjectStore, Object, ObjectBytes, ObjectKey, ObjectMetadata,
    ObjectStore, ObjectStoreError, RemoveObject, TieredStorageConfig,
};

use crate::harness::Choices;
use crate::schema::{SchemaPlan, TableCachePolicy};

/// Size of one table page; `spacetimedb_table` keeps its constant private.
const PAGE_SIZE_BYTES: u64 = u16::MAX as u64 + 1;
const _: () = assert!((PAGE_DATA_SIZE as u64) < PAGE_SIZE_BYTES);

/// Largest `Bytes` value in memory runs, as before tiered runs existed.
const BYTES_LEN_MAX_MEMORY: u64 = 16;
/// Largest `Bytes` value in tiered runs: above the 992-byte blob threshold.
const BYTES_LEN_MAX_TIERED: u64 = 4096;

pub(super) enum Storage {
    /// Unlimited in-memory table storage.
    Memory,
    Tiered(TieredSetup),
}

pub(super) struct TieredSetup {
    resident_hard_bytes: u64,
    resident_low_bytes: u64,
    local_hard_bytes: u64,
    local_low_bytes: u64,
    /// Replaced on every open: production wipes the local tier on startup.
    pub(super) local: CountingStore,
    /// Kept across opens, like remote object storage.
    pub(super) remote: CountingStore,
}

impl Storage {
    pub(super) fn draw(schema: &SchemaPlan, choices: &mut Choices) -> Self {
        if !choices.probability("storage.tiered", 0.5) {
            return Self::Memory;
        }
        let page_size = PAGE_SIZE_BYTES;
        // A table that holds a row holds at least one page, and a table's
        // cache policy decides which tier must keep it. Give each such table a
        // page in that tier on top of the drawn budget, so most runs evict
        // rather than run out because of the schema's shape. Tables that grow
        // past one page can still exhaust a tier; rules accept that error.
        let required_pages = |policy| {
            schema
                .tables()
                .filter(|(_, table)| table.cache_policy == policy)
                .count() as u64
        };
        // System tables never leave memory; the floor leaves them room.
        let resident_hard_bytes = page_size
            * (choices.range("storage.resident_pages", 32..=96) + required_pages(TableCachePolicy::RequiredInMemory));
        let local_hard_bytes = page_size
            * (choices.range("storage.local_pages", 8..=64) + required_pages(TableCachePolicy::RequiredOnDisk));
        // Leave room for at least one page above the low watermark, so a trim
        // can always make room unless pinned data prevents it.
        let resident_low_bytes =
            page_size * choices.range("storage.resident_low_pages", 0..=resident_hard_bytes / page_size - 1);
        let local_low_bytes =
            page_size * choices.range("storage.local_low_pages", 0..=local_hard_bytes / page_size - 1);
        Self::Tiered(TieredSetup {
            resident_hard_bytes,
            resident_low_bytes,
            local_hard_bytes,
            local_low_bytes,
            local: CountingStore::default(),
            remote: CountingStore::default(),
        })
    }

    pub(super) fn bytes_len_max(&self) -> u64 {
        match self {
            Self::Memory => BYTES_LEN_MAX_MEMORY,
            Self::Tiered(_) => BYTES_LEN_MAX_TIERED,
        }
    }

    /// Configuration for the next open. Starts a fresh local tier, as a restart does.
    pub(super) fn open_config(&mut self) -> TieredStorageConfig {
        let Self::Tiered(setup) = self else {
            return TieredStorageConfig::new_for_test();
        };
        setup.local = CountingStore::default();
        let budget = |tier, low_water_bytes, hard_limit_bytes| {
            ByteBudget::new(ByteBudgetConfig {
                tier,
                low_water_bytes,
                soft_limit_bytes: hard_limit_bytes,
                hard_limit_bytes,
            })
            .expect("`draw` keeps low <= soft <= hard")
        };
        TieredStorageConfig {
            page_pool: PagePool::new_for_test(),
            resident_budget: budget(CacheTier::Memory, setup.resident_low_bytes, setup.resident_hard_bytes),
            local_store: BackingStore {
                object_store: Box::new(setup.local.clone()),
                budget: budget(CacheTier::Disk, setup.local_low_bytes, setup.local_hard_bytes),
            },
            remote_store: Some(BackingStore {
                object_store: Box::new(setup.remote.clone()),
                budget: ByteBudget::unlimited(),
            }),
        }
    }
}

/// A shared in-memory object store that counts the operations performed on it.
#[derive(Clone, Debug, Default)]
pub(super) struct CountingStore {
    inner: Arc<MemoryObjectStore>,
    counts: Arc<StoreCounts>,
}

#[derive(Debug, Default)]
pub(super) struct StoreCounts {
    pub(super) reads_found: AtomicU64,
    pub(super) writes: AtomicU64,
    pub(super) removes: AtomicU64,
}

impl CountingStore {
    pub(super) fn counts(&self) -> &StoreCounts {
        &self.counts
    }
}

impl StoreCounts {
    pub(super) fn get(counter: &AtomicU64) -> u64 {
        counter.load(Ordering::Relaxed)
    }
}

impl ObjectStore for CountingStore {
    fn stat(&self, key: ObjectKey) -> Result<Option<ObjectMetadata>, ObjectStoreError> {
        self.inner.stat(key)
    }

    fn read(&self, key: ObjectKey) -> Result<Option<ObjectBytes>, ObjectStoreError> {
        let bytes = self.inner.read(key)?;
        if bytes.is_some() {
            self.counts.reads_found.fetch_add(1, Ordering::Relaxed);
        }
        Ok(bytes)
    }

    fn write(&self, object: Object) -> Result<ObjectKey, ObjectStoreError> {
        let key = self.inner.write(object)?;
        self.counts.writes.fetch_add(1, Ordering::Relaxed);
        Ok(key)
    }
}

// SAFETY: delegates to `MemoryObjectStore`; callers uphold the trait's contract.
unsafe impl RemoveObject for CountingStore {
    unsafe fn remove(&self, key: ObjectKey) -> Result<(), ObjectStoreError> {
        // SAFETY: the caller upholds `RemoveObject::remove`'s contract for `key`.
        unsafe { self.inner.remove(key)? };
        self.counts.removes.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}

impl MemoryUsage for CountingStore {
    fn heap_usage(&self) -> usize {
        self.inner.heap_usage()
    }
}
