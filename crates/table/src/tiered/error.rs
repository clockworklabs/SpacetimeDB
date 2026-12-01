use std::io;

use spacetimedb_lib::bsatn::DecodeError;

use crate::{
    blob_store::BlobHash,
    indexes::PageIndex,
    page,
    tiered::{map::ObjectKey, BudgetExceeded},
};

#[derive(Debug, thiserror::Error)]
pub enum PageError {
    #[error("maximum number of pages exceeded")]
    TooManyPages,
    #[error(transparent)]
    MemoryLimitExceeded(#[from] Box<BudgetExceeded>),
    #[error(transparent)]
    Page(page::Error),
    #[error("page at index {0:?} is missing")]
    MissingPage(PageIndex),
    #[error("object {0} is missing")]
    MissingObject(Box<blake3::Hash>),
    #[error("error decoding page from bsatn")]
    Deserialize(#[from] Box<DecodeError>),
    #[error(transparent)]
    Storage(#[from] Box<ObjectStoreError>),
    #[error("failed to evict objects")]
    Eviction(#[from] Box<EvictionError>),
}

impl From<BudgetExceeded> for PageError {
    fn from(error: BudgetExceeded) -> Self {
        Self::MemoryLimitExceeded(Box::new(error))
    }
}

impl From<DecodeError> for PageError {
    fn from(error: DecodeError) -> Self {
        Self::Deserialize(Box::new(error))
    }
}

impl From<ObjectStoreError> for PageError {
    fn from(error: ObjectStoreError) -> Self {
        Self::Storage(Box::new(error))
    }
}

impl From<EvictionError> for PageError {
    fn from(error: EvictionError) -> Self {
        Self::Eviction(Box::new(error))
    }
}

impl PageError {
    pub fn is_transient(&self) -> bool {
        match self {
            PageError::MemoryLimitExceeded(_) => true,

            PageError::TooManyPages
            | PageError::Page(_)
            | PageError::MissingPage(_)
            | PageError::MissingObject(_)
            | PageError::Deserialize(_) => false,

            PageError::Storage(storage) => storage.is_transient(),
            PageError::Eviction(eviction) => eviction.is_transient(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum BlobError {
    #[error(transparent)]
    MemoryLimitExceeded(#[from] Box<BudgetExceeded>),
    #[error("blob {0} is missing")]
    MissingBlob(Box<BlobHash>),
    #[error(transparent)]
    Storage(#[from] Box<ObjectStoreError>),
    #[error("failed to evict objects")]
    Eviction(#[from] Box<EvictionError>),
}

impl From<BudgetExceeded> for BlobError {
    fn from(error: BudgetExceeded) -> Self {
        Self::MemoryLimitExceeded(Box::new(error))
    }
}

impl From<ObjectStoreError> for BlobError {
    fn from(error: ObjectStoreError) -> Self {
        Self::Storage(Box::new(error))
    }
}

impl From<EvictionError> for BlobError {
    fn from(error: EvictionError) -> Self {
        Self::Eviction(Box::new(error))
    }
}

impl BlobError {
    pub fn is_transient(&self) -> bool {
        match self {
            BlobError::MemoryLimitExceeded(_) | BlobError::MissingBlob(_) => false,
            BlobError::Storage(storage) => storage.is_transient(),
            BlobError::Eviction(inner) => inner.is_transient(),
        }
    }
}

// Fault details are cold; keep successful page and row Results small.
#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(std::mem::size_of::<PageError>() == 16);
    assert!(std::mem::size_of::<BlobError>() == 16);
};

#[derive(Debug, thiserror::Error)]
pub enum ObjectStoreError {
    #[error("object {0} is unknown")]
    UnknownObject(ObjectKey),
    #[error("object {0} is missing")]
    MissingObject(ObjectKey),
    #[error(transparent)]
    AlreadyExists(#[from] AlreadyExists),
    #[error("expected object hash {expected} doesn't match computed hash {computed}")]
    HashMismatch {
        expected: blake3::Hash,
        computed: blake3::Hash,
    },
    #[error(transparent)]
    StorageLimitExceeded(#[from] Box<BudgetExceeded>),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("failed to deserialize stored object")]
    Serialization(#[from] spacetimedb_sats::buffer::DecodeError),
    #[error("remote storage not enabled")]
    RemoteDisabled,
}

impl ObjectStoreError {
    pub fn is_transient(&self) -> bool {
        match self {
            ObjectStoreError::UnknownObject(_)
            | ObjectStoreError::MissingObject(_)
            | ObjectStoreError::AlreadyExists(_)
            | ObjectStoreError::HashMismatch { .. }
            | ObjectStoreError::Serialization(_)
            | ObjectStoreError::RemoteDisabled => false,

            ObjectStoreError::StorageLimitExceeded(_) | ObjectStoreError::Io(_) => true,
        }
    }
}

impl From<BudgetExceeded> for ObjectStoreError {
    fn from(e: BudgetExceeded) -> Self {
        Self::StorageLimitExceeded(Box::new(e))
    }
}

impl From<ObjectStoreError> for io::Error {
    fn from(e: ObjectStoreError) -> Self {
        match e {
            ObjectStoreError::Io(io) => io,
            other => {
                let kind = match &other {
                    ObjectStoreError::UnknownObject(_) => io::ErrorKind::NotFound,
                    ObjectStoreError::MissingObject(_) => io::ErrorKind::NotFound,
                    ObjectStoreError::HashMismatch { .. } => io::ErrorKind::InvalidData,
                    ObjectStoreError::StorageLimitExceeded(_) => io::ErrorKind::StorageFull,
                    ObjectStoreError::Serialization(_) => io::ErrorKind::InvalidData,
                    ObjectStoreError::AlreadyExists(_) => io::ErrorKind::AlreadyExists,
                    ObjectStoreError::RemoteDisabled => io::ErrorKind::Unsupported,
                    ObjectStoreError::Io(_) => unreachable!(),
                };
                io::Error::new(kind, other.to_string())
            }
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AlreadyExists {
    #[error("object {0} already exists")]
    Object(ObjectKey),
    #[error("snapshot {0} already exists")]
    Snapshot(u64),
}

#[derive(Debug, thiserror::Error)]
pub enum TrimError {
    #[error(transparent)]
    Eviction(#[from] EvictionError),
    #[error(transparent)]
    Store(#[from] ObjectStoreError),
}

#[derive(Debug, thiserror::Error)]
pub enum EvictionError {
    #[error("failed to evict pages")]
    Page(#[from] Box<PageError>),
    #[error("failed to evict blobs")]
    Blob(#[from] Box<BlobError>),
    #[error("failed to demote to lower tier")]
    Storage(#[from] Box<ObjectStoreError>),
}

impl EvictionError {
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Page(e) => e.is_transient(),
            Self::Blob(e) => e.is_transient(),
            Self::Storage(e) => e.is_transient(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SnapshotError {
    #[error(transparent)]
    Storage(#[from] ObjectStoreError),
    #[error(transparent)]
    Io(#[from] io::Error),
}

impl SnapshotError {
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Storage(e) => e.is_transient(),
            Self::Io(_) => true,
        }
    }
}
