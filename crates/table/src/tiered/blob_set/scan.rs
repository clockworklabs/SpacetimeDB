use std::num::NonZeroUsize;

use parking_lot::RwLockReadGuard;
use spacetimedb_data_structures::map::IntMap;

use crate::{
    blob_store::BlobHash,
    tiered::{blob_set::BlobEntry, map::BlobHashWrapper, BlobHandle, ObjectBytes, ObjectStoreError, TieredStorage},
};

pub struct ScannedBlob<'a> {
    pub hash: BlobHash,
    pub uses: NonZeroUsize,
    thunk: ScannedBlobThunk,
    storage: &'a TieredStorage,
}

impl<'a> ScannedBlob<'a> {
    pub fn data(&self) -> Result<impl AsRef<[u8]>, ObjectStoreError> {
        match &self.thunk {
            ScannedBlobThunk::Resident(bytes) => Ok(ScannedBlobData::Resident(bytes.clone())),
            ScannedBlobThunk::Stored { .. } => {
                let bytes = self.storage.read(self.hash.into())?;
                Ok(ScannedBlobData::Stored(StoredBlobData { bytes }))
            }
        }
    }

    pub fn size(&self) -> u64 {
        match &self.thunk {
            ScannedBlobThunk::Resident(handle) => handle.size(),
            ScannedBlobThunk::Stored { size } => *size,
        }
    }
}

enum ScannedBlobThunk {
    Resident(BlobHandle),
    Stored { size: u64 },
}

enum ScannedBlobData {
    Resident(BlobHandle),
    Stored(StoredBlobData),
}

impl AsRef<[u8]> for ScannedBlobData {
    fn as_ref(&self) -> &[u8] {
        match self {
            Self::Resident(bytes) => bytes,
            Self::Stored(data) => &data.bytes,
        }
    }
}

struct StoredBlobData {
    bytes: ObjectBytes,
}

/// Provides iteration over all blobs in the set.
///
/// Yields the [BlobHandle] of resident blobs, and loads non-resident blobs from
/// storage when requested. Loading non-resident blobs is **not** subject to
/// budget accounting.
///
/// **NOTE** that values of this type hold a read lock of the entry map. A
/// [BlobScan] must be dropped before entering a section that may trigger
/// eviction.
///
/// Created by [BlobSet::scan].
pub struct BlobScan<'a> {
    entries: RwLockReadGuard<'a, IntMap<BlobHashWrapper, BlobEntry>>,
    storage: &'a TieredStorage,
}

impl<'a> BlobScan<'a> {
    pub(super) const fn new(
        storage: &'a TieredStorage,
        entries: RwLockReadGuard<'a, IntMap<BlobHashWrapper, BlobEntry>>,
    ) -> Self {
        Self { entries, storage }
    }

    pub fn iter(&'a self) -> impl Iterator<Item = ScannedBlob<'a>> + 'a {
        self.entries.iter().filter_map(move |(&hash, entry)| {
            let uses = NonZeroUsize::new(entry.uses())?;
            let thunk = match entry {
                BlobEntry::Resident { blob, .. } => ScannedBlobThunk::Resident(blob.clone()),
                BlobEntry::NonResident { size, .. } => ScannedBlobThunk::Stored { size: *size },
            };

            Some(ScannedBlob {
                hash: hash.into(),
                uses,
                thunk,
                storage: self.storage,
            })
        })
    }
}
