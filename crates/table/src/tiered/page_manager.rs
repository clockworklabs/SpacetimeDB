use super::metrics::{with_fault, CacheTier, EvictionDirection, Fault, Metrics, ObjectType};
use std::{
    collections::BTreeMap,
    ops::{Deref, DerefMut},
    sync::{Arc, Weak},
};

use parking_lot::{
    ArcMutexGuard, ArcRwLockReadGuard, ArcRwLockWriteGuard, Mutex, MutexGuard, RawMutex, RawRwLock, RwLockWriteGuard,
};
use spacetimedb_data_structures::object_pool::{Pool, PooledObject};
use spacetimedb_lib::bsatn;
use spacetimedb_memory_usage::MemoryUsage;
use spacetimedb_sats::layout::Size;

use crate::{
    blob_store::BlobHash,
    indexes::{max_rows_in_page, PAGE_SIZE},
    page::{Page, PageMetadata},
    page_pool::PagePool,
    row_type_visitor::VarLenVisitorProgram,
    tiered::{
        error::{EvictionError, PageError},
        map::PageHash,
        mem::{self, EvictionSource, PageEvictionCandidate, PageFrame, PageId, PooledPage},
        storage::{DiskObject, TieredStorage},
        BudgetExceeded, BudgetPermit, ByteBudget, ByteBudgetConfig, ByteBudgetUsage, EvictionPolicy, ResidentObjects,
    },
};

#[cfg(test)]
use crate::var_len::VarLenMembers;

/// RAII read lock guard that dereferences to [Page].
///
/// Created by [PageFrame::read()].
pub struct PageFrameReadGuard {
    guard: ArcRwLockReadGuard<RawRwLock, PooledPage>,
    #[allow(unused)]
    pin: Arc<PageFrame>,
}

impl Deref for PageFrameReadGuard {
    type Target = Page;

    fn deref(&self) -> &Self::Target {
        &self.guard
    }
}

/// The layout needed to read blob hashes from a table's resident pages.
#[derive(Clone, Debug)]
pub(super) struct PageBlobVisitor {
    pub row_size: Size,
    pub program: VarLenVisitorProgram,
}

impl PageBlobVisitor {
    pub(super) fn collect(&self, page: &Page) -> PageBlobReferences {
        use crate::var_len::VarLenMembers;

        let mut counts = BTreeMap::<_, u16>::new();
        for offset in page.iter_fixed_len(self.row_size) {
            let row = page.get_row_data(offset, self.row_size);
            // SAFETY: The page belongs to the table whose layout supplied this visitor.
            for reference in unsafe { self.program.visit_var_len(row) }.filter(|reference| reference.is_large_blob()) {
                // SAFETY: A live blob reference points to a granule containing its hash.
                let granule = unsafe { page.iter_var_len_object(reference.first_granule) }
                    .next()
                    .expect("large blob has a hash granule");
                // Each reference owns a hash granule, so the count fits in u16.
                *counts.entry(granule.blob_hash()).or_default() += 1;
            }
        }

        PageBlobReferences((!counts.is_empty()).then(|| counts.into_iter().collect()))
    }
}

/// Sorted blob hashes and their uses. Pages without blob references allocate nothing.
#[derive(Clone, Debug, Default)]
pub struct PageBlobReferences(Option<Arc<[(BlobHash, u16)]>>);

impl PageBlobReferences {
    pub fn as_slice(&self) -> &[(BlobHash, u16)] {
        self.0.as_deref().unwrap_or_default()
    }
}

/// Cached blob uses for a resident page. The blobs themselves may be on any tier.
#[derive(Debug)]
pub struct ResidentPageBlobReferences {
    visitor: Option<Arc<PageBlobVisitor>>,
    summary: Option<PageBlobReferences>,
}

impl ResidentPageBlobReferences {
    fn new(visitor: Option<Arc<PageBlobVisitor>>) -> Self {
        Self { visitor, summary: None }
    }

    pub(super) fn get(&mut self, page: impl FnOnce() -> PageFrameReadGuard) -> &PageBlobReferences {
        self.summary.get_or_insert_with(|| {
            self.visitor
                .as_ref()
                .map_or_else(PageBlobReferences::default, |visitor| visitor.collect(&page()))
        })
    }
}

/// RAII write lock guard that dereferences to [Page].
///
/// Dropping the guard marks the corresponding [PageSlot] dirty and recomputes
/// the [PageMetadata].
///
/// Created by [PageFrame::write].
pub struct PageFrameWriteGuard {
    // NOTE: declaration order ensures locks are released in reverse acquisition
    // order.
    /// Write guard for the page allocation.
    page_guard: ArcRwLockWriteGuard<RawRwLock, PooledPage>,
    /// Write guard for the page slot.
    /// When the guard is dropped, the slot needs to be marked dirty and the
    /// page metadata updated.
    slot_guard: ArcMutexGuard<RawMutex, PageSlot>,

    /// The locks don't consume a strong count for the frame, so we keep one
    /// here to keep it pinned.
    pin: Arc<PageFrame>,

    /// Needed to re-compute the metadata.
    fixed_row_size: Size,
}

impl PageFrameWriteGuard {
    pub fn into_page_handle(self) -> PageHandle {
        PageHandle {
            frame: Arc::clone(&self.pin),
        }
    }
}

impl Deref for PageFrameWriteGuard {
    type Target = Page;

    fn deref(&self) -> &Self::Target {
        &self.page_guard
    }
}

impl DerefMut for PageFrameWriteGuard {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.page_guard
    }
}

impl Drop for PageFrameWriteGuard {
    fn drop(&mut self) {
        let new_metadata = self.page_guard.metadata(self.fixed_row_size);
        let PageSlot::Resident {
            handle: _,
            metadata,
            blob_references,
            backing,
            eviction_policy: _,
        } = &mut *self.slot_guard
        else {
            unreachable!("slot lock serves as proof that page is resident")
        };
        *metadata = new_metadata;
        blob_references.summary = None;
        backing.take();
    }
}

/// A handle to a [PageSlot], i.e. a page that can be absent, resident, or
/// non-resident.
///
/// The public API is read-only.
#[derive(Clone, Debug)]
pub struct PageSlotHandle {
    slot: Arc<Mutex<PageSlot>>,
}

impl PageSlotHandle {
    pub fn is_resident(&self) -> bool {
        self.slot.lock().is_resident()
    }

    pub fn is_absent(&self) -> bool {
        self.slot.lock().is_absent()
    }

    pub fn has_space_for_row(&self, fixed_row_size: Size, num_var_len_granules: usize) -> Option<bool> {
        self.slot.lock().has_space_for_row(fixed_row_size, num_var_len_granules)
    }

    pub fn is_full(&self, fixed_row_size: Size) -> Option<bool> {
        self.slot.lock().is_full(fixed_row_size)
    }

    pub fn available_var_len_granules(&self) -> Option<usize> {
        self.slot.lock().available_var_len_granules()
    }

    pub fn bytes_used_by_rows(&self) -> usize {
        self.slot.lock().bytes_used_by_rows()
    }

    pub fn metadata(&self) -> Option<PageMetadata> {
        self.slot.lock().metadata()
    }

    pub fn page(&self) -> Option<PageHandle> {
        self.slot.lock().page().cloned()
    }

    pub fn page_id(&self) -> Option<PageId> {
        self.slot.lock().page_id()
    }

    pub(super) fn downgrade(&self) -> WeakPageSlotHandle {
        WeakPageSlotHandle {
            slot: Arc::downgrade(&self.slot),
        }
    }

    pub(super) fn lock_ref(&self) -> MutexGuard<'_, PageSlot> {
        self.slot.lock()
    }

    pub(super) fn try_lock_ref(&self) -> Option<MutexGuard<'_, PageSlot>> {
        self.slot.try_lock()
    }

    pub(super) fn lock_owned(&self) -> ArcMutexGuard<RawMutex, PageSlot> {
        self.slot.lock_arc()
    }

    pub(super) fn free(&self) {
        let mut slot = self.slot.lock();
        *slot = PageSlot::Absent;
    }
}

#[cfg(test)]
impl PageSlotHandle {
    pub unsafe fn reconstruct_bytes_used_by_rows(
        &self,
        fixed_row_size: Size,
        var_len_visitor: &impl VarLenMembers,
    ) -> usize {
        let slot = self.slot.lock();
        unsafe { slot.reconstruct_bytes_used_by_rows(fixed_row_size, var_len_visitor) }
    }

    pub fn reconstruct_num_rows(&self) -> usize {
        self.slot.lock().reconstruct_num_rows()
    }
}

impl MemoryUsage for PageSlotHandle {
    fn heap_usage(&self) -> usize {
        let (maybe_resident, blob_references_bytes) = {
            let slot = self.slot.lock();
            let references = match &*slot {
                PageSlot::Absent => None,
                PageSlot::Resident { blob_references, .. } => blob_references.summary.as_ref(),
                PageSlot::NonResident { blob_references, .. } => Some(blob_references),
            };
            let bytes = references
                .and_then(|references| references.0.as_ref())
                .map_or(0, |hashes| {
                    // Charge the summary to its slot. A capture may hold a temporary clone.
                    2 * size_of::<usize>() + size_of_val(hashes.as_ref())
                });
            (slot.page().cloned(), bytes)
        };
        let refcounts = size_of::<usize>() * 2;
        refcounts
            + size_of::<Mutex<PageSlot>>()
            + blob_references_bytes
            + maybe_resident.as_ref().map_or(0, MemoryUsage::heap_usage)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct WeakPageSlotHandle {
    slot: Weak<Mutex<PageSlot>>,
}

impl WeakPageSlotHandle {
    pub fn upgrade(&self) -> Option<PageSlotHandle> {
        self.slot.upgrade().map(|slot| PageSlotHandle { slot })
    }
}

/// State of a page.
#[derive(Debug)]
#[allow(unused)]
pub enum PageSlot {
    /// The page has been freed, so the slot is empty.
    /// This exists to maintain stable [PageIndex]es.
    Absent,
    /// The page is resident in memory.
    Resident {
        handle: PageHandle,
        metadata: PageMetadata,
        blob_references: ResidentPageBlobReferences,
        // `Some` if the page is clean and present in backing storage.
        backing: Option<DiskObject>,
        eviction_policy: EvictionPolicy,
    },
    /// The page is not resident in memory.
    #[allow(unused)]
    NonResident {
        metadata: PageMetadata,
        blob_visitor: Option<Arc<PageBlobVisitor>>,
        blob_references: PageBlobReferences,
        backing: DiskObject,
    },
}

impl PageSlot {
    pub(super) fn set_blob_visitor(&mut self, visitor: Option<Arc<PageBlobVisitor>>) {
        match self {
            Self::Absent => {}
            Self::Resident { blob_references, .. } => blob_references.visitor = visitor,
            Self::NonResident { blob_visitor, .. } => *blob_visitor = visitor,
        }
    }

    pub fn is_resident(&self) -> bool {
        matches!(self, Self::Resident { .. })
    }

    pub fn is_absent(&self) -> bool {
        matches!(self, Self::Absent)
    }

    pub fn has_space_for_row(&self, fixed_row_size: Size, num_var_len_granules: usize) -> Option<bool> {
        match self {
            Self::Absent => None,
            Self::Resident { metadata, .. } | PageSlot::NonResident { metadata, .. } => {
                Some(metadata.has_space_for_row(fixed_row_size, num_var_len_granules))
            }
        }
    }

    pub fn is_full(&self, fixed_row_size: Size) -> Option<bool> {
        match self {
            Self::Absent => None,
            Self::Resident { metadata, .. } | PageSlot::NonResident { metadata, .. } => {
                Some(metadata.is_full(fixed_row_size))
            }
        }
    }

    pub fn available_var_len_granules(&self) -> Option<usize> {
        match self {
            Self::Absent => None,
            Self::Resident { metadata, .. } | PageSlot::NonResident { metadata, .. } => {
                Some(metadata.available_var_len_granules())
            }
        }
    }

    pub fn bytes_used_by_rows(&self) -> usize {
        match self {
            Self::Absent => 0,
            Self::Resident { metadata, .. } | PageSlot::NonResident { metadata, .. } => {
                metadata.bytes_used_by_rows as _
            }
        }
    }

    pub fn metadata(&self) -> Option<PageMetadata> {
        match self {
            Self::Absent => None,
            Self::Resident { metadata, .. } | Self::NonResident { metadata, .. } => Some(*metadata),
        }
    }

    pub fn page_id(&self) -> Option<PageId> {
        match self {
            Self::Resident { handle, .. } => Some(handle.page_id()),
            Self::NonResident { .. } | Self::Absent => None,
        }
    }

    fn page(&self) -> Option<&PageHandle> {
        match self {
            Self::Absent | PageSlot::NonResident { .. } => None,
            Self::Resident { handle, .. } => Some(handle),
        }
    }
}

#[cfg(test)]
impl PageSlot {
    pub unsafe fn reconstruct_bytes_used_by_rows(
        &self,
        fixed_row_size: Size,
        var_len_visitor: &impl VarLenMembers,
    ) -> usize {
        match self {
            PageSlot::Absent => 0,
            PageSlot::Resident { handle, .. } => {
                let page = handle.read();
                unsafe { page.reconstruct_bytes_used_by_rows(fixed_row_size, var_len_visitor) }
            }
            PageSlot::NonResident { metadata, .. } => {
                use crate::var_len::VarLenGranule;

                let fixed_row_bytes = metadata.num_rows as usize * fixed_row_size.len();
                let var_len_bytes = metadata.available_var_len_granules() * VarLenGranule::SIZE.len();
                fixed_row_bytes + var_len_bytes
            }
        }
    }

    pub fn reconstruct_num_rows(&self) -> usize {
        match self {
            PageSlot::Absent => 0,
            PageSlot::Resident { handle, .. } => handle.read().reconstruct_num_rows(),
            PageSlot::NonResident { metadata, .. } => metadata.num_rows as _,
        }
    }
}

/// A handle to a page.
///
/// Guarantees that the page is resident for as long as the handle is live.
#[derive(Clone, Debug)]
pub struct PageHandle {
    frame: Arc<PageFrame>,
}

impl PageHandle {
    pub fn page_id(&self) -> PageId {
        self.frame.id
    }

    pub fn is_pinned(&self) -> bool {
        Arc::strong_count(&self.frame) > 1
    }

    pub fn read(&self) -> PageFrameReadGuard {
        PageFrameReadGuard {
            guard: self.frame.read(),
            pin: self.frame.clone(),
        }
    }

    pub const fn size(&self) -> u64 {
        PAGE_SIZE as u64
    }

    pub fn serialize_for_storage(&self) -> (PageHash, Vec<u8>) {
        let mut guard = self.frame.write_ref();
        let hash = PageHash::from(&mut **guard);
        let guard = RwLockWriteGuard::downgrade(guard);
        let bytes = bsatn::to_vec(&**guard).unwrap();

        (hash, bytes)
    }

    /// Obtain a write lock for the page allocation, while holding a write lock
    /// on the page slot.
    ///
    /// The method is marked unsafe to enforce stating the below safety
    /// invariants in a comment at call sites.
    ///
    /// # Safety
    ///
    /// The caller guarantees that the page is faulted, i.e. the slot is
    /// `PageSlot::Resident`. The slot must contain this handle's [PageFrame].
    unsafe fn write(&self, slot_guard: ArcMutexGuard<RawMutex, PageSlot>, fixed_row_size: Size) -> PageFrameWriteGuard {
        assert!(matches!(
            &*slot_guard,
            PageSlot::Resident { handle, .. }
                if Arc::ptr_eq(&handle.frame, &self.frame)
        ));
        PageFrameWriteGuard {
            page_guard: self.frame.write(),
            slot_guard,

            pin: self.frame.clone(),

            fixed_row_size,
        }
    }
}

impl MemoryUsage for PageHandle {
    fn heap_usage(&self) -> usize {
        let refcount = std::mem::size_of::<usize>() * 2;
        let buffer_heap_usage = self.frame.heap_usage();

        refcount + buffer_heap_usage
    }
}

/// A page allocation, along with its [PageMetadata].
///
/// Created during commit planning ([crate::table::Table::prepare_commit()]),
/// respectively [PageManager::reserve()]. A registered page can be registered
/// with the page manager infallibly (see [PageManager::redeem()]).
pub struct ReservedPage {
    inner: mem::ReservedPage,
    metadata: PageMetadata,
}

impl ReservedPage {
    pub(super) fn into_resident(self) -> (Box<Page>, BudgetPermit) {
        self.inner.into_resident()
    }
}

/// A cached page remains allocated and charged to its original memory budget.
/// Moving its permit with it avoids locking the accounting counter on every reuse.
/// Dropping this pair when the cache is full or destroyed releases both resources.
#[derive(Debug)]
struct CachedResidentPage {
    page: Box<Page>,
    permit: BudgetPermit,
}

impl MemoryUsage for CachedResidentPage {
    fn heap_usage(&self) -> usize {
        self.page.heap_usage()
    }
}

impl PooledObject for CachedResidentPage {
    type ResidentBytesStorage = ();
    fn resident_object_bytes(_: &(), count: usize) -> usize {
        count * std::mem::size_of::<Page>()
    }
    fn add_to_resident_object_bytes(_: &(), _: usize) {}
    fn sub_from_resident_object_bytes(_: &(), _: usize) {}
}

/// The page manager for a database.
///
/// Manages page allocations, eviction and faulting.
/// A page manager receives a [ByteBudget] that controls how many pages it may
/// allocate.
#[derive(Debug)]
pub struct PageManager {
    pool: PagePool,
    resident_cache: Pool<CachedResidentPage>,
    resident: Arc<ResidentObjects>,
    pub(super) storage: Arc<TieredStorage>,
    eviction: Arc<PageEviction>,
}

impl PageManager {
    /// Wrap a memory table's page in a tiered slot, keeping its allocation and
    /// memory charge. An empty slot must stay empty to preserve page indices.
    pub(super) fn adopt_resident(
        &self,
        page: Option<(Box<Page>, BudgetPermit)>,
        fixed_row_size: Size,
        eviction_policy: EvictionPolicy,
        blob_visitor: Option<Arc<PageBlobVisitor>>,
    ) -> PageSlotHandle {
        let Some((page, permit)) = page else {
            return PageSlotHandle {
                slot: Arc::new(Mutex::new(PageSlot::Absent)),
            };
        };
        let metadata = page.metadata(fixed_row_size);
        let inner = self
            .resident
            .reserve_page_with_permit(permit, PooledPage::new(page, self.pool.clone()));
        let (slot, _) = self.redeem_pinned(ReservedPage { inner, metadata }, eviction_policy, blob_visitor);
        slot
    }

    /// Take a loaded page out of its slot so a memory table can own it directly.
    /// The caller must release all other slot handles, page pins, and read/write
    /// guards first; unwrapping the Arcs below checks that requirement.
    pub(super) fn detach_resident(&self, slot: PageSlotHandle) -> Option<(Box<Page>, BudgetPermit)> {
        let slot = Arc::try_unwrap(slot.slot)
            .expect("page ownership transfer requires exclusive slot ownership")
            .into_inner();
        match slot {
            PageSlot::Absent => None,
            PageSlot::Resident { handle, .. } => Some(self.resident.detach_page(handle.frame)),
            PageSlot::NonResident { .. } => {
                unreachable!("conversion preparation loaded and pinned every page")
            }
        }
    }

    pub(super) fn has_unlimited_budget(&self) -> bool {
        self.resident.has_unlimited_budget()
    }

    pub(super) fn reserve_resident(
        &self,
        fixed_row_size: Size,
        memory_limit_exempt: bool,
    ) -> Result<(Box<Page>, BudgetPermit), BudgetExceeded> {
        if !self.has_unlimited_budget() {
            let permit = self.resident.acquire_resident_page(memory_limit_exempt)?;
            return Ok((self.pool.take_with_fixed_row_size(fixed_row_size), permit));
        }
        let CachedResidentPage { page, permit } = self.resident_cache.take(
            |cached| cached.page.reset_for(max_rows_in_page(fixed_row_size)),
            || CachedResidentPage {
                permit: self
                    .resident
                    .acquire_resident_page(false)
                    .expect("an unlimited budget cannot reject a resident page"),
                page: self.pool.take_with_fixed_row_size(fixed_row_size),
            },
        );
        Ok((page, permit))
    }

    pub(super) fn recycle_resident(&self, page: Box<Page>, permit: BudgetPermit) {
        if self.has_unlimited_budget() {
            self.resident_cache.put(CachedResidentPage { page, permit });
        } else {
            // Idle pages must not keep consuming a finite memory allowance.
            self.pool.put(page);
            drop(permit);
        }
    }

    pub(super) fn restored_permit(&self) -> BudgetPermit {
        self.resident.restored_page_permit()
    }

    pub fn new(resident: Arc<ResidentObjects>, pool: PagePool, storage: Arc<TieredStorage>) -> Self {
        // Bound this cache by the configured page-pool capacity.
        let resident_cache =
            Pool::new(usize::try_from(pool.capacity()).expect("existing pool capacity fits the address space"));
        let eviction = Arc::new(PageEviction {
            resident: resident.clone(),
            storage: storage.clone(),
            candidates: Mutex::new(Vec::new()),
        });
        resident.register_eviction_source(EvictionSource::Pages(Arc::downgrade(&eviction)));

        Self {
            pool,
            resident_cache,
            eviction,
            resident,
            storage,
        }
    }

    pub fn new_for_test() -> Self {
        Self::new(
            ResidentObjects::new(ByteBudget::unlimited()).into(),
            PagePool::new_for_test(),
            TieredStorage::new_for_test().into(),
        )
    }

    pub fn metrics(&self) -> &Metrics {
        self.resident.metrics()
    }

    /// Get the [PageHandle] at the given `slot`, or fault it in.
    ///
    /// Returns `Ok(None)` if the page is absent.
    pub fn get(&self, slot: &PageSlotHandle, eviction_policy: EvictionPolicy) -> Result<Option<PageHandle>, PageError> {
        with_fault(|fault| self.get_with_fault(slot, eviction_policy, fault))
    }

    pub(super) fn get_with_fault<'a>(
        &'a self,
        slot: &PageSlotHandle,
        eviction_policy: EvictionPolicy,
        fault: &mut Option<Fault<'a>>,
    ) -> Result<Option<PageHandle>, PageError> {
        self.may_fault(slot, &mut slot.lock_ref(), eviction_policy, fault)
    }

    /// Get a [PageFrameWriteGuard] for the page at the given `slot`.
    ///
    /// The page is faulted in if necessary.
    ///
    /// # Panics
    ///
    /// The caller must ensure that the page is present (i.e. the slot is not
    /// [PageSlot::Absent]). The method panics if the page is absent.
    pub fn get_mut(
        &self,
        slot: &PageSlotHandle,
        eviction_policy: EvictionPolicy,
        fixed_row_size: Size,
    ) -> Result<PageFrameWriteGuard, PageError> {
        with_fault(|fault| self.get_mut_with_fault(slot, eviction_policy, fixed_row_size, fault))
    }

    pub(super) fn get_mut_with_fault<'a>(
        &'a self,
        slot: &PageSlotHandle,
        eviction_policy: EvictionPolicy,
        fixed_row_size: Size,
        fault: &mut Option<Fault<'a>>,
    ) -> Result<PageFrameWriteGuard, PageError> {
        let mut slot_guard = slot.lock_owned();
        let handle = self
            .may_fault(slot, &mut slot_guard, eviction_policy, fault)?
            .expect("page requested for mutation to be present");
        // SAFETY: We just faulted the page, so the handle contains the resident
        // frame we want to lock.
        Ok(unsafe { handle.write(slot_guard, fixed_row_size) })
    }

    fn may_fault<'a>(
        &'a self,
        slot: &PageSlotHandle,
        slot_guard: &mut PageSlot,
        eviction_policy: EvictionPolicy,
        fault: &mut Option<Fault<'a>>,
    ) -> Result<Option<PageHandle>, PageError> {
        match &*slot_guard {
            PageSlot::Absent => Ok(None),
            PageSlot::Resident {
                handle,
                eviction_policy: cached_eviction_policy,
                ..
            } => {
                self.metrics().lookup(ObjectType::Page, CacheTier::Memory, true);
                assert_eq!(
                    cached_eviction_policy, &eviction_policy,
                    "eviction policy cannot be changed for resident pages"
                );
                self.resident.touch_page(&handle.frame);

                Ok(Some(handle.clone()))
            }
            PageSlot::NonResident {
                metadata,
                blob_visitor,
                blob_references,
                backing,
            } => {
                self.metrics().lookup(ObjectType::Page, CacheTier::Memory, false);
                let fault = fault.get_or_insert_with(|| self.metrics().fault(ObjectType::Page));
                let reservation = self.resident.reserve_page(false, || {
                    let bytes = self.storage.read_with_source(backing.key(), &mut fault.source)?;
                    let page = self
                        .pool
                        .take_deserialize_from(&bytes)
                        .map(|page| PooledPage::new(page, self.pool.clone()))?;

                    Ok::<_, PageError>(page)
                })?;
                let frame = self.resident.redeem_page(reservation, slot.downgrade());
                let handle = PageHandle { frame };
                *slot_guard = PageSlot::Resident {
                    handle: handle.clone(),
                    metadata: *metadata,
                    blob_references: ResidentPageBlobReferences {
                        visitor: blob_visitor.clone(),
                        summary: Some(blob_references.clone()),
                    },
                    backing: Some(backing.clone()),
                    eviction_policy,
                };

                Ok(Some(handle))
            }
        }
    }

    /// Allocate a new page with the proper layout for `fixed_row_size`.
    ///
    /// Subject to the [ByteBudget] of this page manager.
    pub fn allocate(&self, fixed_row_size: Size, eviction_policy: EvictionPolicy) -> Result<PageSlotHandle, PageError> {
        let reservation = self.reserve(fixed_row_size)?;
        Ok(self.redeem(reservation, eviction_policy))
    }

    /// Reserve a a page with the proper layout for `fixed_row_size`.
    ///
    /// Subject to the [ByteBudget] of this page manager.
    /// The returned [ReservedPage] is not registered with the manager. To do
    /// so, call [Self::redeem()].
    pub fn reserve(&self, fixed_row_size: Size) -> Result<ReservedPage, BudgetExceeded> {
        self.reserve_with_memory_limit_exemption(fixed_row_size, false)
    }

    pub(super) fn reserve_with_memory_limit_exemption(
        &self,
        fixed_row_size: Size,
        memory_limit_exempt: bool,
    ) -> Result<ReservedPage, BudgetExceeded> {
        let mut metadata = None;
        let reservation = self.resident.reserve_page(memory_limit_exempt, || {
            let page = self.pool.take_with_fixed_row_size(fixed_row_size);
            metadata = Some(page.metadata(fixed_row_size));
            let page = PooledPage::new(page, self.pool.clone());

            Ok::<_, BudgetExceeded>(page)
        })?;

        Ok(ReservedPage {
            inner: reservation,
            metadata: metadata.unwrap(),
        })
    }

    /// Register a [ReservedPage] with the page manager.
    ///
    /// The page must have been created by [Self::reserve()] on the same page
    /// manager instance.
    pub fn redeem(&self, reservation: ReservedPage, eviction_policy: EvictionPolicy) -> PageSlotHandle {
        let (slot, _) = self.redeem_pinned(reservation, eviction_policy, None);
        slot
    }

    /// Keep a pin until the caller has installed the slot and acquired its own handle.
    pub(super) fn redeem_pinned(
        &self,
        ReservedPage { inner, metadata }: ReservedPage,
        eviction_policy: EvictionPolicy,
        blob_visitor: Option<Arc<PageBlobVisitor>>,
    ) -> (PageSlotHandle, PageHandle) {
        let slot = Arc::new(Mutex::new(PageSlot::Absent));
        let handle = {
            let mut slot_guard = slot.lock();
            let owner = WeakPageSlotHandle {
                slot: Arc::downgrade(&slot),
            };
            let frame = self.resident.redeem_page(inner, owner);
            let handle = PageHandle { frame };
            *slot_guard = PageSlot::Resident {
                handle: handle.clone(),
                metadata,
                blob_references: ResidentPageBlobReferences::new(blob_visitor),
                backing: None,
                eviction_policy,
            };
            handle
        };

        (PageSlotHandle { slot }, handle)
    }

    pub fn resident_usage(&self) -> ByteBudgetUsage {
        self.resident.usage()
    }

    pub fn resident_budget(&self) -> &ByteBudgetConfig {
        self.resident.budget().config()
    }

    /// Register a number of pages with this manager.
    ///
    /// This is used when restoring from a snapshot, and **NOT** subject to the
    /// [ByteBudget] of this page manager. I.e., after this method returns, more
    /// bytes than the high watermark of the budget may be resident.
    pub(super) fn register_unchecked(
        &self,
        eviction_policy: EvictionPolicy,
        fixed_row_size: Size,
        blob_visitor: Option<&Arc<PageBlobVisitor>>,
        pages: impl IntoIterator<Item = Option<Box<Page>>>,
        slots: &mut Vec<PageSlotHandle>,
    ) {
        for page in pages {
            let slot = Arc::new(Mutex::new(PageSlot::Absent));

            if let Some(page) = page {
                let metadata = page.metadata(fixed_row_size);
                let mut slot_guard = slot.lock();
                let owner = WeakPageSlotHandle {
                    slot: Arc::downgrade(&slot),
                };
                let frame = self.resident.register_page_unchecked(self.pool.clone(), page, owner);
                *slot_guard = PageSlot::Resident {
                    handle: PageHandle { frame },
                    metadata,
                    blob_references: ResidentPageBlobReferences::new(blob_visitor.cloned()),
                    // NOTE: The page is in snapshot storage, but not
                    // necessarily in the local tier.
                    backing: None,
                    eviction_policy,
                };
            }

            slots.push(PageSlotHandle { slot });
        }
    }

    pub(super) fn trim_all(&self) -> Result<u64, EvictionError> {
        self.resident.trim()
    }

    pub(super) fn evict_all(&self, target_usage: u64) -> Result<u64, EvictionError> {
        self.resident.evict(target_usage)
    }

    pub(super) fn with_page_retry<'a, T>(
        &self,
        mut f: impl FnMut(&mut Option<Fault<'a>>) -> Result<T, PageError>,
    ) -> Result<T, PageError> {
        with_fault(|fault| self.with_eviction_retry(|| f(fault)))
    }

    pub(super) fn with_eviction_retry<T>(&self, mut f: impl FnMut() -> Result<T, PageError>) -> Result<T, PageError> {
        match f() {
            Err(PageError::MemoryLimitExceeded(_)) => {
                self.trim_all()?;
                f()
            }
            res => res,
        }
    }
}

#[derive(Debug)]
pub(super) struct PageEviction {
    resident: Arc<ResidentObjects>,
    storage: Arc<TieredStorage>,
    candidates: Mutex<Vec<PageEvictionCandidate>>,
}

impl PageEviction {
    pub(super) fn evict(&self, target_usage: u64) -> Result<u64, EvictionError> {
        let mut bytes_freed = 0;

        if self.resident.usage().accounted_bytes() <= target_usage {
            return Ok(bytes_freed);
        }

        let mut candidates = self.candidates.lock();
        if self.resident.usage().accounted_bytes() <= target_usage {
            return Ok(bytes_freed);
        }
        // Faults register frames under the slot lock, so release the registry
        // before locking any candidate slot.
        self.resident.evictable_pages(&mut candidates);
        for candidate in candidates.drain(..) {
            let Some(slot) = candidate.slot.upgrade() else {
                continue;
            };
            // A caller can request eviction while working on another page.
            let Some(mut slot) = slot.try_lock_ref() else {
                continue;
            };
            let PageSlot::Resident {
                handle: page_handle,
                metadata,
                blob_references,
                backing,
                eviction_policy,
            } = &mut *slot
            else {
                continue;
            };

            if *eviction_policy == EvictionPolicy::Never {
                continue;
            }

            // The candidate may have been pinned or replaced since discovery.
            if page_handle.page_id() != candidate.id || page_handle.is_pinned() {
                continue;
            }

            let backing = match backing {
                Some(disk_object) => disk_object.clone(),
                // TODO: Consider releasing the slot lock when performing I/O.
                // Elevates the chances of creating garbage.
                None => self
                    .storage
                    .write((&*page_handle).into(), *eviction_policy)
                    .map_err(Box::new)?,
            };
            // Capture references under the slot lock before discarding the frame.
            let summary = blob_references.get(|| page_handle.read()).clone();
            *slot = PageSlot::NonResident {
                metadata: *metadata,
                blob_visitor: blob_references.visitor.clone(),
                blob_references: summary,
                backing,
            };
            self.resident.evict_page(candidate);
            self.resident
                .metrics()
                .evicted(ObjectType::Page, EvictionDirection::MemoryToDisk, PAGE_SIZE as u64);
            bytes_freed += PAGE_SIZE as u64;

            if self.resident.usage().accounted_bytes() <= target_usage {
                break;
            }
        }

        Ok(bytes_freed)
    }
}

impl MemoryUsage for PageManager {
    fn heap_usage(&self) -> usize {
        self.resident_cache.heap_usage()
            + self.eviction.candidates.lock().capacity() * size_of::<PageEvictionCandidate>()
    }
}
