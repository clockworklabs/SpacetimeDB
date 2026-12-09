use std::{io, num::NonZeroUsize, path::Path, sync::Arc};

use spacetimedb_primitives::TableId;

use crate::{
    blob_store::BlobHash,
    tiered::{
        blob_set::BlobData,
        error::SnapshotError,
        page_set::PageSnapshot,
        storage::{write_atomically, DiskObject},
        Fsync, Object, ObjectKey, PageHash, PageSet, TieredDatabaseStorage, TieredStorage,
    },
};

pub type PageHashes = Vec<Option<PageHash>>;

pub struct Snapshot {
    blobs: Vec<(BlobHash, NonZeroUsize)>,
    tables: Vec<(TableId, PageHashes)>,
}

impl Snapshot {
    pub fn create<'a>(
        database_storage: &TieredDatabaseStorage,
        snapshot_storage: &(impl SnapshotObjectWriter + ?Sized),
        page_sets: impl IntoIterator<Item = (TableId, &'a mut PageSet)>,
    ) -> Result<Self, SnapshotError> {
        let mut blobs = Vec::new();
        for blob in database_storage.blobs.scan().into_iter() {
            let snapshot_object = match blob.data {
                BlobData::Stored { backing }
                | BlobData::Resident {
                    backing: Some(backing), ..
                } => SnapshotObject::from_backing(backing, &database_storage.store)?,
                BlobData::Resident { bytes, backing: None } => SnapshotObject::Memory(bytes.into()),
            };

            snapshot_storage.write_snapshot_object(snapshot_object)?;
            blobs.push((blob.hash, blob.uses));
        }

        let mut tables = Vec::new();
        for (id, page_set) in page_sets {
            let mut pages = Vec::new();
            for page in page_set.snapshot() {
                let Some(page) = page else {
                    pages.push(None);
                    continue;
                };
                let snapshot_object = match page {
                    PageSnapshot::Memory(object) => SnapshotObject::Memory(object),
                    PageSnapshot::Stored(backing) => SnapshotObject::from_backing(backing, &database_storage.store)?,
                };
                let hash = snapshot_object
                    .key()
                    .as_page_hash()
                    .copied()
                    .expect("object key must be a page hash");
                snapshot_storage.write_snapshot_object(snapshot_object)?;
                pages.push(Some(hash));
            }

            tables.push((id, pages));
        }

        Ok(Self { blobs, tables })
    }

    #[allow(clippy::type_complexity)]
    pub fn into_parts(self) -> (Vec<(BlobHash, NonZeroUsize)>, Vec<(TableId, PageHashes)>) {
        let Self { blobs, tables } = self;
        (blobs, tables)
    }
}

pub enum SnapshotObject<'a> {
    Memory(Object),
    Local(LocalObject<'a>),
    Remote(RemoteObject<'a>),
}

impl<'a> SnapshotObject<'a> {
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

    /// Materialize a verified object only when the destination lacks its key.
    pub fn into_object(self) -> Result<Object, super::ObjectStoreError> {
        match self {
            Self::Memory(object) => Ok(object),
            Self::Local(inner) => inner.store.snapshot_object(inner.object.key()),
            Self::Remote(inner) => inner.store.snapshot_object(inner.key),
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

    fn from_backing(mut backing: DiskObject, store: &'a TieredStorage) -> Result<Self, SnapshotError> {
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

pub struct LocalObject<'a> {
    object: DiskObject,
    store: &'a TieredStorage,
}

impl LocalObject<'_> {
    pub fn hardlink_or_write(&self, dst: impl AsRef<Path>, fsync: Fsync) -> io::Result<()> {
        self.store.hardlink_or_write(&self.object, dst, fsync)
    }
}

pub struct RemoteObject<'a> {
    key: ObjectKey,
    store: &'a TieredStorage,
}

impl RemoteObject<'_> {
    pub fn write(&self, dst: impl AsRef<Path>, fsync: Fsync) -> io::Result<()> {
        let bytes = self.store.read(self.key).map_err(io::Error::other)?;
        write_atomically(&bytes, dst.as_ref(), fsync)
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

/// Provides storage for snapshot objects.
///
/// [SnapshotObject]s are created by [TieredDatabaseStorage::create_snapshot].
/// The implementation should apply optimizations such as hardlinking, depending
/// on the variant of [SnapshotObject] supplied.
pub trait SnapshotObjectWriter {
    fn write_snapshot_object(&self, object: SnapshotObject<'_>) -> io::Result<()>;
}
