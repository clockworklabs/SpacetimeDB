//! DST target for the relational datastore: transactions of inserts and
//! deletes over a generated schema, checked against [`model::Model`], with
//! replays from the commitlog.

mod model;
mod profile;
mod rules;
mod storage;
mod world;

use spacetimedb_lib::bsatn::to_vec;
use spacetimedb_lib::ProductValue;

use crate::schema::TableName;

pub use self::profile::DatastoreProfile;
pub use self::world::Datastore;

pub type Row = ProductValue;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InsertOutcome {
    Accepted(Row),
    UniqueConstraintViolation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitDelta {
    pub tables: Vec<TableDelta>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableDelta {
    pub table: TableName,
    pub inserts: Vec<Row>,
    pub deletes: Vec<Row>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CountState {
    pub row_counts: Vec<TableRowCount>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableRowCount {
    pub table: TableName,
    pub count: u64,
}

pub fn row_to_bytes(row: &Row) -> Vec<u8> {
    to_vec(row).expect("a `ProductValue` always serializes to BSATN")
}

/// Order rows the same way on both sides of a comparison.
pub fn normalize_rows(mut rows: Vec<Row>) -> Vec<Row> {
    rows.sort_by_key(row_to_bytes);
    rows
}

/// Whether `error` comes from a tiered-storage budget: the resident memory
/// budget, or the local disk tier full of data its tables' cache policies
/// require it to keep.
///
/// Runs whose required data outgrows a budget hit this on purpose. The
/// operation must then fail without effect, which the model checks later.
pub(super) fn is_storage_limit(error: &(dyn std::error::Error + 'static)) -> bool {
    std::iter::successors(Some(error), |error| error.source()).any(storage_limit::is_limit)
}

mod storage_limit {
    //! Most wrappers on the way to a `BudgetExceeded` are transparent, which
    //! hides the inner error from the source chain, so match the structure.

    use spacetimedb_datastore::error::{DatastoreError, TableError};
    use spacetimedb_table::tiered::{BlobError, BudgetExceeded, EvictionError, ObjectStoreError, PageError};
    use spacetimedb_table::{bflatn_to, table};

    pub(super) fn is_limit(error: &(dyn std::error::Error + 'static)) -> bool {
        // `thiserror` exposes a boxed source as the box, not its contents.
        macro_rules! find {
            ($ty:ty) => {
                error
                    .downcast_ref::<$ty>()
                    .or_else(|| error.downcast_ref::<Box<$ty>>().map(|boxed| &**boxed))
            };
        }
        find!(DatastoreError).is_some_and(datastore)
            || find!(table::TableError).is_some_and(table_storage)
            || find!(PageError).is_some_and(page)
            || find!(BlobError).is_some_and(blob)
            || find!(EvictionError).is_some_and(eviction)
            || find!(ObjectStoreError).is_some_and(store)
            || find!(BudgetExceeded).is_some()
    }

    fn datastore(error: &DatastoreError) -> bool {
        match error {
            DatastoreError::Table(TableError::Bflatn(error)) => match error {
                bflatn_to::Error::Pages(error) => page(error),
                bflatn_to::Error::Blobs(error) => blob(error),
                bflatn_to::Error::Table(error) => table_storage(error),
                _ => false,
            },
            DatastoreError::TableStorage(error) => table_storage(error),
            DatastoreError::Page(error) => page(error),
            DatastoreError::Blob(error) => blob(error),
            _ => false,
        }
    }

    fn table_storage(error: &table::TableError) -> bool {
        match error {
            table::TableError::Page(error) => page(error),
            table::TableError::Blob(error) => blob(error),
            table::TableError::Storage(error) => store(error),
        }
    }

    fn page(error: &PageError) -> bool {
        match error {
            PageError::MemoryLimitExceeded(_) => true,
            PageError::Storage(error) => store(error),
            PageError::Eviction(error) => eviction(error),
            _ => false,
        }
    }

    fn blob(error: &BlobError) -> bool {
        match error {
            BlobError::MemoryLimitExceeded(_) => true,
            BlobError::Storage(error) => store(error),
            BlobError::Eviction(error) => eviction(error),
            BlobError::MissingBlob(_) => false,
        }
    }

    fn eviction(error: &EvictionError) -> bool {
        match error {
            EvictionError::Page(error) => page(error),
            EvictionError::Blob(error) => blob(error),
            EvictionError::Storage(error) => store(error),
        }
    }

    fn store(error: &ObjectStoreError) -> bool {
        matches!(error, ObjectStoreError::StorageLimitExceeded(_))
    }
}
