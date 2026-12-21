use super::metrics::{CacheTier, EvictionDirection, FaultSource, Metrics};
use std::{
    fmt, fs,
    io::{self, Write},
    iter, mem,
    num::NonZeroU64,
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
};

use async_trait::async_trait;
use bytes::Bytes;
use parking_lot::{Mutex, MutexGuard, RwLock};
use spacetimedb_lib::bsatn;
use spacetimedb_memory_usage::MemoryUsage;
use tempfile::NamedTempFile;

use crate::{
    page::Page,
    tiered::{
        error::ObjectStoreError,
        map::{BlobHashWrapper, ObjectKey, ObjectMap, PageHash},
        metrics::EnsureLocalOutcome,
        BlobHandle, BudgetPermit, ByteBudget, EvictionPolicy, PageHandle,
    },
};

pub type ObjectBytes = bytes::Bytes;

#[derive(Clone)]
pub struct Object {
    inner: ObjectInner,
}

/// The inner object contains the verified hash and raw bytes of the object.
///
/// It can only be created via the `From` impls of [Object], which makes the
/// hash trustworthy.
#[derive(Clone)]
enum ObjectInner {
    Page { hash: PageHash, bytes: ObjectBytes },
    Blob { hash: BlobHashWrapper, bytes: ObjectBytes },
}

impl ObjectInner {
    #[inline]
    pub fn size(&self) -> u64 {
        match self {
            Self::Page { bytes, .. } => bytes.len() as _,
            Self::Blob { bytes, .. } => bytes.len() as _,
        }
    }

    #[inline]
    pub fn into_kv(self) -> (ObjectKey, ObjectBytes) {
        match self {
            Self::Page { hash, bytes } => (hash.into(), bytes),
            Self::Blob { hash, bytes } => (hash.into(), bytes),
        }
    }

    #[inline]
    pub fn to_kv(&self) -> (ObjectKey, ObjectBytes) {
        match self {
            ObjectInner::Page { hash, bytes } => ((*hash).into(), bytes.clone()),
            ObjectInner::Blob { hash, bytes } => ((*hash).into(), bytes.clone()),
        }
    }

    #[inline]
    pub fn as_bytes(&self) -> &ObjectBytes {
        match self {
            Self::Page { bytes, .. } => bytes,
            Self::Blob { bytes, .. } => bytes,
        }
    }

    #[inline]
    pub fn key(&self) -> ObjectKey {
        match self {
            Self::Page { hash, .. } => (*hash).into(),
            Self::Blob { hash, .. } => (*hash).into(),
        }
    }
}

impl Object {
    pub fn size(&self) -> u64 {
        self.inner.size()
    }

    pub fn into_kv(self) -> (ObjectKey, ObjectBytes) {
        self.inner.into_kv()
    }

    pub fn to_kv(&self) -> (ObjectKey, ObjectBytes) {
        self.inner.to_kv()
    }

    pub fn as_bytes(&self) -> &ObjectBytes {
        self.inner.as_bytes()
    }

    pub fn key(&self) -> ObjectKey {
        self.inner.key()
    }
}

impl From<&BlobHandle> for Object {
    fn from(handle: &BlobHandle) -> Self {
        let hash = handle.hash();
        let bytes = Bytes::copy_from_slice(handle);
        Self {
            inner: ObjectInner::Blob { hash, bytes },
        }
    }
}

impl From<&PageHandle> for Object {
    fn from(handle: &PageHandle) -> Self {
        let (hash, bytes) = handle.serialize_for_storage();
        Self {
            inner: ObjectInner::Page {
                hash,
                bytes: bytes.into(),
            },
        }
    }
}

impl From<&Page> for Object {
    fn from(page: &Page) -> Self {
        let hash = PageHash::from(page);
        let bytes = bsatn::to_vec(page).unwrap().into();
        Self {
            inner: ObjectInner::Page { hash, bytes },
        }
    }
}

impl From<&mut Page> for Object {
    fn from(page: &mut Page) -> Self {
        let hash = PageHash::from(&mut *page);
        let bytes = bsatn::to_vec(page).unwrap().into();
        Self {
            inner: ObjectInner::Page { hash, bytes },
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ObjectMetadata {
    pub size: u64,
}

impl From<&ObjectCatalogEntry> for ObjectMetadata {
    fn from(ObjectCatalogEntry { size, .. }: &ObjectCatalogEntry) -> Self {
        ObjectMetadata { size: *size }
    }
}

pub trait ObjectStore: fmt::Debug + Send + Sync + 'static {
    /// Obtain metadata about the object at `key`, or `None` if no such key
    /// exists.
    fn stat(&self, key: ObjectKey) -> Result<Option<ObjectMetadata>, ObjectStoreError>;
    fn set_metrics(&mut self, _metrics: Metrics) {}
    /// Read the raw bytes of the object at `key`, or `None` if no such key
    /// exists.
    ///
    /// The implementation must verify that the object hashes to `key`, and
    /// return [ObjectStoreError::HashMismatch] if it doesn't.
    fn read(&self, key: ObjectKey) -> Result<Option<ObjectBytes>, ObjectStoreError>;
    /// Store `object` and return an [ObjectKey] by which the object can be
    /// retrieved later.
    fn write(&self, object: Object) -> Result<ObjectKey, ObjectStoreError>;
}

impl<T: ObjectStore> ObjectStore for Arc<T> {
    #[inline]
    fn stat(&self, key: ObjectKey) -> Result<Option<ObjectMetadata>, ObjectStoreError> {
        (**self).stat(key)
    }

    #[inline]
    fn read(&self, key: ObjectKey) -> Result<Option<ObjectBytes>, ObjectStoreError> {
        (**self).read(key)
    }

    #[inline]
    fn write(&self, object: Object) -> Result<ObjectKey, ObjectStoreError> {
        (**self).write(object)
    }
}

impl ObjectStore for () {
    fn stat(&self, _: ObjectKey) -> Result<Option<ObjectMetadata>, ObjectStoreError> {
        unimplemented!("null object store does not support `stat`")
    }

    fn read(&self, _: ObjectKey) -> Result<Option<ObjectBytes>, ObjectStoreError> {
        unimplemented!("null object store does not support `read`")
    }

    fn write(&self, _: Object) -> Result<ObjectKey, ObjectStoreError> {
        unimplemented!("null object store does not support `store`")
    }
}

/// Extension trait for [ObjectStore] that adds the capability to remove
/// objects.
///
/// Currently, only local object stores can support object removals.
///
/// # Safety
///
/// Safety requirements as per method documentation.
///
/// This trait is unsafe only by convention: the caller is forced to add
/// "SAFETY" documentation.
pub unsafe trait RemoveObject {
    /// Remove the object at `key` from the object store.
    ///
    /// Removing a key twice is a no-op, not an error.
    ///
    /// # Safety
    ///
    /// The caller must uphold that the object is available in a further storage
    /// tier, e.g. remote or achival storage.
    unsafe fn remove(&self, key: ObjectKey) -> Result<(), ObjectStoreError>;
}

#[derive(Clone, Copy, Debug)]
pub enum Fsync {
    Require,
    Defer,
}

pub trait HardlinkObject {
    fn hardlink_to(&self, _: ObjectKey, _: &Path, _: Fsync) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "hardlinking not supported by this object store",
        ))
    }
}

/// Async version of [ObjectStore].
///
/// Eventually, we'd like to replace the blocking [ObjectStore] entirely with
/// this trait, but this requires the database engine to allow suspension at
/// await points.
///
/// For now, only [AsyncObjectStore::async_read] is actually used, for faulting
/// snapshot objects that need to be written to remote storage.
#[async_trait]
pub trait AsyncObjectStore: fmt::Debug + Send + Sync + 'static {
    async fn async_stat(&self, key: ObjectKey) -> Result<Option<ObjectMetadata>, ObjectStoreError>;
    async fn async_read(&self, key: ObjectKey) -> Result<Option<ObjectBytes>, ObjectStoreError>;
    async fn async_write(&self, object: Object) -> Result<ObjectKey, ObjectStoreError>;
}

#[async_trait]
impl<T: AsyncObjectStore> AsyncObjectStore for Arc<T> {
    async fn async_stat(&self, key: ObjectKey) -> Result<Option<ObjectMetadata>, ObjectStoreError> {
        (**self).async_stat(key).await
    }

    async fn async_read(&self, key: ObjectKey) -> Result<Option<ObjectBytes>, ObjectStoreError> {
        (**self).async_read(key).await
    }

    async fn async_write(&self, object: Object) -> Result<ObjectKey, ObjectStoreError> {
        (**self).async_write(object).await
    }
}

pub trait LocalStorage: ObjectStore + AsyncObjectStore + MemoryUsage + RemoveObject + HardlinkObject {}
impl<T> LocalStorage for T where T: ObjectStore + AsyncObjectStore + MemoryUsage + RemoveObject + HardlinkObject {}

pub trait RemoteStorage: ObjectStore + AsyncObjectStore + MemoryUsage {}
impl<T> RemoteStorage for T where T: ObjectStore + AsyncObjectStore + MemoryUsage {}

#[derive(Debug, Default)]
pub struct MemoryObjectStore {
    objects: RwLock<ObjectMap<ObjectBytes>>,
}

impl ObjectStore for MemoryObjectStore {
    fn stat(&self, key: ObjectKey) -> Result<Option<ObjectMetadata>, ObjectStoreError> {
        Ok(self.objects.read().get(&key).map(|bytes| ObjectMetadata {
            size: bytes.len() as u64,
        }))
    }

    fn read(&self, key: ObjectKey) -> Result<Option<ObjectBytes>, ObjectStoreError> {
        Ok(self.objects.read().get(&key).cloned())
    }

    fn write(&self, object: Object) -> Result<ObjectKey, ObjectStoreError> {
        let (key, bytes) = object.inner.to_kv();
        self.objects.write().insert(key, bytes);
        Ok(key)
    }
}

unsafe impl RemoveObject for MemoryObjectStore {
    unsafe fn remove(&self, key: ObjectKey) -> Result<(), ObjectStoreError> {
        self.objects.write().remove(&key);
        Ok(())
    }
}

impl HardlinkObject for MemoryObjectStore {}

impl MemoryUsage for MemoryObjectStore {
    fn heap_usage(&self) -> usize {
        let objects = self.objects.read();
        // Bytes can be cloned by readers. Attribute each stored payload here once.
        objects.allocation_size() + objects.values().map(ObjectBytes::len).sum::<usize>()
    }
}

#[async_trait]
impl AsyncObjectStore for MemoryObjectStore {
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

#[derive(Debug)]
pub struct BackingStore<T> {
    pub object_store: T,
    pub budget: ByteBudget,
}

impl<T: MemoryUsage + ?Sized> MemoryUsage for BackingStore<Box<T>> {
    fn heap_usage(&self) -> usize {
        size_of_val(&*self.object_store) + self.object_store.heap_usage() + self.budget.heap_usage()
    }
}

pub type LocalBackingStore = BackingStore<Box<dyn LocalStorage>>;
pub type RemoteBackingStore = BackingStore<Box<dyn RemoteStorage>>;

type SharedCatalogEntry = Arc<ObjectSlot>;

/// Whether an owner requires the object to survive eviction to the remote tier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiskRetention {
    Evictable,
    Required,
}

impl DiskRetention {
    pub fn is_required(policy: EvictionPolicy) -> bool {
        Self::from(policy) == Self::Required
    }
}

impl From<EvictionPolicy> for DiskRetention {
    fn from(policy: EvictionPolicy) -> Self {
        match policy {
            // Objects may have been stored on disk before changing the cache
            // policy of a table. It is ok to evict those to the remote tier.
            EvictionPolicy::Never => Self::Evictable,
            // If main memory eviction is allowed, the disk copy must stay.
            EvictionPolicy::Memory => Self::Required,
            // Object is explicitly evictable.
            EvictionPolicy::Disk => Self::Evictable,
        }
    }
}

#[derive(Debug, Default)]
enum ObjectOwnership {
    #[default]
    Unreferenced,
    Referenced {
        /// The number of owners of this object.
        ///
        /// Owners may not request pinning, so this number can be greater than
        /// `total_pins`. The owner count is tracked so that we can detect the
        /// last owner in [Self::release].
        owners: NonZeroU64,
        /// Sum of all live [DiskObject]s' pin counts.
        total_pins: u64,
    },
}

impl ObjectOwnership {
    fn is_pinned(&self) -> bool {
        matches!(self, Self::Referenced { total_pins: 1.., .. })
    }

    fn retain(&mut self, pins: u64) {
        *self = match *self {
            Self::Unreferenced => Self::Referenced {
                owners: NonZeroU64::MIN,
                total_pins: pins,
            },
            Self::Referenced { owners, total_pins } => Self::Referenced {
                owners: owners.checked_add(1).expect("owner count overflow"),
                total_pins: total_pins.checked_add(pins).expect("pin count overflow"),
            },
        };
    }

    fn release(&mut self, pins: u64) -> bool {
        let Self::Referenced { owners, total_pins } = *self else {
            unreachable!("only a registered handle can release pin counts")
        };
        assert!(total_pins >= pins);

        match owners.get() {
            1 => {
                // The last owner has released its pins,
                // so the object becomes unreferenced.
                assert_eq!(total_pins, pins);
                *self = Self::Unreferenced;

                true
            }
            x => {
                *self = Self::Referenced {
                    owners: NonZeroU64::new(x - 1).unwrap(),
                    total_pins: total_pins.checked_sub(pins).expect("pin count underflow"),
                };

                false
            }
        }
    }
}

#[derive(Debug, Default)]
struct ObjectSlot {
    registering: AtomicU64,
    state: Mutex<ObjectState>,
}

#[derive(Debug, Default)]
struct ObjectState {
    object: Option<ObjectCatalogEntry>,
    ownership: ObjectOwnership,
}

/// Ownership of an object stored in the [LocalBackingStore].
///
/// Tracks pins of multiple owners. When pins go to zero, the object can be
/// evicted to the [RemoteBackingStore].
#[derive(Debug)]
pub struct DiskObject {
    key: ObjectKey,
    slot: SharedCatalogEntry,
    pins: u64,
    pending_reclaims: Arc<ReclamationQueue>,
}

impl DiskObject {
    pub fn key(&self) -> ObjectKey {
        self.key
    }

    pub fn pins(&self) -> u64 {
        self.pins
    }

    /// Prevent eviction of this object's local copy.
    ///
    /// This only modifies the catalog entry, it is the caller's responsibility
    /// to actually write the object.
    pub(crate) fn pin(&mut self) {
        let pins = self.pins.checked_add(1).expect("pin count overflow");
        self.set_pins(pins);
    }

    /// Decrement the pin count for this object.
    pub(crate) fn unpin(&mut self) {
        let pins = self.pins.checked_sub(1).expect("pin count underflow");
        self.set_pins(pins);
    }

    /// Replace the pin count contribution of this object.
    ///
    /// The caller must ensure that the object is live.
    pub(crate) fn set_pins(&mut self, pins: u64) {
        let mut state = self.slot.state.lock();
        state.ownership.release(self.pins);
        state.ownership.retain(pins);
        self.pins = pins;
    }
}

impl Clone for DiskObject {
    fn clone(&self) -> Self {
        let mut state = self.slot.state.lock();
        state.ownership.retain(self.pins);

        Self {
            key: self.key,
            slot: self.slot.clone(),
            pins: self.pins,
            pending_reclaims: self.pending_reclaims.clone(),
        }
    }
}

impl Drop for DiskObject {
    fn drop(&mut self) {
        let mut state = self.slot.state.lock();
        if state.ownership.release(self.pins) {
            self.pending_reclaims.push(ReclamationCandidate {
                key: self.key,
                slot: self.slot.clone(),
            });
        }
    }
}

#[derive(Debug)]
pub struct TieredStorage {
    local: LocalBackingStore,
    remote: Option<RemoteBackingStore>,
    access_epoch: AtomicU64,
    catalog: RwLock<ObjectMap<SharedCatalogEntry>>,
    pending_reclaims: Arc<ReclamationQueue>,
}

impl TieredStorage {
    pub fn empty(local: LocalBackingStore, remote: Option<RemoteBackingStore>) -> Self {
        Self {
            local,
            remote,
            access_epoch: 1.into(),
            catalog: <_>::default(),
            pending_reclaims: <_>::default(),
        }
    }

    pub fn new_for_test() -> Self {
        Self::empty(
            BackingStore {
                object_store: Box::new(MemoryObjectStore::default()),
                budget: ByteBudget::unlimited(),
            },
            None,
        )
    }

    pub(super) fn local_budget(&self) -> &ByteBudget {
        &self.local.budget
    }

    pub fn metrics(&self) -> &Metrics {
        self.local.budget.metrics()
    }

    pub fn stat(&self, key: ObjectKey) -> Result<ObjectMetadata, ObjectStoreError> {
        let slot = self.catalog.read().get(&key).cloned().ok_or_else(|| unknown(key))?;
        let state = slot.state.lock();
        state.object.as_ref().map(Into::into).ok_or_else(|| unknown(key))
    }

    pub fn contains(&self, key: ObjectKey) -> bool {
        let maybe_slot = self.catalog.read().get(&key).cloned();
        maybe_slot.is_some_and(|slot| slot.state.lock().object.is_some())
    }

    pub fn write(&self, object: Object, retention: impl Into<DiskRetention>) -> Result<DiskObject, ObjectStoreError> {
        let size = object.size();
        let (key, bytes) = object.into_kv();
        assert_eq!(size, bytes.len() as u64);

        let pins = match retention.into() {
            DiskRetention::Evictable => 0,
            DiskRetention::Required => 1,
        };

        // Establish a [DiskObject] owning the object.
        //
        // The following locking protocol applies:
        //
        // 1. Lock the catalog and:
        //    - get or create the entry slot
        //    - increment the slot's `registering` counter (lock-free)
        //    - release the catalog lock
        // 2. Lock the entry slot and:
        //    - establish local pinning requirements
        //    - decrement the `registering` counter
        //    - release the entry slot
        // 3. Move the slot into the `DiskObject` owner
        //
        // Concurrent reclamation can't proceed during (1), and will skip the
        // slot before its lock can be acquired in (2).
        // Waiting for the slot lock doesn't require holding the catalog lock.
        // Concurrent eviction could remove the object if it gets the slot lock
        // first, but will skip it if we installed local pins in (2).
        let owner = {
            let slot = {
                let mut catalog = self.catalog.write();
                let slot = catalog.entry(key).or_default().clone();
                // Relaxed ordering is sufficient as we hold the catalog lock.
                let prev = slot.registering.fetch_add(1, Ordering::Relaxed);
                assert_ne!(prev, u64::MAX, "registration count overflow");
                slot
            };
            {
                let mut state = slot.state.lock();
                state.ownership.retain(pins);

                // Relaxed ordering is sufficient as we hold the slot lock.
                let prev = slot.registering.fetch_sub(1, Ordering::Relaxed);
                assert!(prev > 0);
            }

            DiskObject {
                key,
                slot,
                pins,
                pending_reclaims: self.pending_reclaims.clone(),
            }
        };

        let slot = &owner.slot;
        let mut state = slot.state.lock();
        let exists = {
            // If a permit exists, the object was written through this storage
            // instance. Therefore it definitely exists. Storage faults are
            // deferred to reads and evictions.
            match state.object.as_mut().filter(|entry| entry.permit.is_some()) {
                Some(entry) => {
                    entry.last_access_epoch = self.access_epoch();
                    true
                }
                None => false,
            }
        };
        if !exists {
            let permit = self.acquire_local_permit(size)?;
            let written_key = self.local.object_store.write(object_from_trusted_bytes(key, bytes))?;
            assert_eq!(written_key, key);

            state.object = Some(ObjectCatalogEntry {
                size,
                last_access_epoch: self.access_epoch(),
                permit: Some(permit),
            });
        }
        drop(state);

        Ok(owner)
    }

    pub fn read(&self, key: ObjectKey) -> Result<ObjectBytes, ObjectStoreError> {
        let mut source = None;
        self.read_with_source(key, &mut source)
    }

    pub(super) fn read_with_source(
        &self,
        key: ObjectKey,
        source: &mut Option<FaultSource>,
    ) -> Result<ObjectBytes, ObjectStoreError> {
        let slot = self.catalog.read().get(&key).cloned().ok_or_else(|| unknown(key))?;
        // Try to read from local storage first.
        {
            let mut state = slot.state.lock();
            let entry = state.object.as_mut().ok_or_else(|| unknown(key))?;
            let local = self.local.object_store.read(key)?;
            self.metrics()
                .lookup(key.metric_type(), CacheTier::Disk, local.is_some());
            if let Some(object) = local {
                *source = Some(FaultSource::Disk);
                entry.last_access_epoch = self.access_epoch();

                return Ok(object);
            }
        }

        // If remote storage is configured, promote the object into the local
        // tier.
        if let Some(remote) = &self.remote {
            let mut promotion =
                Promotion::prepare(key, &self.local, remote, &slot, |size| self.acquire_local_permit(size))?;
            let local = promotion.check(|key| self.local.object_store.read(key))?;
            self.metrics()
                .lookup(key.metric_type(), CacheTier::Disk, local.is_some());
            if let Some(object) = local {
                *source = Some(FaultSource::Disk);
                promotion.set_last_access(self.access_epoch());

                return Ok(object);
            }
            let bytes = promotion.install(source, || Some(self.access_epoch()))?;
            return Ok(bytes);
        }

        // Entry is in the catalog, but neither in local nor remote storage.
        // TODO: panic?
        Err(not_found(key))
    }

    /// Ensure that the previously stored backing `object` is present in the
    /// local tier.
    ///
    /// `object` will be pinned to the local tier, so its lifetime should be
    /// chosen accordingly -- when preparing a policy change transaction, clone
    /// the object slot's [DiskObject], so that the pin is valid only for as
    /// long as `object` is live.
    ///
    /// Once pinned, the method checks whether the object is present in local
    /// storage. If not, the object is fetched from the remote and installed
    /// locally.
    ///
    /// Returns an error if the object needs to be fetched, but remote storage
    /// is not enabled.
    ///
    /// Subject to the local disk budget.
    pub(crate) fn ensure_local(&self, object: &mut DiskObject) -> Result<(), ObjectStoreError> {
        let timer = self.metrics().timer();
        let result = self.ensure_local_tier_inner(object);
        let outcome = match &result {
            Ok(outcome) => *outcome,
            Err(_) => EnsureLocalOutcome::Failed,
        };
        self.metrics()
            .ensure_local(object.key().metric_type(), outcome, timer.nanos());

        result.map(drop)
    }

    fn ensure_local_tier_inner(&self, object: &mut DiskObject) -> Result<EnsureLocalOutcome, ObjectStoreError> {
        let key = object.key;
        let slot = self.catalog.read().get(&key).cloned().ok_or_else(|| unknown(key))?;
        // Ensure the object can't be evicted.
        object.pin();
        // Object is already in the local tier.
        if self.local.object_store.stat(key)?.is_some() {
            return Ok(EnsureLocalOutcome::LocalHit);
        }

        let Some(remote) = &self.remote else {
            return Err(ObjectStoreError::RemoteDisabled);
        };

        let promotion = Promotion::prepare(key, &self.local, remote, &slot, |size| self.acquire_local_permit(size))?;
        if promotion.check(|key| self.local.object_store.stat(key))?.is_some() {
            return Ok(EnsureLocalOutcome::ConcurrentHit);
        }
        // Don't update last access, as we're not requesting access.
        promotion
            .install(&mut None, || None)
            .map(|bytes| EnsureLocalOutcome::Promoted {
                bytes: bytes.len() as u64,
            })
    }

    /// Trim the local storage to the configured low watermark.
    ///
    /// See also: [Self::evict].
    pub fn trim(&self) -> Result<u64, ObjectStoreError> {
        self.evict(self.local.budget.config().low_water_bytes)
    }

    /// Trim the local storage until the accounted byte usage is at or below
    /// `target_usage`.
    ///
    /// Tries to reclaim orphaned objects, then the least recently used live
    /// objects. If no remote storage is configured, no live objects are
    /// evicted.
    ///
    /// For each candidate, the object is:
    ///
    ///   - uploaded to the remote storage
    ///   - then, removed from the local storage
    ///   - finally, its budget permit is dropped
    ///
    /// This means that, in case of failures, the object may be present in
    /// remote storage, local storage, or both. It is guaranteed that the object
    /// is not removed from local storage if remote storage fails.
    ///
    /// Returns the total number of bytes freed from local storage.
    pub fn evict(&self, target_usage: u64) -> Result<u64, ObjectStoreError> {
        let timer = self.metrics().timer();
        let result = self.evict_inner(target_usage);
        self.metrics().eviction(EvictionDirection::DiskToRemote, timer.nanos());
        result
    }

    fn evict_inner(&self, target_usage: u64) -> Result<u64, ObjectStoreError> {
        // Reclaim orphaned objects.
        let mut bytes_freed = self.reclaim()?;
        // If we don't have remote storage, we can't evict under budget
        // pressure.
        let Some(remote) = &self.remote else {
            return Ok(bytes_freed);
        };

        // Collect cloned slots, so we can release the catalog lock.
        let slots = self
            .catalog
            .read()
            .iter()
            .map(|(key, slot)| (*key, slot.clone()))
            .collect::<Vec<_>>();
        let mut candidates = slots
            .into_iter()
            .filter_map(|(key, slot)| {
                let last_access_epoch = {
                    // If the slot is locked, don't evict it.
                    let state = slot.state.try_lock()?;
                    // Nor if the object is pinned.
                    if state.ownership.is_pinned() {
                        return None;
                    }
                    // Filter out empty or non-resident slots.
                    let entry = state.object.as_ref()?;
                    entry.permit.as_ref()?;

                    entry.last_access_epoch
                };
                Some((last_access_epoch, key, slot))
            })
            .collect::<Vec<_>>();
        candidates.sort_unstable_by_key(|(last_access_epoch, ..)| *last_access_epoch);

        for (_, key, slot) in candidates {
            // Skip if the slot was locked meanwhile.
            let Some(mut state) = slot.state.try_lock() else {
                continue;
            };
            // Skip if the object got pinned meanwhile.
            if state.ownership.is_pinned() {
                continue;
            }
            // Stop if we already reached our target.
            if self.local.budget.usage().accounted_bytes <= target_usage {
                break;
            }
            // Skip if the object is no longer present.
            let Some(entry) = state.object.as_mut().filter(|entry| entry.permit.is_some()) else {
                continue;
            };
            let bytes = self.local.object_store.read(key)?.ok_or_else(|| not_found(key))?;
            remote.object_store.write(object_from_trusted_bytes(key, bytes))?;
            // SAFETY: The remote write succeeded. The slot lock excludes
            // concurrent local writes until removal and release of this
            // object's permit are complete.
            unsafe { self.local.object_store.remove(key)? };

            entry.permit.take();
            bytes_freed += entry.size;
            self.metrics()
                .evicted(key.metric_type(), EvictionDirection::DiskToRemote, entry.size);
        }

        Ok(bytes_freed)
    }

    /// Reclaim storage of orphaned objects.
    ///
    /// Cheap to call when there are no objects pending reclamation.
    /// This does **not** [evict][Self::evict] live objects.
    ///
    /// Returns the total number of bytes reclaimed.
    pub fn reclaim(&self) -> Result<u64, ObjectStoreError> {
        let timer = self.metrics().timer();
        let mut bytes_freed = 0;
        let mut candidates = self.pending_reclaims.take();
        if candidates.is_empty() {
            return Ok(bytes_freed);
        }

        // Impose a stable removal order for fault injection.
        candidates
            .sort_unstable_by_key(|candidate| (matches!(candidate.key, ObjectKey::Blob(_)), *candidate.key.as_bytes()));

        {
            let mut remaining = candidates.drain(..);
            while let Some(candidate) = remaining.next() {
                match self.reclaim_one(&candidate) {
                    Ok(ReclamationAttempt::Done(bytes)) => bytes_freed += bytes,
                    Ok(ReclamationAttempt::Retry) => self.pending_reclaims.push(candidate),
                    Err(e) => {
                        self.pending_reclaims.extend(iter::once(candidate).chain(remaining));
                        self.pending_reclaims.recycle(candidates);
                        self.metrics().reclamation(timer.nanos(), false);

                        return Err(e);
                    }
                }
            }
        }
        self.pending_reclaims.recycle(candidates);
        self.metrics().reclamation(timer.nanos(), true);

        Ok(bytes_freed)
    }

    fn reclaim_one(&self, candidate: &ReclamationCandidate) -> Result<ReclamationAttempt, ObjectStoreError> {
        let mut catalog = self.catalog.write();

        // Check that this is still the same slot.
        let is_current = catalog
            .get(&candidate.key)
            .is_some_and(|slot| Arc::ptr_eq(slot, &candidate.slot));
        if !is_current {
            return Ok(ReclamationAttempt::Done(0));
        }

        // Don't wait for a slot lock while holding the catalog lock.
        let Some(mut state) = candidate.slot.state.try_lock() else {
            return Ok(ReclamationAttempt::Retry);
        };

        // Don't reclaim while the slot is being initialized.
        if candidate.slot.registering.load(Ordering::Acquire) != 0 {
            return Ok(ReclamationAttempt::Retry);
        }

        // Ensure the slot hasn't been revived after it was enqueued for
        // reclamation.
        if !matches!(state.ownership, ObjectOwnership::Unreferenced) {
            return Ok(ReclamationAttempt::Done(0));
        }

        // SAFETY: There are no owners or pending registrations. Holding the
        // catalog lock prevents new registrations until removal completes.
        unsafe {
            self.local.object_store.remove(candidate.key)?;
        }

        // Release capacity only after successful object store removal.
        let mut bytes_freed = 0;
        if let Some(object) = state.object.take()
            && object.permit.is_some()
        {
            bytes_freed = object.size;
            drop(object);
            self.metrics().reclaimed(candidate.key.metric_type(), bytes_freed);
        }
        catalog.remove(&candidate.key);

        Ok(ReclamationAttempt::Done(bytes_freed))
    }

    fn access_epoch(&self) -> u64 {
        self.access_epoch.fetch_add(1, Ordering::Relaxed)
    }

    /// Acquire a [BudgetPermit] to store `size` bytes in the local tier.
    ///
    /// Tries once to evict objects when permit acquisition fails.
    fn acquire_local_permit(&self, size: u64) -> Result<BudgetPermit, ObjectStoreError> {
        self.acquire_local_permit_without_eviction(size).or_else(|_| {
            self.trim()?;
            self.acquire_local_permit_without_eviction(size)
        })
    }

    pub(super) fn acquire_local_permit_without_eviction(&self, size: u64) -> Result<BudgetPermit, ObjectStoreError> {
        self.local.budget.acquire(size).map_err(Into::into)
    }

    pub(crate) fn hardlink_or_write(&self, object: &DiskObject, dst: impl AsRef<Path>, fsync: Fsync) -> io::Result<()> {
        let _guard = object.slot.state.lock();
        self.local
            .object_store
            .hardlink_to(object.key, dst.as_ref(), fsync)
            .or_else(|e| {
                if e.kind() == io::ErrorKind::Unsupported {
                    let bytes = self
                        .local
                        .object_store
                        .read(object.key)
                        .map_err(io::Error::other)?
                        .expect("object must exist locally");

                    write_atomically(&bytes, dst.as_ref(), fsync)
                } else {
                    Err(e)
                }
            })
    }

    /// Fault the object `key` from either the local or remote tier.
    ///
    /// If the object is not present locally, it is read from remote storage
    /// without promoting it into the local tier.
    pub(super) fn fault_object_blocking(&self, key: ObjectKey) -> Result<Object, ObjectStoreError> {
        let bytes = match self.local.object_store.read(key)? {
            Some(bytes) => bytes,
            None => self
                .remote
                .as_ref()
                .ok_or_else(|| not_found(key))?
                .object_store
                .read(key)?
                .ok_or_else(|| not_found(key))?,
        };

        Ok(object_from_trusted_bytes(key, bytes))
    }

    /// Async version of [Self::fault_object_blocking].
    pub(super) async fn fault_object(&self, key: ObjectKey) -> Result<Object, ObjectStoreError> {
        let bytes = match self.local.object_store.async_read(key).await? {
            Some(bytes) => bytes,
            None => self
                .remote
                .as_ref()
                .ok_or_else(|| not_found(key))?
                .object_store
                .async_read(key)
                .await?
                .ok_or_else(|| not_found(key))?,
        };

        Ok(object_from_trusted_bytes(key, bytes))
    }

    pub(crate) fn stat_local(&self, object: &DiskObject) -> Result<Option<ObjectMetadata>, ObjectStoreError> {
        self.local.object_store.stat(object.key)
    }
}

fn object_from_trusted_bytes(key: ObjectKey, bytes: ObjectBytes) -> Object {
    let inner = match key {
        ObjectKey::Page(hash) => ObjectInner::Page { hash, bytes },
        ObjectKey::Blob(hash) => ObjectInner::Blob { hash, bytes },
    };
    Object { inner }
}

pub(crate) fn write_atomically(data: &[u8], path: &Path, fsync: Fsync) -> io::Result<()> {
    let dir = path.parent().expect("output path must have a parent");

    let mut tmp = NamedTempFile::new_in(dir)?;
    tmp.write_all(data)?;
    if let Fsync::Require = fsync {
        tmp.as_file().sync_data()?;
    }
    tmp.persist(path)?;

    if let Fsync::Require = fsync {
        #[cfg(not(target_os = "windows"))]
        fs::File::open(dir)?.sync_all()?;
    }

    Ok(())
}

/// Helper struct for promoting an object from remote to local storage.
struct Promotion<'a> {
    key: ObjectKey,
    permit: BudgetPermit,
    local: &'a LocalBackingStore,
    remote: &'a RemoteBackingStore,
    state: MutexGuard<'a, ObjectState>,
}

impl<'a> Promotion<'a> {
    /// Prepare a promotion.
    ///
    /// Proceeds as follows:
    ///
    /// - Check that the object is present in remote storage
    ///   and determine its size.
    /// - Acquire a local storage permit by calling `acquire_permit`.
    ///   This may trigger eviction.
    /// - Lock the object slot after possible eviction.
    ///
    /// The slot lock is stored in `Self`.
    fn prepare(
        key: ObjectKey,
        local: &'a LocalBackingStore,
        remote: &'a RemoteBackingStore,
        slot: &'a ObjectSlot,
        acquire_permit: impl FnOnce(u64) -> Result<BudgetPermit, ObjectStoreError>,
    ) -> Result<Self, ObjectStoreError> {
        let ObjectMetadata { size } = remote.object_store.stat(key)?.ok_or_else(|| not_found(key))?;
        let permit = acquire_permit(size)?;
        let state = slot.state.lock();
        if state.object.is_none() {
            return Err(unknown(key));
        }

        Ok(Self {
            key,
            permit,
            local,
            remote,
            state,
        })
    }

    /// With the slot lock held, run `f`.
    ///
    /// To be used for checking if another writer has installed the object
    /// already, while [Self::prepare] had not already acquired the slot lock.
    fn check<T>(&self, f: impl FnOnce(ObjectKey) -> Result<T, ObjectStoreError>) -> Result<T, ObjectStoreError> {
        f(self.key)
    }

    /// Update the last access of the object.
    ///
    /// To be called when [Self::check] is used to short-circuit the promotion,
    /// but the object should still be marked as accessed.
    fn set_last_access(&mut self, epoch: u64) {
        let entry = self
            .state
            .object
            .as_mut()
            .expect("object presence checked during prepare");
        entry.last_access_epoch = epoch;
    }

    /// Fetch the object from the remote and write it to the local storage, then
    /// install the permit and optionally update the last access epoch.
    fn install(
        mut self,
        source: &mut Option<FaultSource>,
        access_epoch: impl FnOnce() -> Option<u64>,
    ) -> Result<ObjectBytes, ObjectStoreError> {
        let bytes = self
            .remote
            .object_store
            .read(self.key)?
            .ok_or_else(|| not_found(self.key))?;
        // Keep the remote source if writing the local copy fails.
        *source = Some(FaultSource::Remote);
        self.local
            .object_store
            .write(object_from_trusted_bytes(self.key, bytes.clone()))?;
        let entry = self
            .state
            .object
            .as_mut()
            .expect("object presence checked during prepare");
        if let Some(epoch) = access_epoch() {
            entry.last_access_epoch = epoch;
        }
        entry.permit = Some(self.permit);

        Ok(bytes)
    }
}

#[cfg(test)]
impl TieredStorage {
    /// Make a [TieredStorage] that can be made to fail read access when the
    /// returned atomic bool is set to `true`.
    pub(crate) fn with_failing_reads_for_test() -> (Self, Arc<std::sync::atomic::AtomicBool>) {
        use std::{
            io,
            sync::atomic::{AtomicBool, Ordering},
        };

        #[derive(Debug, Default)]
        struct FailingReads {
            inner: MemoryObjectStore,
            fail_reads: Arc<AtomicBool>,
        }

        impl ObjectStore for FailingReads {
            fn stat(&self, key: ObjectKey) -> Result<Option<ObjectMetadata>, ObjectStoreError> {
                self.inner.stat(key)
            }

            fn read(&self, key: ObjectKey) -> Result<Option<ObjectBytes>, ObjectStoreError> {
                if self.fail_reads.load(Ordering::Relaxed) {
                    return Err(io::Error::other("injected object-store read failure").into());
                }
                self.inner.read(key)
            }

            fn write(&self, object: Object) -> Result<ObjectKey, ObjectStoreError> {
                self.inner.write(object)
            }
        }

        unsafe impl RemoveObject for FailingReads {
            unsafe fn remove(&self, key: ObjectKey) -> Result<(), ObjectStoreError> {
                // SAFETY: Forward caller requirements.
                unsafe { self.inner.remove(key) }
            }
        }

        impl HardlinkObject for FailingReads {}

        impl MemoryUsage for FailingReads {
            fn heap_usage(&self) -> usize {
                self.inner.heap_usage()
            }
        }

        #[async_trait]
        impl AsyncObjectStore for FailingReads {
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

        let store = FailingReads::default();
        let fail_reads = store.fail_reads.clone();
        (
            Self::empty(
                LocalBackingStore {
                    object_store: Box::new(store),
                    budget: ByteBudget::unlimited(),
                },
                None,
            ),
            fail_reads,
        )
    }

    pub fn reclaim_pending(&self) -> bool {
        self.pending_reclaims.have_entries.load(Ordering::Acquire)
    }
}

impl MemoryUsage for TieredStorage {
    fn heap_usage(&self) -> usize {
        // Catalog slots are shared with DiskObject and reclamation candidates,
        // report them here once.
        let catalog_bytes = {
            let catalog = self.catalog.read();
            catalog.allocation_size() + catalog.len() * (2 * size_of::<usize>() + size_of::<ObjectSlot>())
        };

        self.local.heap_usage() + self.remote.heap_usage() + catalog_bytes + self.pending_reclaims.heap_usage()
    }
}

#[derive(Debug)]
struct ObjectCatalogEntry {
    size: u64,
    last_access_epoch: u64,
    /// The local tier budget permit.
    ///
    /// `Some` if the object is resident, otherwise `None`.
    permit: Option<BudgetPermit>,
}

fn not_found(key: ObjectKey) -> ObjectStoreError {
    ObjectStoreError::MissingObject(key)
}

fn unknown(key: ObjectKey) -> ObjectStoreError {
    ObjectStoreError::UnknownObject(key)
}

#[derive(Debug)]
struct ReclamationCandidate {
    key: ObjectKey,
    slot: Arc<ObjectSlot>,
}

enum ReclamationAttempt {
    Done(u64),
    Retry,
}

#[derive(Debug, Default)]
struct ReclamationBuffers {
    current: Vec<ReclamationCandidate>,
    scratch: Option<Vec<ReclamationCandidate>>,
}

#[derive(Debug, Default)]
struct ReclamationQueue {
    have_entries: AtomicBool,
    buffers: Mutex<ReclamationBuffers>,
}

impl ReclamationQueue {
    fn push(&self, candidate: ReclamationCandidate) {
        let mut buffers = self.buffers.lock();
        buffers.current.push(candidate);
        self.have_entries.store(true, Ordering::Release);
    }

    fn extend(&self, candidates: impl IntoIterator<Item = ReclamationCandidate>) {
        let mut buffers = self.buffers.lock();
        buffers.current.extend(candidates);
        self.have_entries.store(!buffers.current.is_empty(), Ordering::Release);
    }

    fn take(&self) -> Vec<ReclamationCandidate> {
        if !self.have_entries.swap(false, Ordering::AcqRel) {
            return Vec::new();
        }

        let mut buffers = self.buffers.lock();
        let scratch = buffers.scratch.take().unwrap_or_default();
        mem::replace(&mut buffers.current, scratch)
    }

    fn recycle(&self, scratch: Vec<ReclamationCandidate>) {
        assert!(scratch.is_empty());

        let mut buffers = self.buffers.lock();
        if buffers.scratch.is_none() {
            buffers.scratch.replace(scratch);
        }
    }
}

impl MemoryUsage for ReclamationQueue {
    fn heap_usage(&self) -> usize {
        let capacity = {
            let buffers = self.buffers.lock();
            buffers.current.capacity() + buffers.scratch.as_ref().map_or(0, Vec::capacity)
        };

        // Candidates borrow slots counted through the storage catalog.
        capacity * size_of::<ReclamationCandidate>()
    }
}

#[cfg(test)]
mod tests;
