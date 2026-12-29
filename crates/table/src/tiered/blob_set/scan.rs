use std::num::NonZeroUsize;

use parking_lot::RwLockReadGuard;
use spacetimedb_data_structures::map::{hash_map, IntMap};

use crate::{
    blob_store::BlobHash,
    tiered::{blob_set::BlobEntry, map::BlobHashWrapper, storage::DiskObject, BlobHandle},
};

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
}

impl<'a> BlobScan<'a> {
    pub(super) const fn new(entries: RwLockReadGuard<'a, IntMap<BlobHashWrapper, BlobEntry>>) -> Self {
        Self { entries }
    }

    pub(crate) fn get(&self, hash: BlobHash) -> Option<ScannedBlob<'_>> {
        ScannedBlob::from_entry(hash, self.entries.get(&BlobHashWrapper::from(hash))?)
    }

    pub fn iter(&'a self) -> IterBlobScan<'a> {
        self.into_iter()
    }
}

impl<'a> IntoIterator for &'a BlobScan<'_> {
    type IntoIter = IterBlobScan<'a>;
    type Item = <Self::IntoIter as Iterator>::Item;

    fn into_iter(self) -> Self::IntoIter {
        IterBlobScan {
            iter: self.entries.iter(),
        }
    }
}

pub struct ScannedBlob<'a> {
    pub hash: BlobHash,
    pub uses: NonZeroUsize,
    pub(crate) size_bytes: u64,
    pub(crate) data: BlobData<'a>,
}

pub enum BlobData<'a> {
    Resident {
        bytes: &'a BlobHandle,
        backing: Option<DiskObject>,
    },
    Stored {
        backing: DiskObject,
    },
}

pub struct IterBlobScan<'a> {
    iter: hash_map::Iter<'a, BlobHashWrapper, BlobEntry>,
}

impl<'a> ScannedBlob<'a> {
    fn from_entry(hash: BlobHash, entry: &'a BlobEntry) -> Option<Self> {
        let uses = NonZeroUsize::new(entry.uses())?;
        let data = match entry {
            BlobEntry::Resident { blob, backing, .. } => BlobData::Resident {
                bytes: blob,
                backing: backing.clone(),
            },
            BlobEntry::NonResident { backing, .. } => BlobData::Stored {
                backing: backing.clone(),
            },
        };

        Some(Self {
            hash,
            uses,
            size_bytes: entry.size(),
            data,
        })
    }
}

impl<'a> Iterator for IterBlobScan<'a> {
    type Item = ScannedBlob<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        self.iter
            .find_map(|(&hash, entry)| ScannedBlob::from_entry(hash.into(), entry))
    }
}
