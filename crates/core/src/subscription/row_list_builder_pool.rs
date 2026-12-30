use crate::subscription::websocket_building::{BsatnRowListBuilder, BuildableWebsocketFormat, RowListBuilderSource};
use bytes::{Bytes, BytesMut};
use core::sync::atomic::{AtomicUsize, Ordering};
use derive_more::Deref;
use spacetimedb_client_api_messages::websocket::v1 as ws_v1;
use spacetimedb_data_structures::object_pool::{Pool, PooledObject};
use spacetimedb_memory_usage::MemoryUsage;
use std::sync::Arc;

/// The default buffer capacity, currently 4 KiB.
const DEFAULT_BUFFER_CAPACITY: usize = 4096;

/// The pool can store at most 1024 buffers,
/// so at most 64 MiB with [`MAX_POOLED_BUFFER_CAPACITY`].
/// NOTE(centril): This hasn't been measured yet,
/// but this should be a fairly good initial guestimate
/// as the server would need to handle half as many tables in total.
/// If there are two queries mentioning the same table,
/// that counts as two tables.
const DEFAULT_POOL_CAPACITY: usize = 1024;

/// The largest buffer capacity the pool keeps, currently 64 KiB.
/// A buffer keeps its capacity when it is cleared,
/// so without this bound each slot would keep the largest list it ever held.
/// A larger list is mostly a subscribe result,
/// where a fresh allocation costs little next to the encoding.
const MAX_POOLED_BUFFER_CAPACITY: usize = 64 * 1024;

/// New-type for `BytesMut` to deal with the orphan check.
pub struct PooledBuffer(BytesMut);

impl MemoryUsage for PooledBuffer {
    fn heap_usage(&self) -> usize {
        self.0.capacity()
    }
}

impl PooledObject for PooledBuffer {
    type ResidentBytesStorage = AtomicUsize;

    fn resident_object_bytes(storage: &Self::ResidentBytesStorage, _: usize) -> usize {
        storage.load(Ordering::Relaxed)
    }

    fn add_to_resident_object_bytes(storage: &Self::ResidentBytesStorage, bytes: usize) {
        storage.fetch_add(bytes, Ordering::Relaxed);
    }

    fn sub_from_resident_object_bytes(storage: &Self::ResidentBytesStorage, bytes: usize) {
        storage.fetch_sub(bytes, Ordering::Relaxed);
    }
}

/// The pool for [`BsatnRowListBuilder`]s.
#[derive(Clone, Deref, Debug)]
pub struct BsatnRowListBuilderPool {
    #[deref]
    pool: Pool<PooledBuffer>,
    /// The number of buffers that `try_put` dropped for being above [`MAX_POOLED_BUFFER_CAPACITY`].
    /// `Pool::dropped_count` counts only the drops when the pool is full.
    oversized_dropped: Arc<AtomicUsize>,
}

impl BsatnRowListBuilderPool {
    /// Returns a new pool with the default maximum capacity.
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        let pool = Pool::new(DEFAULT_POOL_CAPACITY);
        Self {
            pool,
            oversized_dropped: <_>::default(),
        }
    }

    /// Returns the number of buffers that `try_put` dropped for being above [`MAX_POOLED_BUFFER_CAPACITY`].
    pub fn oversized_dropped_count(&self) -> usize {
        self.oversized_dropped.load(Ordering::Relaxed)
    }

    /// Tries to reclaim the allocation of `buffer` into the pool
    /// to be used when building a new list.
    ///
    /// In most calls, this method will do nothing,
    /// as `buffer` will be shared between clients subscribing to the same query.
    /// It's only on the last client that the refcount will be 1
    /// which will then cause `put` to add the allocation into the buffer.
    /// A buffer above [`MAX_POOLED_BUFFER_CAPACITY`] is dropped.
    pub fn try_put(&self, buffer: Bytes) {
        if let Ok(bytes) = buffer.try_into_mut() {
            if bytes.capacity() <= MAX_POOLED_BUFFER_CAPACITY {
                self.put(PooledBuffer(bytes));
            } else {
                self.oversized_dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

impl RowListBuilderSource<ws_v1::BsatnFormat> for BsatnRowListBuilderPool {
    fn take_row_list_builder(&self) -> BsatnRowListBuilder {
        let PooledBuffer(buffer) = self.pool.take(
            |buffer| buffer.0.clear(),
            || PooledBuffer(BytesMut::with_capacity(DEFAULT_BUFFER_CAPACITY)),
        );
        BsatnRowListBuilder::new_from_bytes(buffer)
    }
}

/// The "pool" for the builder for the [`JsonFormat`].
pub(crate) struct JsonRowListBuilderFakePool;

impl RowListBuilderSource<ws_v1::JsonFormat> for JsonRowListBuilderFakePool {
    fn take_row_list_builder(&self) -> <ws_v1::JsonFormat as BuildableWebsocketFormat>::ListBuilder {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buffer(capacity: usize) -> Bytes {
        let mut buffer = BytesMut::with_capacity(capacity);
        buffer.extend_from_slice(b"row");
        buffer.freeze()
    }

    #[test]
    fn pool_keeps_buffer_at_max_capacity() {
        let pool = BsatnRowListBuilderPool::new();
        // The empty pool already counts the slots of its queue.
        let empty = pool.heap_usage();

        pool.try_put(buffer(MAX_POOLED_BUFFER_CAPACITY));
        assert_eq!(pool.returned_count(), 1);
        assert_eq!(pool.oversized_dropped_count(), 0);
        assert_eq!(pool.heap_usage() - empty, MAX_POOLED_BUFFER_CAPACITY);
    }

    #[test]
    fn pool_drops_oversized_buffer() {
        let pool = BsatnRowListBuilderPool::new();
        let empty = pool.heap_usage();

        pool.try_put(buffer(MAX_POOLED_BUFFER_CAPACITY + 1));
        assert_eq!(pool.returned_count(), 0);
        assert_eq!(pool.oversized_dropped_count(), 1);
        assert_eq!(pool.heap_usage(), empty);
    }
}
