use crate::{
    bflatn_to::required_var_len_granules_for_row,
    blob_store::BlobHash,
    page,
    tiered::{
        BlobError, BlobHandle, BlobReadSet, BlobSet, DiskPinnedBlobHandle, DiskPinnedPageHandle, EvictionError,
        EvictionPolicy, IndexPageHash, ObjectStoreError, PageBorrow, PageError, PageHandle, PageManager, PageRef,
        PageSet, PreparedCommit, ReservedPage,
    },
    var_len::VarLenMembers as _,
};

use super::{
    bflatn_from::{serialize_columns_from_page, serialize_row_from_page},
    bflatn_to::{write_row_to_pages, write_row_to_pages_bsatn, Error},
    eq::eq_row_in_page,
    eq_to_pv::eq_row_in_page_to_pv,
    indexes::{Bytes, PageIndex, PageOffset, RowHash, RowPointer, SquashedOffset, PAGE_DATA_SIZE},
    page::Page,
    pointer_map::PointerMap,
    read_column::{ReadColumn, TypeError},
    row_hash::hash_row_in_page,
    row_type_visitor::{row_type_visitor, VarLenVisitorProgram},
    static_assert_size,
    static_bsatn_validator::{static_bsatn_validator, validate_bsatn, StaticBsatnValidator},
    static_layout::StaticLayout,
    table_index::{IndexCannotSeekRange, IndexKey, IndexKind, TableIndex, TableIndexPointIter, TableIndexRangeIter},
};
use core::{fmt, ptr};
use core::{
    hash::{Hash, Hasher},
    hint::unreachable_unchecked,
};
use core::{mem, ops::RangeBounds};
use derive_more::{Add, AddAssign, From, Sub, SubAssign};
use enum_as_inner::EnumAsInner;
use itertools::Itertools;
use smallvec::SmallVec;
use spacetimedb_lib::db::auth::StTableType;
use spacetimedb_primitives::{ColId, ColList, IndexId, SequenceId, TableId};
use spacetimedb_sats::{
    algebraic_value::ser::ValueSerializer,
    bsatn::{self, ser::BsatnError, BufReservedFill, DecodeError, ToBsatn},
    buffer::BufWriter,
    de::DeserializeOwned,
    i256,
    layout::HasLayout,
    product_value::InvalidFieldError,
    satn::Satn,
    ser::{Serialize, Serializer},
    u256, AlgebraicValue, ProductType, ProductValue,
};
use spacetimedb_sats::{
    layout::{AlgebraicTypeLayout, IncompatibleTypeLayoutError, PrimitiveType, RowTypeLayout, Size},
    Typespace,
};
use spacetimedb_sats::{memory_usage::MemoryUsage, raw_identifier::RawNamespacedIdentifier};
use spacetimedb_schema::{
    def::IndexAlgorithm,
    identifier::Identifier,
    schema::{columns_to_row_type, ColumnSchema, IndexSchema, OutboxSchema, TableSchema},
    table_name::TableName,
};
use std::{
    collections::{btree_map, BTreeMap},
    num::NonZeroU64,
    sync::Arc,
};
use thiserror::Error;

/// The number of bytes used by, added to, or removed from a [`Table`]'s share of a [`BlobSet`].
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default, From, Add, Sub, AddAssign, SubAssign)]
pub struct BlobNumBytes(usize);

impl From<u64> for BlobNumBytes {
    fn from(v: u64) -> Self {
        Self(v as usize)
    }
}

impl MemoryUsage for BlobNumBytes {}

pub type SeqIdList = SmallVec<[SequenceId; 4]>;
static_assert_size!(SeqIdList, 24);

/// Box uncommon page and blob errors to keep `Result` values small on successful calls.
/// The extra allocation happens only when constructing an error.
#[derive(Debug, Error)]
pub enum TableError {
    #[error(transparent)]
    Page(#[from] Box<PageError>),
    #[error(transparent)]
    Blob(#[from] Box<BlobError>),
    #[error(transparent)]
    Storage(#[from] Box<ObjectStoreError>),
}

impl From<PageError> for TableError {
    fn from(error: PageError) -> Self {
        Self::Page(Box::new(error))
    }
}

impl From<BlobError> for TableError {
    fn from(error: BlobError) -> Self {
        Self::Blob(Box::new(error))
    }
}

impl From<ObjectStoreError> for TableError {
    fn from(error: ObjectStoreError) -> Self {
        Self::Storage(Box::new(error))
    }
}

/// A database table containing the row schema, the rows, and indices.
///
/// The table stores the rows into a page manager
/// and uses an internal map to ensure that no identical row is stored more than once.
#[derive(Debug)]
pub struct Table {
    /// Page manager and row layout grouped together, for `RowRef` purposes.
    inner: TableInner,
    /// Maps `RowHash -> [RowPointer]` where a [`RowPointer`] points into `pages`.
    /// A [`PointerMap`] is effectively a specialized unique index on all the columns.
    ///
    /// In tables without any other unique constraints,
    /// the pointer map is used to enforce set semantics,
    /// i.e. to prevent duplicate rows.
    /// If `self.indexes` contains at least one unique index,
    /// duplicate rows are impossible regardless, so this will be `None`.
    pointer_map: Option<PointerMap>,
    /// The indices associated with a set of columns of the table.
    pub indexes: BTreeMap<IndexId, TableIndex>,
    /// The schema of the table, from which the type, and other details are derived.
    pub schema: Arc<TableSchema>,
    /// `SquashedOffset::TX_STATE` or `SquashedOffset::COMMITTED_STATE`
    /// depending on whether this is a tx scratchpad table
    /// or a committed table.
    squashed_offset: SquashedOffset,
    /// Stores number of rows present in table.
    pub row_count: u64,
    /// Stores the sum total number of bytes that each blob object in the table occupies.
    ///
    /// Note that the [`BlobSet`] does ref-counting and de-duplication,
    /// but this sum will count an object each time its hash is mentioned, rather than just once.
    blob_store_bytes: BlobNumBytes,
    /// Indicates whether this is a scheduler table or not.
    ///
    /// This is an optimization to avoid checking the schema in e.g., `InstanceEnv::{insert, update}`.
    is_scheduler: bool,
    /// Indicates whether this is an outbox table or not.
    ///
    /// This is an optimization to avoid checking the schema in e.g., `InstanceEnv::insert`.
    is_outbox: bool,
    /// The eviction policy for this table.
    ///
    /// The value stored here determines whether referenced blobs get pinned into memory.
    eviction_policy: EvictionPolicy,
    /// Counts the changes to this table's rows: inserts, deletes, in-place writes, clears,
    /// and installing pages from a snapshot.
    ///
    /// A row change changes the entries of every index and of the pointer map,
    /// so it invalidates every [`UnmodifiedRun`] recorded before it.
    row_changes: u64,
    /// For each index, a run that held exactly its entries when it was recorded.
    unmodified_index_runs: BTreeMap<IndexId, UnmodifiedRun>,
    /// A run that held exactly the pointer map's entries when it was recorded.
    unmodified_pointer_map_run: Option<UnmodifiedRun>,
}

/// A sorted run, persisted by a snapshot, that held exactly the entries of an index or pointer map
/// when the table's [`Table::row_changes`] was `row_changes`.
///
/// It still holds them exactly while the table's rows are unchanged,
/// and a snapshot can then reuse it instead of writing a new one.
/// Uniqueness and column type changes leave an index's entries, and so its run, unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct UnmodifiedRun {
    row_changes: u64,
    /// The run's root page, or `None` for an empty run.
    root: Option<IndexPageHash>,
}

type StaticLayoutInTable = Option<(StaticLayout, StaticBsatnValidator)>;

/// The part of a `Table` concerned only with storing rows.
///
/// Separated from the "outer" parts of `Table`, especially the `indexes`,
/// so that `RowRef` can borrow only the `TableInner`,
/// while other mutable references to the `indexes` exist.
/// This is necessary because index insertions and deletions take a `RowRef` as an argument,
/// from which they [`ReadColumn::read_column`] their keys.
#[derive(Debug)]
pub(crate) struct TableInner {
    /// The type of rows this table stores, with layout information included.
    row_layout: RowTypeLayout,
    /// A [`StaticLayout`] for fast BFLATN <-> BSATN conversion,
    /// if the [`RowTypeLayout`] has a static BSATN length and layout.
    ///
    /// A [`StaticBsatnValidator`] is also included.
    /// It's used to validate BSATN-encoded rows before converting to BFLATN.
    static_layout: StaticLayoutInTable,
    /// The visitor program for `row_layout`.
    ///
    /// Must be in the `TableInner` so that [`RowRef::blob_store_bytes`] can use it.
    visitor_prog: VarLenVisitorProgram,
    /// The page manager that holds rows
    /// including both their fixed and variable components.
    pages: PageSet,
}

impl TableInner {
    /// Assumes `ptr` is a present row in `self` and returns a [`RowRef`] to it.
    ///
    /// # Safety
    ///
    /// The requirement is that `table.is_row_present(ptr)` must hold,
    /// where `table` is the `Table` which contains this `TableInner`.
    /// That is, `ptr` must refer to a row within `self`
    /// which was previously inserted and has not been deleted since.
    ///
    /// This means:
    /// - The `PageIndex` of `ptr` must be in-bounds for `self.pages`.
    /// - The `PageOffset` of `ptr` must be properly aligned for the row type of `self`,
    ///   and must refer to a valid, live row in that page.
    /// - The `SquashedOffset` of `ptr` must match the enclosing table's `table.squashed_offset`.
    ///
    /// Showing that `ptr` was the result of a call to [`Table::insert(table, ..)`]
    /// and has not been passed to [`Table::delete_internal_skip_pointer_map(table, ..)`]
    /// is sufficient to demonstrate all of these properties.
    #[inline(always)]
    unsafe fn get_row_ref_unchecked<'a>(
        &'a self,
        blobs: &'a BlobSet,
        squashed_offset: SquashedOffset,
        ptr: RowPointer,
    ) -> Result<RowRef<'a>, TableError> {
        if self.pages.is_resident() && self.row_layout.layout().fixed {
            // The caller proves the row is live. With no eviction or external
            // blobs to pin, defer page lookup until the row is actually read.
            return Ok(RowRef {
                table: self,
                pointer: ptr,
                page: None,
                blobs: BlobReadSet::empty(),
            });
        }
        // Keep fault handling and blob pinning out of the small resident path.
        // SAFETY: Forward the caller's proof that `ptr` refers to a live row.
        unsafe { self.get_row_ref_with_pins(blobs, squashed_offset, ptr) }
    }

    #[inline(always)]
    unsafe fn get_row_ref_from_pinned_unchecked<'a>(&'a self, pinned: PinnedRow) -> RowRef<'a> {
        let PinnedRow { pointer, page, blobs } = pinned;
        if page.is_none() {
            assert!(self.pages.is_resident());
        }
        RowRef {
            table: self,
            pointer,
            page,
            blobs,
        }
    }

    /// General row lookup for tiered pages or rows with variable-length members.
    ///
    /// # Safety
    /// Same requirements as `get_row_ref_unchecked`.
    #[inline(never)]
    unsafe fn get_row_ref_with_pins<'a>(
        &'a self,
        blobs: &'a BlobSet,
        squashed_offset: SquashedOffset,
        ptr: RowPointer,
    ) -> Result<RowRef<'a>, TableError> {
        let page = self
            .pages
            .get_page(ptr.page_index())?
            .expect("page for get_row_ref_unchecked to be present");
        // SAFETY: Forward caller requirements.
        unsafe { RowRef::new(self, blobs, squashed_offset, ptr, page) }.map_err(Into::into)
    }
    /// Returns whether the row at `ptr` is present or not.
    // TODO: Remove all uses of this method,
    //       or more likely, gate them behind `debug_assert!`
    //       so they don't have semantic meaning.
    //
    //       Unlike the previous `locking_tx_datastore::Table`'s `RowId`,
    //       `RowPointer` is not content-addressed.
    //       This means it is possible to:
    //       - have a `RowPointer` A* to row A,
    //       - Delete row A,
    //       - Insert row B into the same storage as freed from A,
    //       - Test `is_row_present(A*)`, which falsely reports that row A is still present.
    //
    //       In the final interface, this method is superfluous anyways,
    //       as `RowPointer` is not part of our public interface.
    //       Instead, we will always discover a known-present `RowPointer`
    //       during a table scan or index seek.
    //       As such, our `delete` and `insert` methods can be `unsafe`
    //       and trust that the `RowPointer` is valid.
    #[inline]
    fn is_row_present(&self, squashed_offset: SquashedOffset, ptr: RowPointer) -> Result<bool, PageError> {
        if squashed_offset != ptr.squashed_offset() {
            return Ok(false);
        }
        if let Some(present) = self.pages.resident_row_present(ptr, self.row_layout.size()) {
            return Ok(present);
        }
        let Some((page, offset)) = self.try_page_and_offset(ptr)? else {
            return Ok(false);
        };
        Ok(page.with_page(|page| page.has_row_offset(self.row_layout.size(), offset)))
    }

    fn try_page_and_offset(&self, ptr: RowPointer) -> Result<Option<(PageRef<'_>, PageOffset)>, PageError> {
        let page = self.pages.get_page(ptr.page_index())?;
        Ok(page.map(|page| (page, ptr.page_offset())))
    }

    /// Returns the page and page offset that `ptr` points to.
    fn page_and_offset(&self, ptr: RowPointer) -> Result<(PageRef<'_>, PageOffset), PageError> {
        Ok(self.try_page_and_offset(ptr)?.unwrap())
    }

    fn trim(&self) -> Result<u64, EvictionError> {
        self.pages.trim()
    }
}

static_assert_size!(Table, 408);

impl MemoryUsage for Table {
    fn heap_usage(&self) -> usize {
        let Self {
            inner,
            pointer_map,
            indexes,
            // MEMUSE: intentionally ignoring schema
            schema: _,
            squashed_offset,
            row_count,
            blob_store_bytes,
            is_scheduler,
            is_outbox,
            eviction_policy: _,
            row_changes,
            unmodified_index_runs,
            unmodified_pointer_map_run: _,
        } = self;
        inner.heap_usage()
            + pointer_map.heap_usage()
            + indexes.heap_usage()
            + squashed_offset.heap_usage()
            + row_count.heap_usage()
            + blob_store_bytes.heap_usage()
            + is_scheduler.heap_usage()
            + is_outbox.heap_usage()
            + row_changes.heap_usage()
            // Each entry holds a `u64` and an optional 32-byte hash.
            + unmodified_index_runs.len() * mem::size_of::<(IndexId, UnmodifiedRun)>()
    }
}

impl MemoryUsage for TableInner {
    fn heap_usage(&self) -> usize {
        let Self {
            row_layout,
            static_layout,
            visitor_prog,
            pages,
        } = self;
        row_layout.heap_usage() + static_layout.heap_usage() + visitor_prog.heap_usage() + pages.heap_usage()
    }
}

/// There was already a row with the same value.
#[derive(Error, Debug, PartialEq, Eq)]
#[error("Duplicate insertion of row {0:?} violates set semantics")]
pub struct DuplicateError(pub RowPointer);

/// Various error that can happen on table insertion.
#[derive(Error, Debug, EnumAsInner)]
pub enum InsertError {
    /// There was already a row with the same value.
    #[error(transparent)]
    Duplicate(#[from] DuplicateError),

    /// Couldn't write the row to the page manager.
    #[error(transparent)]
    Bflatn(#[from] super::bflatn_to::Error),

    /// Some index related error occurred.
    #[error(transparent)]
    IndexError(#[from] UniqueConstraintViolation),

    #[error(transparent)]
    Table(#[from] TableError),
}

/// Errors that can occur while trying to read a value via bsatn.
#[derive(Error, Debug)]
pub enum ReadViaBsatnError {
    #[error(transparent)]
    BSatnError(#[from] BsatnError),

    #[error(transparent)]
    DecodeError(#[from] DecodeError),
}

/// Error that can occur when attempting to [`Table::change_columns_to`] a different row type.
///
/// This will usually be [`Box`]ed, as it's large enough to trigger
/// [Clippy's `result_large_err` lint](https://rust-lang.github.io/rust-clippy/master/index.html#result_large_err).
///
/// Seeing this error represents a bug in SpacetimeDB, as incompatible column-type-changing migrations
/// are supposed to be detected by the checks in [`spacetimedb_schema::auto_migrate`].
#[derive(Error, Debug)]
#[error("Cannot change the columns of table `{table_name}` with id {table_id} from `{old:?}` to `{new:?}`: {reason}")]
pub struct ChangeColumnsError {
    table_id: TableId,
    table_name: TableName,
    old: Vec<ColumnSchema>,
    new: Vec<ColumnSchema>,
    reason: ChangeColumnsErrorReason,
}

/// More specific reason that a [`Table::change_columns_to`] resulted in a [`ChangeColumnsError`],
/// contained in that error alongside the table metadata and new and old schemas.
#[derive(Error, Debug)]
pub enum ChangeColumnsErrorReason {
    #[error("Layout of schedule table's at column changed from {old:?} to {new:?}")]
    ScheduleAtColumnChanged {
        index: usize,
        old: AlgebraicTypeLayout,
        new: AlgebraicTypeLayout,
    },
    #[error("Layout of schedule table's id column changed from {old:?} to {new:?}")]
    ScheduleIdColumnChanged {
        index: usize,
        old: AlgebraicTypeLayout,
        new: AlgebraicTypeLayout,
    },
    #[error(transparent)]
    IncompatibleRowLayout(#[from] IncompatibleTypeLayoutError),
}

/// Error that can occur when attempting to [`Table::validate_add_columns_schema`].
///
/// Like [`ChangeColumnsError`], this should never normally be seen at runtime.
/// Any such error indicates a **bug in SpacetimeDB**, since incompatible
/// "add column" migrations should be caught earlier by the checks in
/// [`spacetimedb_schema::auto_migrate`].
#[derive(Error, Debug)]
#[error("Cannot change the columns of table `{table_name}` with id {table_id} from `{old:?}` to `{new:?}`: {reason}")]
pub struct AddColumnsError {
    table_id: TableId,
    table_name: TableName,
    old: Vec<ColumnSchema>,
    new: Vec<ColumnSchema>,
    default_values: Vec<AlgebraicValue>,
    reason: AddColumnsErrorReason,
}

#[derive(Error, Debug)]
pub enum AddColumnsErrorReason {
    #[error("Default value type does not match column type for column {0}")]
    DefaultValueTypeMismatch(ColId),
    #[error("Missing default value for column {0}")]
    DefaultValueMissing(ColId),
    #[error("New column schema missing existing columns")]
    MissingExistingColumns,
    #[error(transparent)]
    ExistingColumnsTypeMismatched(#[from] ChangeColumnsErrorReason),
}

/// Computes the parts of a table definition, that are row type dependent, from the row type.
fn table_row_type_dependents(row_type: ProductType) -> (RowTypeLayout, StaticLayoutInTable, VarLenVisitorProgram) {
    let row_layout: RowTypeLayout = row_type.into();
    let static_layout = StaticLayout::for_row_type(&row_layout).map(|sl| (sl, static_bsatn_validator(&row_layout)));
    let visitor_prog = row_type_visitor(&row_layout);

    (row_layout, static_layout, visitor_prog)
}

#[derive(Error, Debug)]
pub enum TableNotEmptyError {
    #[error("Table is not empty")]
    TableNotEmpty,
    #[error(transparent)]
    Table(#[from] TableError),
}

// Public API:
impl Table {
    /// Returns whether this table is tiered, i.e. its eviction policy lets its pages leave memory.
    pub fn is_tiered(&self) -> bool {
        !matches!(self.eviction_policy, EvictionPolicy::Never)
    }

    /// Exempt a newly constructed system table from the memory limit.
    /// Its allocations still contribute to budget usage.
    pub fn with_memory_limit_exemption(mut self) -> Self {
        assert_eq!(self.schema.table_type, StTableType::System);
        assert_eq!(self.eviction_policy, EvictionPolicy::Never);
        assert_eq!(self.num_pages(), 0);
        self.inner.pages.memory_limit_exempt = true;
        self
    }

    /// Creates a new empty table with the given `schema` and `squashed_offset`.
    pub fn new(
        schema: Arc<TableSchema>,
        squashed_offset: SquashedOffset,
        page_manager: Arc<PageManager>,
        eviction_policy: EvictionPolicy,
    ) -> Self {
        let (row_layout, static_layout, visitor_prog) = table_row_type_dependents(schema.get_row_type().clone());

        // By default, we start off with an empty pointer map,
        // which is removed when the first unique index is added.
        let pm = Some(PointerMap::default());
        Self::new_raw(
            schema,
            row_layout,
            static_layout,
            visitor_prog,
            squashed_offset,
            pm,
            page_manager,
            eviction_policy,
        )
    }

    /// Change the columns of `self` to those in `column_schemas`
    /// and returns the old column schemas.
    ///
    /// Returns an error if the new list of column is incompatible with the old.
    pub fn change_columns_to(
        &mut self,
        column_schemas: Vec<ColumnSchema>,
    ) -> Result<Vec<ColumnSchema>, Box<ChangeColumnsError>> {
        unsafe { self.change_columns_to_unchecked(column_schemas, Self::validate_row_type_layout) }
    }

    /// Like [`Self::change_columns_to`], but doesn't care if the new schema is compatible.
    ///
    /// Returns an error if there are any rows in `self`.
    pub fn change_columns_of_empty_table_to(
        &mut self,
        column_schemas: Vec<ColumnSchema>,
    ) -> Result<Vec<ColumnSchema>, TableNotEmptyError> {
        if self.row_count > 0 {
            return Err(TableNotEmptyError::TableNotEmpty);
        }
        // Remove and drop any pages, as even though they must be empty,
        // they may have residual layout-derived data which conflicts with the new schema.
        // Safety: there aren't any pages here, so they cannot conflict with the schema or row layout.
        unsafe { self.set_pages(Vec::new(), &BlobSet::new_for_test())? };

        // Safety: the table has no rows according to its row count,
        // and no pages 'cause we just did `set_pages` to the empty vec.
        unsafe { self.change_columns_to_unchecked(column_schemas, |_, _, _| Ok::<(), std::convert::Infallible>(())) }
            .map_err(|e| match e {})
    }

    /// Validate that the old row type layout can be changed to the new.
    // Intentionally fail fast rather than combining errors with [`spacetimedb_data_structures::error_stream`]
    // because we've (at least theoretically) already passed through
    // `spacetimedb_schema::auto_migrate::ensure_old_ty_upgradable_to_new` to get here,
    // and that method has proper pretty error reporting with `ErrorStream`.
    // The error here is for internal debugging.
    fn validate_row_type_layout(
        &self,
        new_row_layout: &RowTypeLayout,
        column_schemas: &[ColumnSchema],
    ) -> Result<(), Box<ChangeColumnsError>> {
        let schema = self.get_schema();
        let row_layout = self.row_layout();

        let make_err = |reason| {
            Box::new(ChangeColumnsError {
                table_id: schema.table_id,
                table_name: schema.table_name.clone(),
                old: schema.columns().to_vec(),
                new: column_schemas.to_vec(),
                reason,
            })
        };

        // Require that a scheduler table doesn't change the `id` and `at` fields.
        if let Some((schedule, pk)) = schema.schedule.as_ref().zip(schema.pk()) {
            let at_col = schedule.at_column.idx();
            if row_layout[at_col] != new_row_layout[at_col] {
                return Err(make_err(ChangeColumnsErrorReason::ScheduleAtColumnChanged {
                    index: at_col,
                    old: row_layout[at_col].clone(),
                    new: new_row_layout[at_col].clone(),
                }));
            }

            let id_col = pk.col_pos.idx();
            if row_layout[id_col] != new_row_layout[id_col] {
                return Err(make_err(ChangeColumnsErrorReason::ScheduleIdColumnChanged {
                    index: id_col,
                    old: row_layout[id_col].clone(),
                    new: new_row_layout[id_col].clone(),
                }));
            }
        }

        // The `row_layout` must also be compatible with the new.
        if let Err(reason) = row_layout.ensure_compatible_with(new_row_layout) {
            return Err(make_err((*reason).into()));
        }

        Ok(())
    }

    /// Validates that the proposed `new_columns` schema is compatible with the
    /// existing table schema and that all newly added columns are initialized
    /// with default values.
    /// - `new_columns`: columns schema after adding new columns ordered by `ColId`s.
    /// - `default_values`: default values for newly added columns ordered by `ColId`s.
    pub fn validate_add_columns_schema(
        &self,
        new_columns: &[ColumnSchema],
        default_values: &[AlgebraicValue],
    ) -> Result<(), Box<AddColumnsError>> {
        let schema = self.get_schema();
        let existing_columns = &schema.columns;

        let make_err = |reason| {
            Box::new(AddColumnsError {
                table_id: schema.table_id,
                table_name: schema.table_name.clone(),
                old: schema.columns().to_vec(),
                new: new_columns.to_vec(),
                default_values: default_values.to_vec(),
                reason,
            })
        };

        // Ensure we have at least as many (prefix) as the existing columns.
        let Some(old_cols_in_new_schema) = &new_columns.get(..existing_columns.len()) else {
            return Err(make_err(AddColumnsErrorReason::MissingExistingColumns));
        };

        // Ensure that the existing prefix is compatible with the new prefix.
        let new_row_layout: RowTypeLayout = columns_to_row_type(old_cols_in_new_schema).into();
        self.validate_row_type_layout(&new_row_layout, new_columns)
            .map_err(|e| make_err(e.reason.into()))?;

        // Validate that all new columns have default values and their types match.
        for (idx, new_col) in new_columns.iter().skip(existing_columns.len()).enumerate() {
            let default_value = default_values
                .get(idx)
                .ok_or_else(|| make_err(AddColumnsErrorReason::DefaultValueMissing(new_col.col_pos)))?;
            if !new_col.col_type.type_check(default_value, Typespace::EMPTY) {
                return Err(make_err(AddColumnsErrorReason::DefaultValueTypeMismatch(
                    new_col.col_pos,
                )));
            }
        }

        Ok(())
    }

    /// Change the columns of `self` to those in `column_schemas`
    /// and returns the old column schemas.
    ///
    /// Returns an error if the new list of column is incompatible with the old.
    ///
    /// # Safety
    ///
    /// The caller must ensure, using `validate`,
    /// that `new_row_layout` is compatible with the rows existing in `self`.
    ///
    /// Or, the table must be entirely empty, containing zero rows and zero pages.
    /// Zero pages is necessary because empty pages may contain layout-derived metadata.
    pub unsafe fn change_columns_to_unchecked<E>(
        &mut self,
        column_schemas: Vec<ColumnSchema>,
        validate: impl FnOnce(&Self, &RowTypeLayout, &[ColumnSchema]) -> Result<(), E>,
    ) -> Result<Vec<ColumnSchema>, E> {
        // Compute the new row type, layout, and related stuff.
        let new_row_type: ProductType = columns_to_row_type(&column_schemas);
        let (new_row_layout, new_static_layout, new_visitor_prog) = table_row_type_dependents(new_row_type.clone());

        validate(self, &new_row_layout, &column_schemas)?;

        // Set the new layout and friends.
        self.inner.row_layout = new_row_layout;
        self.inner.static_layout = new_static_layout;
        self.inner.visitor_prog = new_visitor_prog;

        // Update the schema.
        let old_column_schemas = self.with_mut_schema(|s| {
            s.row_type = new_row_type;
            mem::replace(&mut s.columns, column_schemas)
        });

        // Recompute the index types.
        self.compute_index_types();

        Ok(old_column_schemas)
    }

    /// Change the row layout and schema to the one of `other`.
    ///
    /// # Safety
    ///
    /// This is safe when a `ChangeColumnsError` would not occur
    /// when using `other.get_schema().columns.clone()`.
    /// The actual safety requirements are more complex but the above
    /// is a super-set of the actual requirements.
    pub unsafe fn set_layout_and_schema_to(&mut self, other: &Table) {
        self.inner.row_layout = other.inner.row_layout.clone();
        self.inner.static_layout = other.inner.static_layout.clone();
        self.inner.visitor_prog = other.inner.visitor_prog.clone();

        self.use_schema_of(other);
        self.compute_index_types();
    }

    /// Re-computes the index key types.
    fn compute_index_types(&mut self) {
        let schema = self.get_schema().clone();
        let row_type = schema.get_row_type();
        for index in self.indexes.values_mut() {
            index.recompute_key_type(row_type);
        }
    }

    /// Returns whether this is a scheduler table.
    pub fn is_scheduler(&self) -> bool {
        self.is_scheduler
    }

    /// Returns whether this is an outbox table.
    pub fn is_outbox(&self) -> bool {
        self.is_outbox
    }

    /// Sets the table's outbox schema and keeps the cached outbox flag in sync.
    pub fn set_outbox(&mut self, outbox: Option<OutboxSchema>) {
        self.is_outbox = outbox.is_some();
        self.with_mut_schema(|s| s.outbox = outbox);
    }

    /// Check if the `row` conflicts with any unique index on `self`,
    /// and if there is a conflict, return `Err`.
    ///
    /// `is_deleted` is a predicate which, for a given row pointer,
    /// returns true if and only if that row should be ignored.
    /// While checking unique constraints against the committed state,
    /// `MutTxId::insert` will ignore rows which are listed in the delete table.
    ///
    /// # Safety
    ///
    /// `row.row_layout() == self.row_layout()` must hold.
    pub unsafe fn check_unique_constraints<'a, I: Iterator<Item = (&'a IndexId, &'a TableIndex)>>(
        &'a self,
        row: &RowRef<'_>,
        adapt: impl FnOnce(btree_map::Iter<'a, IndexId, TableIndex>) -> I,
        mut is_deleted: impl FnMut(RowPointer) -> bool,
    ) -> Result<(), UniqueConstraintViolation> {
        for (&index_id, index) in adapt(self.indexes.iter()).filter(|(_, index)| index.is_unique()) {
            // SAFETY: Caller promised that `row` has the same layout as `self`.
            // The projection of `row`'s type onto the index's columns
            // is therefore the same as the key type.
            let key = unsafe { index.key_from_row(row) };

            if index.seek_point(&key).next().is_some_and(|ptr| !is_deleted(ptr)) {
                return Err(self.build_error_unique(index, index_id, row));
            }
        }
        Ok(())
    }

    /// Insert a `row` into this table, storing its large var-len members in the `blob_store`.
    ///
    /// On success, returns the hash, if any, of the newly-inserted row,
    /// and a `RowRef` referring to the row.s
    /// The hash is only computed if this table has a [`PointerMap`],
    /// i.e., does not have any unique indexes.
    /// If the table has unique indexes,
    /// the returned `Option<RowHash>` will be `None`.
    ///
    /// When a row equal to `row` already exists in `self`,
    /// returns `InsertError::Duplicate(existing_row_pointer)`,
    /// where `existing_row_pointer` is a `RowPointer` which identifies the existing row.
    /// In this case, the duplicate is not inserted,
    /// but internal data structures may be altered in ways that affect performance and fragmentation.
    ///
    /// TODO(error-handling): describe errors from `write_row_to_pages` and return meaningful errors.
    pub fn insert<'a>(
        &'a mut self,
        blobs: &'a BlobSet,
        row: &ProductValue,
    ) -> Result<(Option<RowHash>, RowRef<'a>), InsertError> {
        self.insert_with_reservation(blobs, row, None)
    }

    pub(crate) fn insert_with_reservation<'a>(
        &'a mut self,
        blobs: &'a BlobSet,
        row: &ProductValue,
        reservation: Option<(PageIndex, ReservedPage)>,
    ) -> Result<(Option<RowHash>, RowRef<'a>), InsertError> {
        // Optimistically insert the `row` before checking any constraints
        // under the assumption that errors (unique constraint & set semantic violations) are rare.
        let (row_ref, blob_bytes) = self.insert_physically_pv(blobs, row, reservation)?;
        let row_pin = row_ref.into_pinned_row();

        // Confirm the insertion, checking any constraints, removing the physical row on error.
        // SAFETY: We just inserted `ptr`, so it must be present.
        // Re. `CHECK_SAME_ROW = true`,
        // where `insert` is called, we are not dealing with transactions,
        // and we already know there cannot be a duplicate row error,
        // but we check just in case it isn't.
        let (hash, ..) = unsafe { self.confirm_insertion::<true>(blobs, row_pin.clone(), blob_bytes) }?;
        // SAFETY: Per post-condition of `confirm_insertion`, `row_ptr` refers to a valid row.
        let row_ref = unsafe { self.get_row_ref_from_pinned_unchecked(row_pin) };

        Ok((hash, row_ref))
    }

    pub(crate) fn insert_prepared<'a>(
        &'a mut self,
        blobs: &'a BlobSet,
        prepared: &PreparedInsert,
        reservation: Option<(PageIndex, ReservedPage)>,
    ) -> Result<(Option<RowHash>, RowRef<'a>), InsertError> {
        let (row_ref, blob_bytes) = match &prepared.inner {
            PreparedInsertInner::Product(row) => self.insert_physically_pv(blobs, row, reservation),
            PreparedInsertInner::CopyFixed {
                source_page,
                source_offset,
            } => self.insert_physically_copy_bflatn(blobs, source_page, *source_offset, reservation),
        }?;
        let row_pin = row_ref.into_pinned_row();

        // Confirm the insertion, checking any constraints, removing the physical row on error.
        // SAFETY: We just inserted `ptr`, so it must be present.
        // Re. `CHECK_SAME_ROW = true`,
        // where `insert` is called, we are not dealing with transactions,
        // and we already know there cannot be a duplicate row error,
        // but we check just in case it isn't.
        let (hash, ..) = unsafe { self.confirm_insertion::<true>(blobs, row_pin.clone(), blob_bytes) }?;
        // SAFETY: Per post-condition of `confirm_insertion`, `row_ptr` refers to a valid row.
        let row_ref = unsafe { self.get_row_ref_from_pinned_unchecked(row_pin) };

        Ok((hash, row_ref))
    }

    fn insert_physically_copy_bflatn<'a>(
        &'a mut self,
        blobs: &'a BlobSet,
        source_page: &PageHandle,
        source_offset: PageOffset,
        reservation: Option<(PageIndex, ReservedPage)>,
    ) -> Result<(RowRef<'a>, BlobNumBytes), Error> {
        assert!(self.inner.row_layout.layout().fixed);

        let fixed_row_size = self.row_size();
        let source_page = source_page.read();
        let source = source_page.get_row_data(source_offset, fixed_row_size);
        let squashed_offset = self.squashed_offset;
        let (page_index, fixed_offset, page_pin) =
            self.inner
                .pages
                .with_page_to_insert_row(fixed_row_size, 0, reservation, |page| {
                    // SAFETY: The page and source table use the same fixed row layout.
                    let fixed_offset = unsafe { page.alloc_fixed_len(fixed_row_size) }?;
                    let (mut fixed, _) = page.split_fixed_var_mut();
                    fixed.get_row_mut(fixed_offset, fixed_row_size).copy_from_slice(source);

                    Ok::<_, page::Error>(fixed_offset)
                })?;
        let fixed_offset = fixed_offset?;
        let ptr = RowPointer::new(false, page_index, fixed_offset, squashed_offset);

        // SAFETY: We just inserted `ptr`, so it must be present.
        let row_ref = unsafe { self.inner.get_row_ref_unchecked(blobs, squashed_offset, ptr) }?;
        drop(page_pin);

        Ok((row_ref, BlobNumBytes::default()))
    }

    /// Physically inserts `row` into the page
    /// without inserting it logically into the pointer map.
    ///
    /// This is useful when we need to insert a row temporarily to get back a `RowPointer`.
    /// A call to this method should be followed by a call to [`delete_internal_skip_pointer_map`].
    pub fn insert_physically_pv<'a>(
        &'a mut self,
        blobs: &'a BlobSet,
        row: &ProductValue,
        reservation: Option<(PageIndex, ReservedPage)>,
    ) -> Result<(RowRef<'a>, BlobNumBytes), Error> {
        // SAFETY: `self.pages` is known to be specialized for `self.row_layout`,
        // as `self.pages` was constructed from `self.row_layout` in `Table::new`.
        let (ptr, blob_bytes, page_pin) = unsafe {
            write_row_to_pages(
                &mut self.inner.pages,
                reservation,
                &self.inner.visitor_prog,
                blobs,
                &self.inner.row_layout,
                row,
                self.squashed_offset,
                self.eviction_policy,
            )
        }?;

        self.finish_physical_insert(blobs, ptr, blob_bytes, page_pin)
    }

    /// Physically insert a `row`, encoded in BSATN, into this table,
    /// storing its large var-len members in the `blob_store`.
    ///
    /// On success, returns the hash of the newly-inserted row,
    /// and a `RowRef` referring to the row.
    ///
    /// This does not check for set semantic or unique constraints.
    ///
    /// This is also useful when we need to insert a row temporarily to get back a `RowPointer`.
    /// In this case, A call to this method should be followed by a call to [`delete_internal_skip_pointer_map`].
    ///
    /// When `row` is not valid BSATN at the table's row type,
    /// an error is returned and there will be nothing for the caller to revert.
    #[inline]
    pub fn insert_physically_bsatn<'a>(
        &'a mut self,
        blobs: &'a mut BlobSet,
        row: &[u8],
    ) -> Result<(RowRef<'a>, BlobNumBytes), Error> {
        // Got a static layout? => Use fast-path insertion.
        let static_layout = self.inner.static_layout.as_ref();
        let (ptr, blob_bytes, page_pin) = if let Some((static_layout, static_validator)) = static_layout {
            // Before inserting, validate the row, ensuring type safety.
            // SAFETY: The `static_validator` was derived from the same row layout as the static layout.
            unsafe { validate_bsatn(static_validator, static_layout, row) }.map_err(Error::Decode)?;

            let fixed_row_size = self.inner.row_layout.size();
            let squashed_offset = self.squashed_offset;
            let res = self
                .inner
                .pages
                .with_page_to_insert_row(fixed_row_size, 0, None, |page| {
                    // SAFETY: We've used the right `row_size` and we trust that others have too.
                    // `RowTypeLayout` also ensures that we satisfy the minimum row size.
                    let fixed_offset = unsafe { page.alloc_fixed_len(fixed_row_size) }.map_err(Error::Page)?;
                    let (mut fixed, _) = page.split_fixed_var_mut();
                    let fixed_buf = fixed.get_row_mut(fixed_offset, fixed_row_size);
                    // SAFETY:
                    // - We've validated that `row` is of sufficient length.
                    // - The `fixed_buf` is exactly the right `fixed_row_size`.
                    unsafe { static_layout.deserialize_row_into(fixed_buf, row) };
                    Ok(fixed_offset)
                })
                .map_err(Error::Pages)?;
            match res {
                (page, Ok(offset), pin) => (
                    RowPointer::new(false, page, offset, squashed_offset),
                    0usize.into(),
                    pin,
                ),
                (_, Err(e), _) => return Err(e),
            }
        } else {
            // SAFETY: `self.pages` is known to be specialized for `self.row_layout`,
            // as `self.pages` was constructed from `self.row_layout` in `Table::new`.
            unsafe {
                write_row_to_pages_bsatn(
                    &mut self.inner.pages,
                    &self.inner.visitor_prog,
                    blobs,
                    &self.inner.row_layout,
                    row,
                    self.squashed_offset,
                    self.eviction_policy,
                )
            }?
        };

        self.finish_physical_insert(blobs, ptr, blob_bytes, page_pin)
    }

    /// Finish a physical insertion without leaving an untracked row if pinning
    /// its blobs fails.
    ///
    /// The caller has just written `ptr` and has not indexed it or updated
    /// statistics, so cleanup must only undo physical storage.
    fn finish_physical_insert<'a>(
        &'a mut self,
        blobs: &BlobSet,
        ptr: RowPointer,
        blob_bytes: BlobNumBytes,
        page_pin: Option<PageHandle>,
    ) -> Result<(RowRef<'a>, BlobNumBytes), Error> {
        let page = self
            .inner
            .pages
            .get_page(ptr.page_index())
            .expect("just written page is resident")
            .expect("just written page exists");
        // The page reference now owns the pin that protects subsequent blob faults.
        drop(page_pin);
        let row_blobs = if self.inner.row_layout.layout().fixed {
            Ok(BlobReadSet::empty())
        } else {
            page.with_page(|page| {
                BlobReadSet::new(
                    &self.inner.visitor_prog,
                    page,
                    blobs,
                    &self.inner.row_layout,
                    ptr.page_offset(),
                )
            })
        };
        let page = match page {
            PageRef::Resident(_) => None,
            PageRef::Tiered(handle) => Some(handle),
        };
        match row_blobs {
            Ok(blobs) => {
                let row_ref = RowRef {
                    table: &self.inner,
                    pointer: ptr,
                    page,
                    blobs,
                };
                Ok((row_ref, blob_bytes))
            }
            Err(e) => {
                let row = PinnedRow::new(ptr, page, BlobReadSet::empty());
                // SAFETY: `ptr` was just inserted and is still live.
                unsafe { self.delete_internal_skip_pointer_map(blobs, row) };
                Err(TableError::from(e).into())
            }
        }
    }

    /// Returns all the columns with sequences that need generation for this `row`.
    ///
    /// # Safety
    ///
    /// `self.is_row_present(row)` must hold.
    pub unsafe fn sequence_triggers_for(&self, row: PinnedRow) -> (ColList, SeqIdList) {
        let sequences = &*self.get_schema().sequences;
        let row_ty = self.row_layout().product();

        // SAFETY: Caller promised that `self.is_row_present(row)` holds.
        let row_ref = unsafe { self.get_row_ref_from_pinned_unchecked(row) };

        sequences
            .iter()
            // Find all the sequences that are triggered by this row.
            .filter(|seq| {
                // SAFETY: `seq.col_pos` is in-bounds of `row_ty.elements`
                // as `row_ty` was derived from the same schema as `seq` is part of.
                let elem_ty = unsafe { &row_ty.elements.get_unchecked(seq.col_pos.idx()) };
                // SAFETY:
                // - `elem_ty` appears as a column in the row type.
                // - `AlgebraicValue` is compatible with all types.
                let val = unsafe { AlgebraicValue::unchecked_read_column(&row_ref, elem_ty) };
                val.is_numeric_zero()
            })
            .map(|seq| (seq.col_pos, seq.sequence_id))
            .unzip()
    }

    /// Writes `seq_val` to the column at `col_id` in `row`.
    ///
    /// Truncates the `seq_val` to fit the type of the column.
    ///
    /// # Safety
    ///
    /// - `self.is_row_present(row)` must hold.
    /// - `col_id` must be a valid column, with a primitive integer type, of the row type.
    pub unsafe fn write_gen_val_to_col(&mut self, col_id: ColId, row: &PinnedRow, seq_val: i128) {
        // Writing into a row changes its content, as an insert or delete does.
        self.note_row_change();
        let row_ty = self.inner.row_layout.product();
        // SAFETY: Caller promised that `col_id` was a valid column.
        let elem_ty = unsafe { row_ty.elements.get_unchecked(col_id.idx()) };
        let AlgebraicTypeLayout::Primitive(col_typ) = elem_ty.ty else {
            // SAFETY: Columns with sequences must be primitive types.
            unsafe { unreachable_unchecked() }
        };

        fn write<const N: usize>(dst: &mut [u8], offset: u16, bytes: [u8; N]) {
            let offset = offset as usize;
            dst[offset..offset + N].copy_from_slice(&bytes);
        }

        let ptr = row.pointer();
        let fixed_row_size = self.inner.row_layout.size();
        self.inner
            .pages
            .with_page_mut(ptr.page_index(), fixed_row_size, |page| {
                let fixed_buf = page.get_fixed_row_data_mut(ptr.page_offset(), fixed_row_size);
                match col_typ {
                    PrimitiveType::I8 => write(fixed_buf, elem_ty.offset, (seq_val as i8).to_le_bytes()),
                    PrimitiveType::U8 => write(fixed_buf, elem_ty.offset, (seq_val as u8).to_le_bytes()),
                    PrimitiveType::I16 => write(fixed_buf, elem_ty.offset, (seq_val as i16).to_le_bytes()),
                    PrimitiveType::U16 => write(fixed_buf, elem_ty.offset, (seq_val as u16).to_le_bytes()),
                    PrimitiveType::I32 => write(fixed_buf, elem_ty.offset, (seq_val as i32).to_le_bytes()),
                    PrimitiveType::U32 => write(fixed_buf, elem_ty.offset, (seq_val as u32).to_le_bytes()),
                    PrimitiveType::I64 => write(fixed_buf, elem_ty.offset, (seq_val as i64).to_le_bytes()),
                    PrimitiveType::U64 => write(fixed_buf, elem_ty.offset, (seq_val as u64).to_le_bytes()),
                    PrimitiveType::I128 => write(fixed_buf, elem_ty.offset, seq_val.to_le_bytes()),
                    PrimitiveType::U128 => write(fixed_buf, elem_ty.offset, (seq_val as u128).to_le_bytes()),
                    PrimitiveType::I256 => write(fixed_buf, elem_ty.offset, (i256::from(seq_val)).to_le_bytes()),
                    PrimitiveType::U256 => {
                        write(fixed_buf, elem_ty.offset, (u256::from(seq_val as u128)).to_le_bytes())
                    }
                    // SAFETY: Columns with sequences must be integer types.
                    PrimitiveType::Bool | PrimitiveType::F32 | PrimitiveType::F64 => unsafe { unreachable_unchecked() },
                }
            })
            .expect("pinned row's page is resident")
    }

    /// Performs all the checks necessary after having fully decided on a rows contents.
    ///
    /// This includes inserting the row into any applicable indices and/or the pointer map.
    ///
    /// On `Ok(_)`, statistics of the table are also updated,
    /// and the `ptr` still points to a valid row, and otherwise not.
    ///
    /// If `CHECK_SAME_ROW` holds, an identical row will be treated as a set-semantic duplicate.
    /// Otherwise, it will be treated as a unique constraint violation.
    /// However, `false` should only be passed if it's known beforehand that there is no identical row.
    ///
    /// # Safety
    ///
    /// `self.is_row_present(row)` must hold.
    pub unsafe fn confirm_insertion<'a, const CHECK_SAME_ROW: bool>(
        &'a mut self,
        blobs: &'a BlobSet,
        pinned_row: PinnedRow,
        blob_bytes: BlobNumBytes,
    ) -> Result<(Option<RowHash>, RowPointer), InsertError> {
        let ptr = pinned_row.pointer();
        // SAFETY: Caller promised that `self.is_row_present(ptr)` holds.
        let hash = unsafe { self.insert_into_pointer_map(blobs, pinned_row.clone()) }??;
        // SAFETY: Caller promised that `self.is_row_present(ptr)` holds.
        unsafe { self.insert_into_indices::<CHECK_SAME_ROW>(blobs, pinned_row) }?;

        self.update_statistics_added_row(blob_bytes);
        Ok((hash, ptr))
    }

    /// Confirms a row update, after first updating indices and checking constraints.
    ///
    /// On `Ok(_)`:
    /// - the statistics of the table are also updated,
    /// - the `ptr` still points to a valid row.
    ///
    /// Otherwise, on `Err(_)`:
    /// - `ptr` will not point to a valid row,
    /// - the statistics won't be updated.
    ///
    /// # Safety
    ///
    /// `self.is_row_present(new_row)` and `self.is_row_present(old_row)`  must hold.
    pub unsafe fn confirm_update<'a>(
        &'a mut self,
        blobs: &'a mut BlobSet,
        new: PinnedRow,
        old: PinnedRow,
        blob_bytes_added: BlobNumBytes,
    ) -> Result<RowPointer, InsertError> {
        let new_ptr = new.pointer();

        // (1) Remove old row from indices.
        // SAFETY: Caller promised that `self.is_row_present(old)` holds.
        unsafe { self.delete_from_indices(old.clone()) };

        // Insert new row into indices.
        // SAFETY: Caller promised that `self.is_row_present(new)` holds.
        let res = unsafe { self.insert_into_indices::<true>(blobs, new) };
        if let Err(e) = res {
            // Undo (1). Cleanup removed the replacement's index entries, so the
            // old unique keys are free. Skip duplicate-row comparison: restoring the
            // pinned old row must not try to load another row during rollback.
            unsafe { self.insert_into_indices::<false>(blobs, old) }
                .expect("re-inserting the old row into indices should always work");
            return Err(e);
        }

        // Remove the old row physically.
        // SAFETY: The physical `old_ptr` still exists.
        let blob_bytes_removed = unsafe { self.delete_internal_skip_pointer_map(blobs, old) };
        self.update_statistics_deleted_row(blob_bytes_removed);

        // Update statistics.
        self.update_statistics_added_row(blob_bytes_added);
        Ok(new_ptr)
    }

    /// We've added a row, update the statistics to record this.
    #[inline]
    fn update_statistics_added_row(&mut self, blob_bytes: BlobNumBytes) {
        self.row_count += 1;
        self.blob_store_bytes += blob_bytes;
        self.note_row_change();
    }

    /// We've removed a row, update the statistics to record this.
    #[inline]
    fn update_statistics_deleted_row(&mut self, blob_bytes: BlobNumBytes) {
        self.row_count -= 1;
        self.blob_store_bytes -= blob_bytes;
        self.note_row_change();
    }

    /// Records a change to this table's rows, invalidating every [`UnmodifiedRun`].
    #[inline]
    fn note_row_change(&mut self) {
        self.row_changes += 1;
    }

    /// Returns the root of a run that holds exactly the entries of index `index_id`,
    /// if one was recorded and the table's rows have not changed since.
    /// The root is `None` for an empty run.
    pub fn unmodified_index_run(&self, index_id: IndexId) -> Option<Option<IndexPageHash>> {
        let run = self.unmodified_index_runs.get(&index_id)?;
        assert!(run.row_changes <= self.row_changes);
        (run.row_changes == self.row_changes).then_some(run.root)
    }

    /// Records that the run rooted at `root` holds exactly the entries of index `index_id`.
    pub fn set_unmodified_index_run(&mut self, index_id: IndexId, root: Option<IndexPageHash>) {
        assert!(self.indexes.contains_key(&index_id), "index {index_id} exists");
        let run = UnmodifiedRun {
            row_changes: self.row_changes,
            root,
        };
        self.unmodified_index_runs.insert(index_id, run);
    }

    /// Returns the root of a run that holds exactly the pointer map's entries,
    /// if the table has a pointer map, one was recorded, and the table's rows have not changed since.
    /// The root is `None` for an empty run.
    pub fn unmodified_pointer_map_run(&self) -> Option<Option<IndexPageHash>> {
        self.pointer_map.as_ref()?;
        let run = self.unmodified_pointer_map_run?;
        assert!(run.row_changes <= self.row_changes);
        (run.row_changes == self.row_changes).then_some(run.root)
    }

    /// Records that the run rooted at `root` holds exactly the pointer map's entries.
    pub fn set_unmodified_pointer_map_run(&mut self, root: Option<IndexPageHash>) {
        assert!(self.pointer_map.is_some(), "the table has a pointer map");
        self.unmodified_pointer_map_run = Some(UnmodifiedRun {
            row_changes: self.row_changes,
            root,
        });
    }

    /// Returns the pointer map's entries, as `(row hash, packed row pointer)`, sorted,
    /// or `None` if the table has no pointer map.
    pub fn pointer_map_entries(&self) -> Option<Vec<(u64, u64)>> {
        let pointer_map = self.pointer_map.as_ref()?;
        let mut entries: Vec<(u64, u64)> = pointer_map.iter().map(|(hash, ptr)| (hash.0, ptr.0)).collect();
        entries.sort_unstable();
        assert_eq!(entries.len(), pointer_map.len());
        Some(entries)
    }

    /// Insert row identified by `new` into indices.
    /// This also checks unique constraints.
    /// Deletes the row if there were any violations.
    ///
    /// If `CHECK_SAME_ROW`, upon a unique constraint violation,
    /// this will check if it's really a duplicate row.
    /// Otherwise, the unique constraint violation is returned.
    ///
    /// SAFETY: `self.is_row_present(new)` must hold.
    /// Post-condition: If this method returns `Ok(_)`, the row still exists.
    unsafe fn insert_into_indices<'a, const CHECK_SAME_ROW: bool>(
        &'a mut self,
        blobs: &'a BlobSet,
        new: PinnedRow,
    ) -> Result<(), InsertError> {
        // SAFETY: We just inserted `new`, so it must be present.
        let new_ref = unsafe { self.inner.get_row_ref_from_pinned_unchecked(new.clone()) };

        let mut violation = None;
        for (index_id, index) in self.indexes.iter_mut() {
            // SAFETY: any index in this table was constructed with the same row type as this table.
            if let Err(old) = unsafe { index.check_and_insert(&new_ref) } {
                violation = Some((*index_id, old));
                break;
            }
        }
        if let Some((index_id, old_ptr)) = violation {
            // Found unique constraint violation!
            // Capture comparison errors so they cannot bypass the pinned
            // index and physical-row cleanup below.
            let same_row = if CHECK_SAME_ROW
                    // If the index was added in this tx,
                    // `old` could be a committed row,
                    // which we want to avoid here.
                    // TODO(centril): not 100% correct, could still be a duplicate,
                    // but this is rather pathological and should be fixed when we restructure.
                    && old_ptr.squashed_offset().is_tx_state()
            {
                // SAFETY:
                // - The row layouts are the same as it's the same table.
                // - We know `old` exists in `self` as we just found it in an index.
                // - Caller promised that `new` is valid for `self`.
                unsafe { Self::eq_row_in_page(self, old_ptr, self, new_ref.pointer()) }
            } else {
                Ok(false)
            };
            let error = match same_row {
                Ok(true) => DuplicateError(old_ptr).into(),
                Ok(false) => {
                    let index = self.indexes.get(&index_id).unwrap();
                    self.build_error_unique(index, index_id, &new_ref).into()
                }
                Err(e) => TableError::from(e).into(),
            };

            // Delete row from indices.
            // Do this before the actual deletion, as `index.delete` needs a `RowRef`
            // so it can extract the appropriate value.
            // SAFETY: We just inserted `new`, so it must be present.
            unsafe { self.delete_from_indices_until(new.clone(), index_id) };

            // Cleanup, undo the row insertion of `new`s.
            // SAFETY: We just inserted `new`, so it must be present.
            unsafe { self.delete_internal(blobs, new) };

            return Err(error);
        }

        Ok(())
    }

    /// Finds the [`RowPointer`] to the row in `target_table` equal, if any,
    /// to the already-loaded `needle`,
    /// by any unique index in `target_table`.
    ///
    /// # Safety
    ///
    /// `target_table` and `needle` must have the same row layout.
    unsafe fn find_same_row_via_unique_index(
        target_table: &Table,
        needle: &RowRef<'_>,
    ) -> Result<Option<RowPointer>, TableError> {
        // Use some index (the one with the lowest `IndexId` currently).
        // TODO(centril): this isn't what we actually want.
        // Rather, we'd prefer the index with the simplest type,
        // but this is left as future work as we don't have to optimize this method now.
        let target_index = target_table
            .indexes
            .values()
            .find(|idx| idx.is_unique())
            .expect("there should be at least one unique index");
        // Project the needle row to the columns of the index, and then seek.
        // As this is a unique index, there are 0-1 rows for this key.
        // SAFETY: Caller promised that the row layout of both tables are the same.
        // As `target_index` comes from `target_table`,
        // it follows that `needle`'s type projected to `target_index`'s columns
        // is the same as the index's key type.
        let key = unsafe { target_index.key_from_row(needle) };
        if let Some(target_ptr) = target_index.seek_point(&key).next() {
            // SAFETY:
            // - Caller promised that the row layouts were the same.
            // - We know `target_ptr` exists, as it was in `target_index`, belonging to `target_table`.
            // - `needle` retains access to its live row.
            if unsafe { Self::eq_row_with_ref(target_table, target_ptr, needle) }? {
                return Ok(Some(target_ptr));
            }
        }

        Ok(None)
    }

    /// Insert the row identified by `ptr` into the table's [`PointerMap`],
    /// if the table has one.
    ///
    /// This checks for set semantic violations.
    /// If a set semantic conflict (i.e. duplicate row) is detected by the pointer map,
    /// the row will be deleted and an error returned.
    /// If the pointer map confirms that the row was unique, returns the `RowHash` of that row.
    ///
    /// If this table has no `PointerMap`, returns `Ok(None)`.
    /// In that case, the row's uniqueness will be verified by [`Self::insert_into_indices`],
    /// as this table has at least one unique index.
    ///
    /// SAFETY: `self.is_row_present(row)` must hold.
    /// Post-condition: If this method returns `Ok(_)`, the row still exists.
    unsafe fn insert_into_pointer_map<'a>(
        &'a mut self,
        blobs: &'a BlobSet,
        pinned_row: PinnedRow,
    ) -> Result<Result<Option<RowHash>, DuplicateError>, TableError> {
        if self.pointer_map.is_none() {
            // No pointer map? Set semantic constraint is checked by a unique index instead.
            return Ok(Ok(None));
        };
        let ptr = pinned_row.pointer();

        let existing_row = {
            // Reuse the insertion's pins rather than loading its row and blobs again.
            // SAFETY: The caller guarantees that this pinned row is live in self;
            // searching that same table also guarantees matching row layouts.
            let row = unsafe { self.get_row_ref_from_pinned_unchecked(pinned_row.clone()) };
            unsafe { Self::find_same_row_via_pointer_map(self, &row, None) }
        };
        if !matches!(&existing_row, Ok((_, None))) {
            // A duplicate row or lookup failure must undo the physical insertion.
            // The row is pinned, so this cannot fail due to page faults.

            // SAFETY: Caller promised that `pinned_row` is a valid row in `self`.
            unsafe {
                self.inner
                    .pages
                    .delete_row(&self.inner.visitor_prog, self.row_size(), ptr, blobs)
            }
            .expect("row is resident");
        }

        let (hash, existing_row) = existing_row?;
        if let Some(existing_row) = existing_row {
            return Ok(Err(DuplicateError(existing_row)));
        }

        // If the optimistic insertion was correct,
        // i.e. this is not a set-semantic duplicate,
        // add it to the `pointer_map`.
        self.pointer_map
            .as_mut()
            .expect("pointer map should exist, as it did previously")
            .insert(hash, ptr);

        Ok(Ok(Some(hash)))
    }

    /// Returns the list of pointers to rows which hash to `row_hash`.
    ///
    /// If `self` does not have a [`PointerMap`], always returns the empty slice.
    fn pointers_for(&self, row_hash: RowHash) -> &[RowPointer] {
        self.pointer_map.as_ref().map_or(&[], |pm| pm.pointers_for(row_hash))
    }

    /// Using the [`PointerMap`],
    /// searches `target_table` for a row equal to the already-loaded `needle`.
    ///
    /// Rows are compared for equality by [`eq_row_in_page`].
    ///
    /// Lazily computes the row hash if needed and returns it, or uses the one provided, if any.
    ///
    /// Used for detecting set-semantic duplicates when inserting
    /// into tables without any unique constraints.
    ///
    /// Does nothing and always returns `None` if `target_table` does not have a `PointerMap`,
    /// in which case the caller should instead use [`Self::find_same_row_via_unique_index`].
    ///
    /// Note that we don't need the blob store to compute equality,
    /// as content-addressing means it's sufficient to compare the hashes of large blobs.
    /// (If we see a collision in `BlobHash` we have bigger problems.)
    ///
    /// # Safety
    ///
    /// `target_table` and `needle` must have the same row layout.
    pub unsafe fn find_same_row_via_pointer_map(
        target_table: &Table,
        needle: &RowRef<'_>,
        row_hash: Option<RowHash>,
    ) -> Result<(RowHash, Option<RowPointer>), TableError> {
        let row_hash = row_hash.unwrap_or_else(|| needle.row_hash());
        for &target_ptr in target_table.pointers_for(row_hash) {
            // SAFETY:
            // - Caller promised that the row layouts were the same.
            // - We know `target_ptr` exists, as it was found in a pointer map.
            if unsafe { Self::eq_row_with_ref(target_table, target_ptr, needle) }? {
                return Ok((row_hash, Some(target_ptr)));
            }
        }
        Ok((row_hash, None))
    }

    /// Compare with an already-loaded row without reacquiring its page or blobs.
    /// Only loading the target page can fail; equality needs no target blob contents.
    ///
    /// # Safety
    /// `target_ptr` must refer to a live row in `target_table`, with the same layout as `needle`.
    unsafe fn eq_row_with_ref(
        target_table: &Table,
        target_ptr: RowPointer,
        needle: &RowRef<'_>,
    ) -> Result<bool, PageError> {
        let (target_page, target_offset) = target_table.inner.page_and_offset(target_ptr)?;
        let (needle_page, needle_offset) = needle.page_and_offset();
        // SAFETY: The caller guarantees the target row and matching layouts;
        // the RowRef guarantees that the needle is live and its data is available.
        Ok(target_page.with_page(|target| {
            needle_page.with_page(|needle| unsafe {
                eq_row_in_page(
                    target,
                    needle,
                    target_offset,
                    needle_offset,
                    &target_table.inner.row_layout,
                    target_table.static_layout(),
                )
            })
        }))
    }

    /// Returns whether the row `target_ptr` in `target_table`
    /// is exactly equal to the row `needle_ptr` in `needle_table`.
    ///
    /// # Safety
    ///
    /// - `target_table` and `needle_table` must have the same `row_layout`.
    /// - `target_table.is_row_present(target_ptr)`.
    /// - `needle_table.is_row_present(needle_ptr)`.
    #[inline]
    pub unsafe fn eq_row_in_page(
        target_table: &Table,
        target_ptr: RowPointer,
        needle_table: &Table,
        needle_ptr: RowPointer,
    ) -> Result<bool, PageError> {
        if target_table.inner.pages.is_resident() && needle_table.inner.pages.is_resident() {
            // Bypass the general fallible page-access path for two resident rows.
            let target = target_table.inner.pages.resident_page(target_ptr.page_index());
            let needle = needle_table.inner.pages.resident_page(needle_ptr.page_index());
            // SAFETY: Both tables are borrowed and cannot evict these pages. The
            // caller guarantees that both rows are live and their layouts match.
            return Ok(unsafe {
                eq_row_in_page(
                    target,
                    needle,
                    target_ptr.page_offset(),
                    needle_ptr.page_offset(),
                    &target_table.inner.row_layout,
                    target_table.static_layout(),
                )
            });
        }
        let (target_page, target_offset) = target_table.inner.page_and_offset(target_ptr)?;
        let (needle_page, needle_offset) = needle_table.inner.page_and_offset(needle_ptr)?;

        // SAFETY:
        // - Caller promised that `target_ptr` is valid, so `target_page` and `target_offset` are both valid.
        // - Caller promised that `needle_ptr` is valid, so `needle_page` and `needle_offset` are both valid.
        // - Caller promised that the layouts of `target_table` and `needle_table` are the same,
        //   so `target_table` applies to both.
        //   Moreover `(x: Table).inner.static_layout` is always derived from `x.row_layout`.
        Ok(target_page.with_page(|target| {
            needle_page.with_page(|needle| unsafe {
                eq_row_in_page(
                    target,
                    needle,
                    target_offset,
                    needle_offset,
                    &target_table.inner.row_layout,
                    target_table.static_layout(),
                )
            })
        }))
    }

    /// Search for an already-loaded row, reusing its page and blob pins.
    /// Candidate-page reads remain fallible; no additional rows are pinned in advance.
    ///
    /// # Safety
    /// `target_table` and `needle` must have the same row layout.
    pub unsafe fn find_same_row(
        target_table: &Table,
        needle: &RowRef<'_>,
        row_hash: Option<RowHash>,
    ) -> Result<(Option<RowHash>, Option<RowPointer>), TableError> {
        if target_table.pointer_map.is_some() {
            // SAFETY: Forward the caller's layout requirement.
            let (row_hash, row_ptr) = unsafe { Self::find_same_row_via_pointer_map(target_table, needle, row_hash) }?;
            Ok((Some(row_hash), row_ptr))
        } else {
            // SAFETY: Forward the caller's layout requirement.
            let row_ptr = unsafe { Self::find_same_row_via_unique_index(target_table, needle) }?;
            Ok((row_hash, row_ptr))
        }
    }

    /// Returns a [`RowRef`] for `ptr` or `None` if the row isn't present.
    pub fn get_row_ref<'a>(
        &'a self,
        blob_store: &'a BlobSet,
        ptr: RowPointer,
    ) -> Result<Option<RowRef<'a>>, TableError> {
        if self.is_row_present(ptr)? {
            // SAFETY: We only call `get_row_ref_unchecked` when `is_row_present` holds.
            unsafe { self.get_row_ref_unchecked(blob_store, ptr) }.map(Some)
        } else {
            Ok(None)
        }
    }

    /// Assumes `ptr` is a present row in `self` and returns a [`RowRef`] to it.
    ///
    /// # Safety
    ///
    /// The requirement is that `self.is_row_present(ptr)` must hold.
    /// That is, `ptr` must refer to a row within `self`
    /// which was previously inserted and has not been deleted since.
    ///
    /// This means:
    /// - The `PageIndex` of `ptr` must be in-bounds for `self.pages`.
    /// - The `PageOffset` of `ptr` must be properly aligned for the row type of `self`,
    ///   and must refer to a valid, live row in that page.
    /// - The `SquashedOffset` of `ptr` must match `self.squashed_offset`.
    ///
    /// Showing that `ptr` was the result of a call to [`Table::insert(table, ..)`]
    /// and has not been passed to [`Table::delete(table, ..)`]
    /// is sufficient to demonstrate all of these properties.
    #[inline]
    pub unsafe fn get_row_ref_unchecked<'a>(
        &'a self,
        blobs: &'a BlobSet,
        ptr: RowPointer,
    ) -> Result<RowRef<'a>, TableError> {
        // SAFETY: Caller promised that ^-- holds.
        unsafe { self.inner.get_row_ref_unchecked(blobs, self.squashed_offset, ptr) }
    }

    /// Convert a [PinnedRow] into a [RowRef].
    ///
    /// # Safety
    ///
    /// `self.is_row_present(pinned_row.pointer())` must hold.
    /// That is, `pinned_row` must refer to a row within `self`
    /// which was previously inserted and has not been deleted since.
    ///
    /// See also the safety requirements for [Self::get_row_ref_unchecked].
    pub unsafe fn get_row_ref_from_pinned_unchecked<'a>(&'a self, pinned_row: PinnedRow) -> RowRef<'a> {
        unsafe { self.inner.get_row_ref_from_pinned_unchecked(pinned_row) }
    }

    /// Pin the row referenced by `ptr`.
    ///
    /// # Safety
    ///
    /// `self.is_row_present(ptr)` must hold.
    /// That is, `ptr` must refer to a row within `self`
    /// which was previously inserted and has not been deleted since.
    ///
    /// See also the safety requirements for [Self::get_row_ref_unchecked].
    pub unsafe fn pin_row_unchecked(&self, blobs: &BlobSet, ptr: RowPointer) -> Result<PinnedRow, TableError> {
        let row_ref = unsafe { self.get_row_ref_unchecked(blobs, ptr) }?;
        Ok(row_ref.into_pinned_row())
    }

    /// Deletes a row in the page manager
    /// without deleting it logically in the pointer map.
    ///
    /// # Safety
    ///
    /// `row` must point to a valid, live row in this table.
    pub unsafe fn delete_internal_skip_pointer_map(&mut self, blobs: &BlobSet, row: PinnedRow) -> BlobNumBytes {
        debug_assert!(self.is_row_present(row.pointer()).unwrap());
        if self.inner.row_layout.layout().fixed
            // SAFETY: The caller proves the row is live; the layout check proves
            // that deleting it needs no variable-length or blob operations.
            && unsafe { self.inner.pages.delete_fixed_resident_row(row.pointer(), self.inner.row_layout.size()) }
        {
            return BlobNumBytes::default();
        }
        // Delete the physical row.
        //
        // SAFETY:
        // - `ptr` points to a valid row in this table, per our invariants.
        // - `self.row_size` known to be consistent with `self.pages`,
        //    as the two are tied together in `Table::new`.
        unsafe {
            self.inner
                .pages
                .delete_row(&self.inner.visitor_prog, self.row_size(), row.pointer(), blobs)
        }
        .expect("pinned row can't fault")
    }

    /// Deletes the row identified by `ptr` from the table.
    ///
    /// Returns the number of blob bytes added. This method does not update statistics by itself.
    ///
    /// NOTE: This method skips updating indexes.
    /// Use `delete_unchecked` or `delete` to delete a row with index updating.
    ///
    /// SAFETY: `self.is_row_present(row)` must hold.
    unsafe fn delete_internal(&mut self, blobs: &BlobSet, row: PinnedRow) -> BlobNumBytes {
        // Remove the set semantic association.
        if let Some(pointer_map) = &mut self.pointer_map {
            // SAFETY: `self.is_row_present(row)` holds.
            let row_ref = unsafe { self.inner.get_row_ref_from_pinned_unchecked(row.clone()) };

            let _remove_result = pointer_map.remove(row_ref.row_hash(), row_ref.pointer());
            debug_assert!(_remove_result);
        }

        // Delete the physical row.
        // SAFETY: `row` points to a valid row in this table as `self.is_row_present(row)` holds.
        unsafe { self.delete_internal_skip_pointer_map(blobs, row) }
    }

    /// Deletes `row` from the table.
    ///
    /// This method does update statistics.
    /// The existing pins keep the row's data resident, so deletion needs no storage I/O.
    ///
    /// # Safety
    ///
    /// `row` must still be live in this table and retain the pins from its acquisition.
    /// A pin prevents eviction; it does not prevent deletion or row-slot reuse.
    pub unsafe fn delete_unchecked(&mut self, blobs: &BlobSet, row: PinnedRow) {
        // Delete row from indices.
        // Do this before the actual deletion, as `index.delete` needs a `RowRef`
        // so it can extract the appropriate value.
        // SAFETY: Caller promised that `self.is_row_present(row)` holds.
        unsafe { self.delete_from_indices(row.clone()) };

        // SAFETY: Caller promised that `self.is_row_present(row)` holds.
        let blob_bytes_deleted = unsafe { self.delete_internal(blobs, row) };

        self.update_statistics_deleted_row(blob_bytes_deleted);
    }

    /// Delete `row` from all the indices of this table until `index_id` is reached.
    /// The range is exclusive of `index_id`.
    ///
    /// SAFETY: `self.is_row_present(row)` must hold.
    unsafe fn delete_from_indices_until(&mut self, row: PinnedRow, index_id: IndexId) {
        // SAFETY: Caller promised that `self.is_row_present(row)` holds.
        let row_ref = unsafe { self.inner.get_row_ref_from_pinned_unchecked(row) };

        for (_, index) in self.indexes.range_mut(..index_id) {
            // SAFETY: any index in this table was constructed with the same row type as this table.
            unsafe { index.delete(&row_ref) };
        }
    }

    /// Delete `row` from all the indices of this table.
    ///
    /// SAFETY: `self.is_row_present(row)` must hold.
    unsafe fn delete_from_indices(&mut self, row: PinnedRow) {
        // SAFETY: Caller promised that `self.is_row_present(row)` holds.
        let row_ref = unsafe { self.inner.get_row_ref_from_pinned_unchecked(row) };

        for index in self.indexes.values_mut() {
            // SAFETY: any index in this table was constructed with the same row type as this table.
            unsafe { index.delete(&row_ref) };
        }
    }

    /// Deletes the row identified by `ptr` from the table.
    ///
    /// The function `before` is run on the to-be-deleted row,
    /// if it is present, before deleting.
    /// This enables callers to extract the deleted row.
    /// E.g. applying deletes when squashing/merging a transaction into the committed state
    /// passes `|row| row.to_product_value()` as `before`
    /// so that the resulting `ProductValue`s can be passed to the subscription evaluator.
    pub fn delete<'a, R>(
        &'a mut self,
        blobs: &'a BlobSet,
        ptr: RowPointer,
        before: impl for<'b> FnOnce(RowRef<'b>) -> R,
    ) -> Result<Option<R>, TableError> {
        if !self.is_row_present(ptr)? {
            return Ok(None);
        };

        // SAFETY: We only call `get_row_ref_unchecked` when `is_row_present` holds.
        let row_ref = unsafe { self.get_row_ref_unchecked(blobs, ptr) }?;
        let row_pin = row_ref.clone().into_pinned_row();

        let ret = before(row_ref);

        // SAFETY: We've checked above that `self.is_row_present(ptr)`.
        unsafe { self.delete_unchecked(blobs, row_pin) };

        Ok(Some(ret))
    }

    pub fn delete_pinned<R>(
        &mut self,
        blobs: &BlobSet,
        row: PinnedRow,
        before: impl for<'b> FnOnce(RowRef<'b>) -> R,
    ) -> Result<Option<R>, TableError> {
        if !self.is_row_present(row.pointer())? {
            return Ok(None);
        }

        // SAFETY: We only call `get_row_ref_from_pinned_unchecked` when `is_row_present` holds.
        let ret = before(unsafe { self.get_row_ref_from_pinned_unchecked(row.clone()) });

        // SAFETY: We've checked above that `self.is_row_present(ptr)`.
        unsafe { self.delete_unchecked(blobs, row) };

        Ok(Some(ret))
    }

    /// If a row exists in `self` which matches `row`
    /// by [`Table::find_same_row`],
    /// delete that row.
    ///
    /// If a matching row was found, returns the pointer to that row.
    /// The returned pointer is now invalid, as the row to which it referred has been deleted.
    ///
    /// This operation works by temporarily inserting the `row` into `self`,
    /// checking `find_same_row` on the newly-inserted row,
    /// preparing a deletion [PreparedCommit] of the matching row if it exists,
    /// removing the temporary insertion,
    /// and then applying the prepared deletion.
    ///
    /// This method is used during replay, not regular transaction processing.
    pub fn delete_equal_row(&mut self, blobs: &BlobSet, row: &ProductValue) -> Result<Option<RowPointer>, Error> {
        let (existing_row_ptr, prepared) = self.with_temporary_row(blobs, row, |table, needle| {
            // SAFETY: The temporary row has this table's layout.
            let (_, existing_row_ptr) = unsafe { Self::find_same_row(table, &needle, None) }?;

            // Pin the real deletion before changing any indices or row data.
            let prepared = existing_row_ptr
                .map(|ptr| table.prepare_commit(blobs, [ptr], std::iter::empty()))
                .transpose()?;
            Ok((existing_row_ptr, prepared))
        })?;
        // Commit the changes.
        if let Some(prepared) = prepared {
            prepared.apply(self, blobs);
        }

        Ok(existing_row_ptr)
    }

    /// Make `row` temporarily available for lookup without indexing or counting
    /// it.
    ///
    /// The row reference is valid only during `with`; cleanup runs on both
    /// success and error, before returning the callback's result.
    pub fn with_temporary_row<T>(
        &mut self,
        blobs: &BlobSet,
        row: &ProductValue,
        with: impl FnOnce(&Self, RowRef<'_>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        // Insert `row` temporarily so `temp_ptr` and `hash` can be used to find the row.
        // This must avoid consulting and inserting to the pointer map,
        // as the row is already present, set-semantically.
        //
        // Write without constructing a RowRef: pinning all the row's blobs can
        // fail after serialization succeeds, and that must also run cleanup.
        //
        // SAFETY: The page set, visitor, and row layout belong to this table.
        let (temp_ptr, _, page_pin) = unsafe {
            write_row_to_pages(
                &mut self.inner.pages,
                None,
                &self.inner.visitor_prog,
                blobs,
                &self.inner.row_layout,
                row,
                self.squashed_offset,
                self.eviction_policy,
            )
        }?;
        // The just written page is resident.
        // Pin it with an empty blob read set, as we don't need resident blobs
        // for deletion after applying `with`.
        let temp_page = match self
            .inner
            .pages
            .get_page(temp_ptr.page_index())
            .expect("just written page is resident")
            .expect("just written page exists")
        {
            PageRef::Resident(_) => None,
            PageRef::Tiered(page_handle) => Some(page_handle),
        };
        let temp_pin = PinnedRow::new(temp_ptr, temp_page, BlobReadSet::empty());
        drop(page_pin);

        // SAFETY: The temporary row is live and its page is pinned.
        // Keep blob-pinning errors in `result` so they also run cleanup below.
        let result = unsafe { self.get_row_ref_unchecked(blobs, temp_ptr) }
            .map_err(Error::from)
            .and_then(|row| with(self, row));

        // Remove the temporary row we inserted in the beginning.
        // It was never added to the pointer map or statistics. Its page is still
        // pinned, and freeing blob refs only touches the catalog, so cleanup
        // cannot fault or perform storage I/O, even for non-resident blobs.
        //
        // SAFETY: `temp_ptr` is valid as we just inserted it.
        unsafe { self.delete_internal_skip_pointer_map(blobs, temp_pin) };

        result
    }

    /// Visit each blob reference without loading the blob's contents. Two fields
    /// pointing to the same blob are visited twice: each owns a reference.
    fn for_each_blob_ref(&self, mut visit: impl FnMut(BlobHash) -> Result<(), BlobError>) -> Result<(), TableError> {
        if self.blob_store_bytes.0 == 0 {
            return Ok(());
        }
        for index in 0..self.inner.pages.num_pages() {
            let Some(page) = self.inner.pages.get_page(PageIndex(index as _))? else {
                continue;
            };
            let page = page.read();
            for offset in page.iter_fixed_len(self.row_size()) {
                let row = page.get_row_data(offset, self.row_size());
                // SAFETY: The iterator yields live rows of this table,
                // whose layout matches the table's visitor program.
                for var_len in
                    unsafe { self.inner.visitor_prog.visit_var_len(row) }.filter(|var_len| var_len.is_large_blob())
                {
                    // SAFETY: A live large-blob reference points to a
                    // valid granule containing its content hash.
                    let granule = unsafe { page.iter_var_len_object(var_len.first_granule) }
                        .next()
                        .expect("large blob has a hash granule");
                    visit(granule.blob_hash())?;
                }
            }
        }
        Ok(())
    }

    /// Pin the pages and blobs needed for a cache-policy migration.
    /// The storage policy stays unchanged until apply, so a failed preparation
    /// can be discarded without undoing a conversion.
    pub fn prepare_eviction_policy(
        &self,
        blobs: &BlobSet,
        policy: EvictionPolicy,
    ) -> Result<PreparedEvictionPolicy, TableError> {
        self.prepare_eviction_policy_with_blob_refs(blobs, policy, &[], &[])
    }

    /// Prepare a policy change for the rows remaining after a planned commit.
    /// Blob reference lists preserve duplicates and must describe the same row
    /// changes that will be applied before the policy change.
    pub fn prepare_eviction_policy_with_blob_refs(
        &self,
        blobs: &BlobSet,
        policy: EvictionPolicy,
        deleted_refs: &[BlobHash],
        inserted_refs: &[BlobHash],
    ) -> Result<PreparedEvictionPolicy, TableError> {
        let mut prepared = PreparedEvictionPolicy {
            old_policy: self.eviction_policy,
            policy,
            pins: None,
            blob_refs: BTreeMap::new(),
        };

        if policy == self.eviction_policy {
            return Ok(prepared);
        }

        // Discover references while faults are allowed.
        self.for_each_blob_ref(|hash| {
            prepared.clone_ref(hash);

            Ok(())
        })?;

        match (self.eviction_policy, policy) {
            // Policy is unchanged.
            (EvictionPolicy::Never, EvictionPolicy::Never)
            | (EvictionPolicy::Memory, EvictionPolicy::Memory)
            | (EvictionPolicy::Disk, EvictionPolicy::Disk)
            // Current policy `Never` means every object is already resident.
            // As the policy change is applied under the old policy, we don't
            // need to pin anything.
            | (EvictionPolicy::Never, _)
            // Target policy `Disk` only relaxes pinning requirements.
            | (_, EvictionPolicy::Disk) => {}
            // Target policy `Never` requires pinning every object.
            (_, EvictionPolicy::Never) => {
                let pinned_pages = self.inner.pages.pin_all_pages()?;
                let mut pinned_blobs = Vec::new();
                for hash in prepared.blob_refs.keys().copied() {
                    pinned_blobs.push(blobs.get(hash.into())?);
                }
                prepared.pins = PreparedEvictionPolicyPins::Memory {
                    pages: pinned_pages,
                    blobs: pinned_blobs,
                }.into();
            }
            // Target policy `Memory` requires fetching and disk-pinning.
            (EvictionPolicy::Disk, EvictionPolicy::Memory) => {
                let pinned_pages = self.inner.pages.ensure_disk()?;
                let mut pinned_blobs = Vec::new();
                for hash in prepared.blob_refs.keys().copied() {
                    pinned_blobs.push(blobs.ensure_disk(hash.into())?);
                }
                prepared.pins = PreparedEvictionPolicyPins::Disk {
                    pages: pinned_pages,
                    blobs: pinned_blobs,
                }.into();
            }
        }

        // Update the blob ref counts.
        // Existing objects are protected above. The commit's insertion handles
        // protect new objects that have not yet entered the committed blob set.
        for hash in deleted_refs {
            prepared.free_ref(*hash);
        }
        for hash in inserted_refs {
            prepared.clone_ref(*hash);
        }

        Ok(prepared)
    }

    /// Prepare release of every large-blob reference owned by this table.
    ///
    /// Used when the table is dropped.
    ///
    /// Reads row pages without faulting blob contents or changing reference counts.
    /// Repeated references to the same blob are retained individually.
    pub fn prepare_blob_release(&self) -> Result<PreparedBlobRelease, TableError> {
        // We only need hashes, not blob contents, and can release each page
        // between reads rather than pinning the entire table in memory.
        let mut blob_refs = Vec::new();
        self.for_each_blob_ref(|hash| {
            blob_refs.push(hash);
            Ok(())
        })?;

        Ok(PreparedBlobRelease {
            blob_refs,
            eviction_policy: self.eviction_policy,
        })
    }

    /// Clears this table, removing all present rows from it.
    pub fn clear(&mut self, blobs: &BlobSet) -> Result<u64, TableError> {
        // Complete all page reads before mutating anything.
        let blob_refs_to_free = self.prepare_blob_release()?;

        blob_refs_to_free.apply(blobs);
        // Free all pages, marking them as absent.
        self.inner.pages.clear();
        // Clear indexes.
        for index in self.indexes.values_mut() {
            *index = index.clone_structure();
        }
        // Empty pointer map.
        if let Some(pointer_map) = &mut self.pointer_map {
            *pointer_map = PointerMap::default();
        }
        // Update metadata.
        let row_count = self.row_count;
        self.row_count = 0;
        self.blob_store_bytes = BlobNumBytes::default();
        self.note_row_change();

        Ok(row_count)
    }

    /// Returns the row type for rows in this table.
    pub fn get_row_type(&self) -> &ProductType {
        self.get_schema().get_row_type()
    }

    /// Returns the schema for this table.
    pub fn get_schema(&self) -> &Arc<TableSchema> {
        &self.schema
    }

    /// Runs a mutation on the [`TableSchema`] of this table.
    ///
    /// This uses a clone-on-write mechanism.
    /// If none but `self` refers to the schema, then the mutation will be in-place.
    /// Otherwise, the schema must be cloned, mutated,
    /// and then the cloned version is written back to the table.
    pub fn with_mut_schema<R>(&mut self, with: impl FnOnce(&mut TableSchema) -> R) -> R {
        with(Arc::make_mut(&mut self.schema))
    }

    /// Runs a mutation on the [`TableSchema`] of this table
    /// and then sets the schema of `other` to that of `self`.
    pub fn with_mut_schema_and_clone<R>(&mut self, other: &mut Table, with: impl FnOnce(&mut TableSchema) -> R) -> R {
        let ret = self.with_mut_schema(with);
        other.use_schema_of(self);
        ret
    }

    /// Makes `self` use the schema of `other`.
    ///
    /// Here, `self` will typically be a commit table and `other` a tx table, or the reverse.
    fn use_schema_of(&mut self, other: &Self) {
        self.schema = other.get_schema().clone();
    }

    /// Returns a new [`TableIndex`] for `table`.
    pub fn new_index(&self, algo: &IndexAlgorithm, is_unique: bool) -> Result<TableIndex, InvalidFieldError> {
        TableIndex::new(
            self.get_schema().get_row_type(),
            algo.columns().to_owned(),
            IndexKind::from_algo(algo),
            is_unique,
        )
    }

    /// Inserts a new `index` into the table.
    ///
    /// The index will be populated using the rows of the table.
    ///
    /// # Panics
    ///
    /// Panics if any row would violate `index`'s unique constraint, if it has one.
    ///
    /// # Safety
    ///
    /// Caller must promise that `index` was constructed with the same row type/layout as this table.
    pub unsafe fn insert_index(
        &mut self,
        blobs: &BlobSet,
        index_id: IndexId,
        mut index: TableIndex,
    ) -> Result<Result<(), String>, TableError> {
        let rows = self.scan_rows(blobs);
        // SAFETY: Caller promised that table's row type/layout
        // matches that which `index` was constructed with.
        // It follows that this applies to any `rows`, as required.
        let violation = unsafe { index.build_from_rows(rows) }?;
        if let Err(ptr) = violation {
            // SAFETY: `ptr` just came out of `self.scan_rows`, so it is present.
            let row = unsafe { self.get_row_ref_unchecked(blobs, ptr) }?.to_product_value();

            let errmsg = if let Some(index_schema) = self
                .schema
                .indexes
                .iter()
                .find(|index_schema| index_schema.index_id == index_id)
            {
                let cols = index_schema.index_algorithm.columns().to_owned();
                let cols_infos = cols
                    .iter()
                    .map(|col| {
                        self.schema
                            .get_column(col.idx())
                            .map(|c| format!("`{}`", &*c.col_name))
                            .unwrap_or_else(|| "<unknown>".into())
                    })
                    .join(",");

                format!(
                    "Adding index `{}` {:?} to table `{}` {:?} on columns `{}` {:?} should cause no unique constraint violations.\
                    Found violation at pointer {ptr:?} to row {:?}.",
                    index_schema.index_name,
                    index_schema.index_id,
                    self.schema.table_name,
                    self.schema.table_id,
                    cols_infos,
                    cols,
                    row,
                )
            } else {
                format!(
                    "Adding index to table `{}` {:?} on columns `{:?}` with key type {:?} should cause no unique constraint violations.\
                    Found violation at pointer {ptr:?} to row {:?}.",
                    self.schema.table_name,
                    self.schema.table_id,
                    index.indexed_columns(),
                    index.key_type(),
                    row,
                )
            };

            return Ok(Err(errmsg));
        }

        // SAFETY: Forward caller requirement.
        unsafe { self.add_index(index_id, index) };
        Ok(Ok(()))
    }

    /// Adds an index to the table without populating.
    ///
    /// # Safety
    ///
    /// Caller must promise that `index` was constructed with the same row type/layout as this table.
    pub unsafe fn add_index(&mut self, index_id: IndexId, index: TableIndex) -> Option<PointerMap> {
        let is_unique = index.is_unique();
        self.indexes.insert(index_id, index);
        // A run recorded for an earlier index with the same ID does not hold this one's entries.
        self.unmodified_index_runs.remove(&index_id);

        // Remove the pointer map, if any.
        if is_unique {
            self.pointer_map.take()
        } else {
            None
        }
    }

    /// Removes an index from the table.
    ///
    /// Returns whether an index existed with `index_id`.
    pub fn delete_index(
        &mut self,
        blobs: &BlobSet,
        index_id: IndexId,
        pointer_map: Option<PointerMap>,
    ) -> Result<Option<TableIndex>, TableError> {
        let Some(index) = self.indexes.get(&index_id) else {
            return Ok(None);
        };

        // If we removed the last unique index, add a pointer map.
        let needs_pointer_map =
            index.is_unique() && self.indexes.iter().all(|(id, idx)| *id == index_id || !idx.is_unique());
        let pointer_map = needs_pointer_map
            .then(|| pointer_map.map_or_else(|| self.rebuild_pointer_map(blobs), Ok))
            .transpose()?;

        // Commit the changes only if pointer map rebuild was successful.
        let index = self.indexes.remove(&index_id).expect("index existence checked above");
        self.unmodified_index_runs.remove(&index_id);
        if let Some(pointer_map) = pointer_map {
            self.pointer_map = Some(pointer_map);
        }

        Ok(Some(index))
    }

    // When a transaction rolls back, we do not want to rebuild the pointer map,
    // because that could cause page faults, making rollback fallible.
    // `PendingSchemaChange` should ensure that we eventually end up with the
    // same pointer map (or none) as before.
    pub fn rollback_add_index(&mut self, index_id: IndexId, pointer_map: Option<PointerMap>) -> Option<TableIndex> {
        let index = self.indexes.remove(&index_id)?;
        self.unmodified_index_runs.remove(&index_id);
        // Only adding a unique index takes the pointer map. Undoing a
        // non-unique index addition must preserve the map already present.
        if index.is_unique() {
            self.pointer_map = pointer_map;
        }
        Some(index)
    }

    /// Take the pointer map, if any, returning it.
    ///
    /// This is used when making an index unique — a unique index subsumes
    /// the pointer map's role of preventing duplicate rows.
    pub fn take_pointer_map(&mut self) -> Option<PointerMap> {
        self.pointer_map.take()
    }

    /// Restore a previously taken pointer map.
    ///
    /// This is used on rollback when a unique constraint is removed
    /// and no other unique indices remain.
    pub fn restore_pointer_map(&mut self, pointer_map: PointerMap) {
        self.pointer_map = Some(pointer_map);
    }

    /// Returns whether this table has any unique index.
    pub fn has_unique_index(&self) -> bool {
        self.indexes.values().any(|idx| idx.is_unique())
    }

    /// Returns whether this table currently holds a pointer map.
    ///
    /// Verifies the invariant "pointer map is present iff no unique index exists".
    pub fn has_pointer_map(&self) -> bool {
        self.pointer_map.is_some()
    }

    /// Returns an iterator over all the rows of `self`, yielded as [`RowRef`]s.
    pub fn scan_rows<'a>(&'a self, blobs: &'a BlobSet) -> TableScanIter<'a> {
        TableScanIter {
            current_page: None, // Will be filled by the iterator.
            current_page_idx: PageIndex(0),
            table: self,
            blobs,
        }
    }

    /// Returns a list of all present row pointers.
    pub fn scan_all_row_ptrs(&self) -> Result<Vec<RowPointer>, TableError> {
        let mut ptrs = Vec::with_capacity(self.row_count as usize);
        // Avoid using `scan_rows`, which constructs `RowRef`s and faults in
        // blobs. We don't need them, as we're only interested in the row
        // pointers.
        for index in 0..self.inner.pages.num_pages() {
            let page_index = PageIndex(index as _);
            let Some(page) = self.inner.pages.get_page(page_index)? else {
                continue;
            };
            page.with_page(|page| {
                ptrs.extend(
                    page.iter_fixed_len(self.row_size())
                        .map(|page_offset| RowPointer::new(false, page_index, page_offset, self.squashed_offset)),
                )
            });
        }
        Ok(ptrs)
    }

    /// Returns this table combined with the index for [`IndexId`], if any.
    pub fn get_index_by_id_with_table<'a>(
        &'a self,
        blobs: &'a BlobSet,
        index_id: IndexId,
    ) -> Option<TableAndIndex<'a>> {
        Some(TableAndIndex {
            table: self,
            blobs,
            index: self.get_index_by_id(index_id)?,
        })
    }

    /// Returns the [`TableIndex`] for this [`IndexId`].
    pub fn get_index_by_id(&self, index_id: IndexId) -> Option<&TableIndex> {
        self.indexes.get(&index_id)
    }

    /// Returns this table combined with the first index with `cols`, if any.
    pub fn get_index_by_cols_with_table<'a>(&'a self, blobs: &'a BlobSet, cols: &ColList) -> Option<TableAndIndex<'a>> {
        let (_, index) = self.get_index_by_cols(cols)?;
        Some(TableAndIndex {
            table: self,
            blobs,
            index,
        })
    }

    /// Returns the first [`TableIndex`] with the given [`ColList`].
    pub fn get_index_by_cols(&self, cols: &ColList) -> Option<(IndexId, &TableIndex)> {
        self.indexes
            .iter()
            .find(|(_, index)| index.indexed_columns() == cols)
            .map(|(id, idx)| (*id, idx))
    }

    /// Returns all [`TableIndex`]es with the given [`ColList`].
    pub fn get_indexes_by_cols(&self, cols: &ColList) -> Vec<(IndexId, &TableIndex)> {
        self.indexes
            .iter()
            .filter(|(_, index)| index.indexed_columns() == cols)
            .map(|(id, idx)| (*id, idx))
            .collect()
    }

    /// Makes the index at `index_id` non-unique.
    ///
    /// If no unique indices remain after this, rebuilds and restores the pointer map.
    pub fn make_index_non_unique(&mut self, index_id: IndexId, blobs: &BlobSet) -> Result<(), TableError> {
        // If the index is the only unique index, we'll need to rebuild the
        // pointer map.
        let needs_pointer_map = self.indexes.get(&index_id).is_some_and(TableIndex::is_unique)
            && self.indexes.values().filter(|idx| idx.is_unique()).count() == 1;
        let pointer_map = needs_pointer_map
            .then(|| {
                assert!(self.pointer_map.is_none());
                self.rebuild_pointer_map(blobs)
            })
            .transpose()?;

        // Commit changes after potential pointer map rebuild succeeded.
        if let Some(idx) = self.indexes.get_mut(&index_id) {
            idx.make_non_unique();
        }
        if let Some(pointer_map) = pointer_map {
            self.restore_pointer_map(pointer_map);
        }

        Ok(())
    }

    /// Clones the structure of this table into a new one with
    /// the same schema, visitor program, and indices.
    /// The new table will be completely empty
    /// and will use the given `squashed_offset` instead of that of `self`.
    pub fn clone_structure(&self, squashed_offset: SquashedOffset) -> Self {
        self.clone_structure_with_page_manager(squashed_offset, self.inner.pages.manager.clone())
    }

    /// Clone the empty table structure into a different page manager.
    #[cfg(any(test, feature = "test"))]
    pub fn clone_structure_in(&self, squashed_offset: SquashedOffset, page_manager: Arc<PageManager>) -> Self {
        self.clone_structure_with_page_manager(squashed_offset, page_manager)
    }

    fn clone_structure_with_page_manager(
        &self,
        squashed_offset: SquashedOffset,
        page_manager: Arc<PageManager>,
    ) -> Self {
        // Clone a bunch of static data.
        // NOTE(centril): It's important that these be cheap to clone.
        // This is why they are all `Arc`ed or have some sort of small-vec optimization.
        let schema = self.schema.clone();
        let layout = self.row_layout().clone();
        let sbl = self.inner.static_layout.clone();
        let visitor = self.inner.visitor_prog.clone();
        let eviction_policy = self.inner.pages.eviction_policy;

        // If we had a pointer map, we'll have one in the cloned one as well, but empty.
        let pm = self.pointer_map.as_ref().map(|_| PointerMap::default());

        // Make the new table.
        let mut new = Table::new_raw(
            schema,
            layout,
            sbl,
            visitor,
            squashed_offset,
            pm,
            page_manager,
            eviction_policy,
        );
        new.inner.pages.memory_limit_exempt = self.inner.pages.memory_limit_exempt;

        // Clone the index structure. The table is empty, so no need to `build_from_rows`.
        for (&index_id, index) in self.indexes.iter() {
            new.indexes.insert(index_id, index.clone_structure());
        }
        new
    }

    /// Returns the number of bytes occupied by the pages and the blob store.
    /// Note that result can be more than the actual physical size occupied by the table
    /// because the blob store implementation can do internal optimizations.
    /// For more details, refer to the documentation of `self.blob_store_bytes`.
    pub fn bytes_occupied_overestimate(&self) -> usize {
        (self.num_pages() * PAGE_DATA_SIZE) + (self.blob_store_bytes.0)
    }

    /// Returns the bytes occupied by this table's allocated physical row pages.
    pub fn page_bytes(&self) -> u64 {
        (self.num_pages() * mem::size_of::<Page>()) as u64
    }

    /// Reset the internal storage of `self` to be `pages`.
    ///
    /// This recomputes the pointer map based on the `pages`,
    /// but does not recompute indexes.
    ///
    /// Used when restoring from a snapshot.
    ///
    /// # Safety
    ///
    /// The schema of rows stored in the `pages` must exactly match `self.schema` and `self.inner.row_layout`.
    pub unsafe fn set_pages(&mut self, pages: Vec<Option<Box<Page>>>, blobs: &BlobSet) -> Result<(), TableError> {
        self.inner.pages.set_contents(pages, self.inner.row_layout.size());

        // Compute the row count and blob store size, build the pointer map, and
        // pin blobs if this is a never-evict table.
        //
        // Do this within a single table scan, rather than calling
        // `self.rebuild_pointer_map`.
        let mut row_count = 0;
        let mut blob_store_bytes = 0;
        let mut pointer_map = Vec::new();
        for row in self.scan_rows(blobs) {
            let row = row?;

            row_count += 1;
            pointer_map.push((row.row_hash(), row.pointer()));

            // Reconstruct `blob_store_bytes`.
            //
            // Blobs are accounted per-reference, without deduplication, so we
            // need to inspect the row rather than just using the row's
            // BlobReadSet.
            //
            // If this is a `NeverEvict` table, also pin all the blobs. Again,
            // we need one pin count per reference, without deduplication.
            let (page, offset) = row.page_and_offset();
            page.with_page(|page| -> Result<(), BlobError> {
                let data = page.get_row_data(offset, self.inner.row_layout.size());
                let visitor = &self.inner.visitor_prog;

                // SAFETY: Forward caller requirements.
                for var_len in unsafe { visitor.visit_var_len(data) }.filter(|var_len| var_len.is_large_blob()) {
                    // SAFETY: A live large-blob reference points to a hash granule.
                    let granule = unsafe { page.iter_var_len_object(var_len.first_granule) }
                        .next()
                        .expect("large blob has a hash granule");
                    let blob_hash = granule.blob_hash();
                    let blob = blobs.get(blob_hash.into())?;

                    blob_store_bytes += blob.size() as usize;

                    match self.eviction_policy {
                        EvictionPolicy::Never => blobs.pin_handle(&blob)?,
                        EvictionPolicy::Memory => blobs.pin_disk(blob.hash()),
                        EvictionPolicy::Disk => {}
                    }
                }

                Ok(())
            })?;
        }

        self.row_count = row_count;
        self.blob_store_bytes = blob_store_bytes.into();
        self.pointer_map = Some(pointer_map.into_iter().collect());
        self.note_row_change();

        Ok(())
    }

    /// Returns the number of rows resident in this table.
    ///
    /// This method runs in constant time.
    pub fn num_rows(&self) -> u64 {
        self.row_count
    }

    #[cfg(test)]
    fn reconstruct_num_rows(&self) -> u64 {
        self.pages()
            .iter_present_pages()
            .map(|page| page.reconstruct_num_rows() as u64)
            .sum()
    }

    /// Returns the number of bytes used by rows resident in this table.
    ///
    /// This includes data bytes, padding bytes and some overhead bytes,
    /// as described in the docs for [`Page::bytes_used_by_rows`],
    /// but *does not* include:
    ///
    /// - Unallocated space within pages.
    /// - Per-page overhead (e.g. page headers).
    /// - Table overhead (e.g. the [`RowTypeLayout`], [`PointerMap`], [`Schema`] &c).
    /// - Indexes.
    /// - Large blobs in the [`BlobSet`].
    ///
    /// Of these, the caller should inspect the blob store in order to account for memory usage by large blobs,
    /// and call [`Self::bytes_used_by_index_keys`] to account for indexes,
    /// but we intend to eat all the other overheads when billing.
    ///
    // TODO(perf, centril): consider storing the total number of granules in the table instead
    // so that this runs in constant time rather than O(|Pages|).
    pub fn bytes_used_by_rows(&self) -> u64 {
        self.pages()
            .iter_present_pages()
            .map(|page| page.bytes_used_by_rows(self.row_size()) as u64)
            .sum()
    }

    #[cfg(test)]
    fn reconstruct_bytes_used_by_rows(&self) -> u64 {
        self.pages()
            .iter_present_pages()
            .map(|page| unsafe {
                // Safety: `page` is in `self`, and was constructed using `self.innser.row_layout` and `self.inner.visitor_prog`,
                // so the three are mutually consistent.
                page.reconstruct_bytes_used_by_rows(self.inner.row_layout.size(), &self.inner.visitor_prog)
            } as u64)
            .sum()
    }

    /// Returns the number of indices in this table.
    pub fn num_indices(&self) -> usize {
        self.indexes.len()
    }

    /// Returns the number of rows (or [`RowPointer`]s, more accurately)
    /// stored in indexes by this table.
    ///
    /// This method runs in constant time.
    pub fn num_rows_in_indexes(&self) -> u64 {
        // Assume that each index contains all rows in the table.
        self.num_rows() * self.indexes.len() as u64
    }

    /// Returns the number of bytes used by keys stored in indexes by this table.
    ///
    /// This method scales in runtime with the number of indexes in the table,
    /// but not with the number of pages or rows.
    ///
    /// Key size is measured using a metric called "key size" or "data size,"
    /// which is intended to capture the number of live user-supplied bytes,
    /// not including representational overhead.
    /// This is distinct from the BFLATN size measured by [`Self::bytes_used_by_rows`].
    /// See the trait [`crate::btree_index::KeySize`] for specifics on the metric measured.
    pub fn bytes_used_by_index_keys(&self) -> u64 {
        self.indexes.values().map(|idx| idx.num_key_bytes()).sum()
    }

    /// Whether changes can be applied directly without constructing a commit plan.
    /// Fixed layouts have no external blobs that could fault or need allocation.
    /// Page storage also checks residency, the memory limit, and page-index capacity.
    /// Variable layouts retain preparation so blob failures occur before row mutations.
    pub fn can_commit_resident(&self, insert_count: u64) -> bool {
        self.inner.row_layout.layout().fixed && self.inner.pages.can_commit_resident(insert_count)
    }

    pub fn prepare_commit(
        &self,
        blobs: &BlobSet,
        deletes: impl IntoIterator<Item = RowPointer>,
        inserts: impl IntoIterator<Item = Result<PreparedInsert, TableError>>,
    ) -> Result<PreparedCommit, TableError> {
        self.prepare_commit_with_blob_refs(blobs, deletes, inserts, None)
    }

    /// Prepare row changes and collect deleted blob references for a policy change.
    /// The deletion pass already loads these rows and their blobs.
    pub fn prepare_commit_with_blob_refs(
        &self,
        blobs: &BlobSet,
        deletes: impl IntoIterator<Item = RowPointer>,
        inserts: impl IntoIterator<Item = Result<PreparedInsert, TableError>>,
        mut deleted_refs: Option<&mut Vec<BlobHash>>,
    ) -> Result<PreparedCommit, TableError> {
        let deletes: Vec<_> = deletes.into_iter().collect();
        let mut pinned_blobs = Vec::new();
        for &ptr in &deletes {
            // Constructing the row reference faults all of its blobs. Transfer
            // clones of those handles to the prepared commit so apply cannot
            // encounter a blob fault.
            let row = unsafe { self.get_row_ref_unchecked(blobs, ptr) }?;
            if let Some(refs) = &mut deleted_refs {
                row.for_each_blob_ref(|hash| refs.push(hash));
            }
            pinned_blobs.extend(row.blobs.iter().map(|(_, handle)| handle.clone()));
        }

        let mut prepared =
            self.inner
                .pages
                .prepare_commit(self.row_size(), &self.inner.visitor_prog, deletes, inserts)?;
        prepared.pin_blobs(pinned_blobs);

        Ok(prepared)
    }

    /// Prepare a row for insertion into this table during commit.
    ///
    /// This table must stay unchanged until commit preparation consumes the insert,
    /// since it records pages needed for duplicate checks.
    pub fn prepare_insert(&self, row: RowRef<'_>) -> PreparedInsert {
        assert_eq!(self.row_layout(), row.row_layout());

        // Use the source RowRef's hash; hashing its ProductValue can differ.
        // Comparisons need candidate pages, but not their external blob contents.
        let extra_pages_to_pin =
            if !self.schema.is_event && !self.inner.pages.is_resident() && self.pointer_map.is_some() {
                self.pointers_for(row.row_hash())
                    .iter()
                    .map(|ptr| ptr.page_index())
                    .collect()
            } else {
                SmallVec::new()
            };
        let inner = if !self.schema.is_event
            && self.inner.row_layout.layout().fixed
            && let Some(source_page) = &row.page
        {
            PreparedInsertInner::CopyFixed {
                source_page: source_page.clone(),
                source_offset: row.pointer().page_offset(),
            }
        } else {
            // Resident pages are borrowed, so prepared commits own the row value.
            // Unlimited fixed-row resident commits bypass preparation entirely.
            PreparedInsertInner::Product(row.to_product_value())
        };
        let required_var_len_granules = match &inner {
            PreparedInsertInner::Product(row) if !self.inner.row_layout.layout().fixed => {
                u32::try_from(required_var_len_granules_for_row(row)).expect("a stored row's granules fit in u32")
            }
            _ => 0,
        };
        PreparedInsert {
            inner,
            required_var_len_granules,
            extra_pages_to_pin,
        }
    }

    pub fn trim(&self) -> Result<u64, EvictionError> {
        self.inner.trim()
    }
}

/// A reference to a single row within a table.
///
/// # Safety
///
/// Having a `r: RowRef` is a proof that [`r.pointer()`](RowRef::pointer) refers to a valid row.
/// This makes constructing a `RowRef`, i.e., `RowRef::new`, an `unsafe` operation.
#[derive(Clone)]
pub struct RowRef<'a> {
    /// The table that has the row at `self.pointer`.
    table: &'a TableInner,
    /// The pointer to the row in `self.table`.
    pointer: RowPointer,
    /// Resident pages are protected by the table borrow; tiered pages retain a pin.
    page: Option<PageHandle>,
    /// Pins external blobs; fixed-layout rows keep an empty read set.
    blobs: BlobReadSet,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(mem::size_of::<RowRef<'_>>() == 32);

impl fmt::Debug for RowRef<'_> {
    fn fmt(&self, fmt: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt.debug_struct("RowRef")
            .field("pointer", &self.pointer)
            .field("value", &self.to_product_value())
            .finish_non_exhaustive()
    }
}

impl<'a> RowRef<'a> {
    /// Construct a `RowRef` to the row at `pointer` within `table`.
    ///
    /// # Safety
    ///
    /// `pointer` must refer to a row within `table`
    /// which was previously inserted and has not been deleted since.
    ///
    /// This means:
    /// - The `PageIndex` of `pointer` must be in-bounds for `table.pages`.
    /// - The `PageOffset` of `pointer` must be properly aligned for the row type of `table`,
    ///   and must refer to a valid, live row in that page.
    /// - The `SquashedOffset` of `pointer` must match `table.squashed_offset`.
    ///
    /// Showing that `pointer` was the result of a call to `table.insert`
    /// and has not been passed to `table.delete`
    /// is sufficient to demonstrate all of these properties.
    #[inline]
    unsafe fn new(
        table: &'a TableInner,
        blobs: &BlobSet,
        _squashed_offset: SquashedOffset,
        pointer: RowPointer,
        page: PageRef<'a>,
    ) -> Result<Self, BlobError> {
        debug_assert_eq!(_squashed_offset, pointer.squashed_offset());
        debug_assert!(page
            .read()
            .has_row_offset(table.row_layout.size(), pointer.page_offset()));

        let blobs = if table.row_layout.layout().fixed {
            BlobReadSet::empty()
        } else {
            page.with_page(|page| {
                BlobReadSet::new(
                    &table.visitor_prog,
                    page,
                    blobs,
                    &table.row_layout,
                    pointer.page_offset(),
                )
            })?
        };

        let page = match page {
            PageRef::Resident(_) => None,
            PageRef::Tiered(handle) => Some(handle),
        };
        Ok(Self {
            table,
            pointer,
            page,
            blobs,
        })
    }

    /// Extract a `ProductValue` from the table.
    ///
    /// This is a potentially expensive operation,
    /// as it must walk the table's `ProductTypeLayout`
    /// and heap-allocate various substructures of the `ProductValue`.
    pub fn to_product_value(&self) -> ProductValue {
        let res = self
            .serialize(ValueSerializer)
            .unwrap_or_else(|x| match x {})
            .into_product();
        // SAFETY: the top layer of a row when serialized is always a product.
        unsafe { res.unwrap_unchecked() }
    }

    /// Check that the `idx`th column of the row type stored by `self` is compatible with `T`,
    /// and read the value of that column from `self`.
    #[inline]
    pub fn read_col<T: ReadColumn>(&self, col: impl Into<ColId>) -> Result<T, TypeError> {
        T::read_column(self, col.into().idx())
    }

    /// Serializes the `cols` of `self` using `ser`.
    ///
    /// # Safety
    ///
    /// Any `col` in `cols` is in-bounds of `self`'s layout.
    pub unsafe fn serialize_columns_unchecked<S: Serializer>(&self, cols: &ColList, ser: S) -> Result<S::Ok, S::Error> {
        let table = self.table;
        let (page, offset) = self.page_and_offset();
        // SAFETY:
        // - We have a `RowRef`, so `ptr` points to a valid row in this table
        // so safety requirements 1-3 flow from that.
        // - Caller promised that any `col` in `cols` is in-bounds of `self`'s layout.
        page.with_page(|page| unsafe {
            serialize_columns_from_page(ser, page, &self.blobs, offset, &table.row_layout, cols)
        })
    }

    /// Construct a projection of the row at `self` by extracting the `cols`.
    ///
    /// If `cols` contains zero or more than one column, the values of the projected columns are wrapped in a [`ProductValue`].
    /// If `cols` is a single column, the value of that column is returned without wrapping in a `ProductValue`.
    ///
    /// # Safety
    ///
    /// - `cols` must not specify any column which is out-of-bounds for the row `self´.
    pub unsafe fn project_unchecked(&self, cols: &ColList) -> AlgebraicValue {
        let col_layouts = self.row_layout().product().elements;

        if let Some(head) = cols.as_singleton() {
            let head = head.idx();
            // SAFETY: caller promised that `head` is in-bounds of `col_layouts`.
            let col_layout = unsafe { col_layouts.get_unchecked(head) };
            // SAFETY:
            // - `col_layout` was just derived from the row layout.
            // - `AlgebraicValue` is compatible with any  `col_layout`.
            // - `self` is a valid row and offsetting to `col_layout` is valid.
            return unsafe { AlgebraicValue::unchecked_read_column(self, col_layout) };
        }
        let mut elements = Vec::with_capacity(cols.len() as usize);
        for col in cols.iter() {
            let col = col.idx();
            // SAFETY: caller promised that any `col` is in-bounds of `col_layouts`.
            let col_layout = unsafe { col_layouts.get_unchecked(col) };
            // SAFETY:
            // - `col_layout` was just derived from the row layout.
            // - `AlgebraicValue` is compatible with any  `col_layout`.
            // - `self` is a valid row and offsetting to `col_layout` is valid.
            elements.push(unsafe { AlgebraicValue::unchecked_read_column(self, col_layout) });
        }
        AlgebraicValue::product(elements)
    }

    /// Construct a projection of the row at `self` by extracting the `cols`.
    ///
    /// Returns an error if `cols` specifies an index which is out-of-bounds for the row at `self`.
    ///
    /// If `cols` contains zero or more than one column, the values of the projected columns are wrapped in a [`ProductValue`].
    /// If `cols` is a single column, the value of that column is returned without wrapping in a `ProductValue`.
    /// If you want to wrap single elements in a [`ProductValue`], see [`Self::project_product`].
    #[inline]
    pub fn project(&self, cols: &ColList) -> Result<AlgebraicValue, InvalidFieldError> {
        if let Some(head) = cols.as_singleton() {
            return self.read_col(head).map_err(|_| head.into());
        }
        let mut elements = Vec::with_capacity(cols.len() as usize);
        for col in cols.iter() {
            let col_val = self.read_col(col).map_err(|err| match err {
                TypeError::WrongType { .. } => {
                    unreachable!("AlgebraicValue::read_column never returns a `TypeError::WrongType`")
                }
                TypeError::IndexOutOfBounds { .. } => col,
            })?;
            elements.push(col_val);
        }
        Ok(AlgebraicValue::product(elements))
    }

    /// Construct a projection of the row at `self` by extracting the `cols`.
    ///
    /// Returns an error if `cols` specifies an index which is out-of-bounds for the row at `self`.
    ///
    /// This method always returns a [`ProductValue`], even when projecting a single element.
    /// If you don't want to wrap single elements in a [`ProductValue`], see [`Self::project`].
    pub fn project_product(&self, cols: &ColList) -> Result<ProductValue, InvalidFieldError> {
        let mut elements = Vec::with_capacity(cols.len() as usize);
        for col in cols.iter() {
            let col_val = self.read_col(col).map_err(|err| match err {
                TypeError::WrongType { .. } => {
                    unreachable!("AlgebraicValue::read_column never returns a `TypeError::WrongType`")
                }
                TypeError::IndexOutOfBounds { .. } => col,
            })?;
            elements.push(col_val);
        }
        Ok(ProductValue::from(elements))
    }

    /// Returns the raw row pointer for this row reference.
    pub fn pointer(&self) -> RowPointer {
        self.pointer
    }

    pub(crate) fn blob_store(&self) -> &BlobReadSet {
        &self.blobs
    }

    /// Visit each blob reference without loading the blob's contents. Two
    /// fields pointing to the same blob are visited twice: each owns a
    /// reference.
    pub fn for_each_blob_ref(&self, mut visit: impl FnMut(BlobHash)) {
        if self.table.row_layout.layout().fixed {
            return;
        }

        let (page, offset) = self.page_and_offset();
        page.with_page(|page| {
            let data = page.get_row_data(offset, self.table.row_layout.size());
            // SAFETY: A RowRef identifies a live row using this table's layout.
            for var_len in
                unsafe { self.table.visitor_prog.visit_var_len(data) }.filter(|var_len| var_len.is_large_blob())
            {
                // SAFETY: A live blob reference contains a hash granule.
                let granule = unsafe { page.iter_var_len_object(var_len.first_granule) }
                    .next()
                    .expect("large blob has a hash granule");
                visit(granule.blob_hash());
            }
        });
    }

    /// Return the layout of the row.
    ///
    /// All rows within the same table will have the same layout.
    pub fn row_layout(&self) -> &RowTypeLayout {
        &self.table.row_layout
    }

    /// Returns the page the row is in and the offset of the row within that page.
    #[inline]
    pub fn page_and_offset(&self) -> (PageBorrow<'_>, PageOffset) {
        let page = match &self.page {
            Some(handle) => PageBorrow::Tiered(handle),
            None => PageBorrow::Resident(self.table.pages.resident_page(self.pointer.page_index())),
        };
        (page, self.pointer.page_offset())
    }

    /// Runs `f` with the bytes for the fixed portion of this row.
    pub(crate) fn with_row_data<T>(&self, f: impl FnOnce(&Bytes) -> T) -> T {
        let (page, offset) = self.page_and_offset();
        page.with_page(|page| f(page.get_row_data(offset, self.table.row_layout.size())))
    }

    /// Returns the row hash for `ptr`.
    pub fn row_hash(&self) -> RowHash {
        RowHash(RowHash::hasher_builder().hash_one(self))
    }

    /// Returns the static layout for this row reference, if any.
    pub fn static_layout(&self) -> Option<&StaticLayout> {
        self.table.static_layout.as_ref().map(|(s, _)| s)
    }

    /// Encode the row referred to by `self` into a `Vec<u8>` using BSATN and then deserialize it.
    pub fn read_via_bsatn<T>(&self, scratch: &mut Vec<u8>) -> Result<T, ReadViaBsatnError>
    where
        T: DeserializeOwned,
    {
        self.to_bsatn_extend(scratch)?;
        Ok(bsatn::from_slice::<T>(scratch)?)
    }

    pub fn into_page(self) -> PageRef<'a> {
        match self.page {
            Some(handle) => PageRef::Tiered(handle),
            None => PageRef::Resident(self.table.pages.resident_page(self.pointer.page_index())),
        }
    }

    pub fn into_pinned_row(self) -> PinnedRow {
        PinnedRow::new(self.pointer, self.page, self.blobs)
    }
}

impl Serialize for RowRef<'_> {
    fn serialize<S: Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
        let table = self.table;
        let (page, offset) = self.page_and_offset();
        // SAFETY: We have a `RowRef`, so `ptr` points to a valid row in this table
        // so safety requirements 1-3 flow from that.
        page.with_page(|page| unsafe { serialize_row_from_page(ser, page, &self.blobs, offset, &table.row_layout) })
    }
}

impl ToBsatn for RowRef<'_> {
    /// BSATN-encode the row referred to by `self` into a freshly-allocated `Vec<u8>`.
    ///
    /// This method will use a [`StaticLayout`] if one is available,
    /// and may therefore be faster than calling [`bsatn::to_vec`].
    fn to_bsatn_vec(&self) -> Result<Vec<u8>, BsatnError> {
        if let Some(static_layout) = self.static_layout() {
            // Use fast path, by first fetching the row data and then using the static layout.
            self.with_row_data(|row| {
                // SAFETY:
                // - Existence of a `RowRef` treated as proof
                //   of row's validity and type information's correctness.
                Ok(unsafe { static_layout.serialize_row_into_vec(row) })
            })
        } else {
            bsatn::to_vec(self)
        }
    }

    /// BSATN-encode the row referred to by `self` into `buf`,
    /// pushing `self`'s bytes onto the end of `buf`, similar to [`Vec::extend`].
    ///
    /// This method will use a [`StaticLayout`] if one is available,
    /// and may therefore be faster than calling [`bsatn::to_writer`].
    fn to_bsatn_extend(&self, buf: &mut (impl BufWriter + BufReservedFill)) -> Result<(), BsatnError> {
        if let Some(static_layout) = self.static_layout() {
            // Use fast path, by first fetching the row data and then using the static layout.
            self.with_row_data(|row| {
                // SAFETY:
                // - Existence of a `RowRef` treated as proof
                //   of row's validity and type information's correctness.
                unsafe {
                    static_layout.serialize_row_extend(buf, row);
                }
            });
            Ok(())
        } else {
            // Use the slower, but more general, `bsatn_from` serializer to write the row.
            bsatn::to_writer(buf, self)
        }
    }

    fn static_bsatn_size(&self) -> Option<u16> {
        self.static_layout().map(|sl| sl.bsatn_length)
    }
}

impl Eq for RowRef<'_> {}
impl PartialEq for RowRef<'_> {
    fn eq(&self, other: &Self) -> bool {
        // Ensure that the layouts are the same
        // so that we can use `eq_row_in_page`.
        // To do this, we first try address equality on the layouts.
        // This should succeed when the rows originate from the same table.
        // Otherwise, actually compare the layouts, which is expensive, but unlikely to happen.
        let a_ty = self.row_layout();
        let b_ty = other.row_layout();
        if !(ptr::eq(a_ty, b_ty) || a_ty == b_ty) {
            return false;
        }
        let (page_a, offset_a) = self.page_and_offset();
        let (page_b, offset_b) = other.page_and_offset();
        let static_layout = self.static_layout();
        // SAFETY: `offset_a/b` are valid rows in `page_a/b` typed at `a_ty`
        // and `static_bsatn_layout` is derived from `a_ty`.
        page_a.with_page(|a| {
            page_b.with_page(|b| unsafe { eq_row_in_page(a, b, offset_a, offset_b, a_ty, static_layout) })
        })
    }
}

impl PartialEq<ProductValue> for RowRef<'_> {
    fn eq(&self, rhs: &ProductValue) -> bool {
        let ty = self.row_layout();
        let (page, offset) = self.page_and_offset();
        // SAFETY: By having `RowRef`,
        // we know that `offset` is a valid offset for a row in `page` typed at `ty`.
        page.with_page(|page| unsafe { eq_row_in_page_to_pv(&self.blobs, page, offset, rhs, ty) })
    }
}

impl Hash for RowRef<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let (page, offset) = self.page_and_offset();
        let ty = &self.table.row_layout;
        // SAFETY: A `RowRef` is a proof that `self.pointer` refers to a live fixed row in `self.table`, so:
        // 1. `offset` points at a row in `page` lasting `ty.size()` bytes.
        // 2. the row is valid for `ty`.
        // 3. for any `vlr: VarLenRef` stored in the row,
        //    `vlr.first_offset` is either `NULL` or points to a valid granule in `page`.
        page.with_page(|page| unsafe { hash_row_in_page(state, page, &self.blobs, offset, ty) });
    }
}

/// An owned reference to a single row, similar to [RowRef].
///
/// A [PinnedRow] doesn't borrow from its [Table], but contains a [PageHandle]
/// that pins the rows page, as well as the row's [BlobReadSet].
///
/// Users must ensure that the corresponding table is live, and that a pinned
/// row is only used within the context of the table it came from.
#[derive(Clone)]
pub struct PinnedRow {
    pointer: RowPointer,
    page: Option<PageHandle>,
    // TODO(disk-tables): We don't always need the blobs pinned, e.g. if the
    // only operation is to delete the row. We can't make a valid row ref
    // without the blob read set, though.
    blobs: BlobReadSet,
}

impl PinnedRow {
    pub const fn new(pointer: RowPointer, page: Option<PageHandle>, blobs: BlobReadSet) -> Self {
        Self { pointer, page, blobs }
    }

    pub fn pointer(&self) -> RowPointer {
        self.pointer
    }

    pub fn page(&self) -> &Option<PageHandle> {
        &self.page
    }

    pub fn blobs(&self) -> &BlobReadSet {
        &self.blobs
    }
}

/// An iterator over all the rows, yielded as [`RowRef`]s, in a table.
pub struct TableScanIter<'table> {
    /// The current page we're yielding rows from.
    /// When `None`, the iterator will attempt to advance to the next page, if any.
    current_page: Option<CurrentPage<'table>>,
    /// The current page index we visiting.
    current_page_idx: PageIndex,

    /// The table the iterator is yielding rows from.
    pub(crate) table: &'table Table,
    /// The [`BlobSet`] that row references may refer into.
    pub(crate) blobs: &'table BlobSet,
}

enum CurrentPage<'a> {
    // A table borrow keeps resident pages stable, so iterate their row bitmap directly
    // instead of collecting offsets and cloning a page handle for every row.
    Resident {
        page: &'a Page,
        rows: crate::page::FixedLenRowsIter<'a>,
    },
    // Own the offsets so the read guard can be released between rows; the handle
    // still pins the page against eviction.
    Tiered {
        handle: PageHandle,
        rows: std::vec::IntoIter<PageOffset>,
    },
}

impl<'a> CurrentPage<'a> {
    fn new(page: PageRef<'a>, row_size: Size) -> Self {
        match page {
            PageRef::Resident(page) => Self::Resident {
                page,
                rows: page.iter_fixed_len(row_size),
            },
            PageRef::Tiered(handle) => {
                let rows = handle.read().iter_fixed_len(row_size).collect::<Vec<_>>().into_iter();
                Self::Tiered { handle, rows }
            }
        }
    }
}

impl<'a> Iterator for CurrentPage<'a> {
    type Item = (PageRef<'a>, PageOffset);
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Resident { page, rows } => rows.next().map(|offset| (PageRef::Resident(page), offset)),
            Self::Tiered { handle, rows } => rows.next().map(|offset| (PageRef::Tiered(handle.clone()), offset)),
        }
    }
}

impl<'a> Iterator for TableScanIter<'a> {
    type Item = Result<RowRef<'a>, TableError>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        // This could have been written using `.flat_map`,
        // but we don't have `type Foo = impl Iterator<...>;` on stable yet.
        loop {
            match &mut self.current_page {
                // We're currently visiting a page,
                Some(iter_fixed_len) => {
                    if let Some((page_handle, page_offset)) = iter_fixed_len.next() {
                        // There's still at least one row in that page to visit,
                        // return a ref to that row.
                        let ptr =
                            RowPointer::new(false, self.current_page_idx, page_offset, self.table.squashed_offset);

                        // SAFETY: `offset` came from the `iter_fixed_len`, so it must point to a valid row.
                        let row_ref = unsafe {
                            RowRef::new(
                                &self.table.inner,
                                self.blobs,
                                self.table.squashed_offset,
                                ptr,
                                page_handle,
                            )
                        };
                        return Some(row_ref.map_err(Into::into));
                    } else {
                        // We've finished visiting that page, so set `current_page` to `None`,
                        // increment `self.current_page_idx` to the index of the next page,
                        // and go to the `None` case (1) in the match.
                        self.current_page = None;
                        self.current_page_idx.0 += 1;
                    }
                }

                // (1) If we aren't currently visiting a page,
                // the `else` case in the `Some` match arm
                // already incremented `self.current_page_idx`,
                // or we're just beginning and so it was initialized as 0.
                None => {
                    // Search for another page to yield from until we run past `self.pages.len`.
                    // If there's another page, set `self.current_page` to it,
                    // and go to the `Some` case in the match.

                    'find_next_page: loop {
                        if self.current_page_idx.idx() >= self.table.pages().num_pages() {
                            // We're past the end of the pages.
                            return None;
                        }
                        match self.table.pages().get_page(self.current_page_idx) {
                            Ok(Some(next_page)) => {
                                self.current_page = Some(CurrentPage::new(next_page, self.table.row_size()));

                                break 'find_next_page;
                            }
                            Ok(None) => {
                                // The next page slot is not occupied by a page,
                                // so continue past it to the next page slot.
                                self.current_page_idx.0 += 1;
                            }
                            Err(e) => return Some(Err(e.into())),
                        }
                    }
                }
            }
        }
    }
}

/// A combined table and index,
/// allowing direct extraction of a [`IndexScanIter`].
#[derive(Copy, Clone)]
pub struct TableAndIndex<'a> {
    table: &'a Table,
    blobs: &'a BlobSet,
    index: &'a TableIndex,
}

impl<'a> TableAndIndex<'a> {
    pub fn table(&self) -> &'a Table {
        self.table
    }

    pub fn index(&self) -> &'a TableIndex {
        self.index
    }

    /// Wraps `ptr` in a [`RowRef`].
    ///
    /// # Safety
    ///
    /// The `self.table().is_row_present(ptr)` must hold.
    pub unsafe fn combine_with_ptr(&self, ptr: RowPointer) -> Result<RowRef<'a>, TableError> {
        // SAFETY: forward caller requirement.
        unsafe { self.table.get_row_ref_unchecked(self.blobs, ptr) }
    }

    /// Returns an iterator yielding all rows in this index for `key`.
    ///
    /// Matching is defined by `Eq for AlgebraicValue`.
    pub fn seek_point(&self, key: &IndexKey<'_>) -> IndexScanPointIter<'a> {
        IndexScanPointIter {
            table: self.table,
            blobs: self.blobs,
            btree_index_iter: self.index.seek_point(key),
        }
    }

    /// Returns an iterator yielding all rows in this index that fall within `range`,
    /// if the index is compatible with range seeks.
    ///
    /// Matching is defined by `Ord for AlgebraicValue`.
    pub fn seek_range<'b>(
        &self,
        range: &impl RangeBounds<IndexKey<'b>>,
    ) -> Result<IndexScanRangeIter<'a>, IndexCannotSeekRange> {
        Ok(IndexScanRangeIter {
            table: self.table,
            blobs: self.blobs,
            btree_index_iter: self.index.seek_range(range)?,
        })
    }

    /// Returns an iterator yielding all rows in this index for `key`.
    ///
    /// Matching is defined by `Eq for AlgebraicValue`.
    pub fn seek_point_via_algebraic_value(&self, key: &AlgebraicValue) -> IndexScanPointIter<'a> {
        let key = self.index.key_from_algebraic_value(key);
        self.seek_point(&key)
    }

    /// Returns an iterator yielding all rows in this index that fall within `range`,
    /// if the index is compatible with range seeks.
    ///
    /// Matching is defined by `Ord for AlgebraicValue`.
    pub fn seek_range_via_algebraic_value(
        &self,
        range: &impl RangeBounds<AlgebraicValue>,
    ) -> Result<IndexScanRangeIter<'a>, IndexCannotSeekRange> {
        let start = range.start_bound().map(|v| self.index.key_from_algebraic_value(v));
        let end = range.end_bound().map(|v| self.index.key_from_algebraic_value(v));
        let btree_index_iter = self.index.seek_range(&(start, end))?;

        Ok(IndexScanRangeIter {
            table: self.table,
            blobs: self.blobs,
            btree_index_iter,
        })
    }
}

/// An iterator using a [`TableIndex`] to scan a `table`
/// for all the [`RowRef`]s matching the specified `key` in the indexed column(s).
///
/// Matching is defined by `Ord for AlgebraicValue`.
pub struct IndexScanPointIter<'a> {
    /// The table being scanned for rows.
    table: &'a Table,
    /// The blob store; passed on to the [`RowRef`]s in case they need it.
    blobs: &'a BlobSet,
    /// The iterator performing the index scan yielding row pointers.
    btree_index_iter: TableIndexPointIter<'a>,
}

impl<'a> IndexScanPointIter<'a> {
    /// Consume the iterator, returning the inner one.
    pub fn index(self) -> TableIndexPointIter<'a> {
        self.btree_index_iter
    }
}

impl<'a> Iterator for IndexScanPointIter<'a> {
    type Item = Result<RowRef<'a>, TableError>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.btree_index_iter.next().map(|ptr| {
            // SAFETY: `ptr` came from the index, which always holds pointers to valid rows for its table.
            unsafe { self.table.get_row_ref_unchecked(self.blobs, ptr) }
        })
    }
}

/// An iterator using a [`TableIndex`] to scan a `table`
/// for all the [`RowRef`]s matching the specified `range` in the indexed column(s).
///
/// Matching is defined by `Ord for AlgebraicValue`.
pub struct IndexScanRangeIter<'a> {
    /// The table being scanned for rows.
    table: &'a Table,
    /// The blob store; passed on to the [`RowRef`]s in case they need it.
    blobs: &'a BlobSet,
    /// The iterator performing the index scan yielding row pointers.
    btree_index_iter: TableIndexRangeIter<'a>,
}

impl<'a> Iterator for IndexScanRangeIter<'a> {
    type Item = Result<RowRef<'a>, TableError>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.btree_index_iter.next().map(|ptr| {
            // SAFETY: `ptr` came from the index, which always holds pointers to valid rows for its table.
            unsafe { self.table.get_row_ref_unchecked(self.blobs, ptr) }
        })
    }
}

#[derive(Error, Debug, PartialEq, Eq)]
#[error("Unique constraint violation '{}' in table '{}': column(s): '{:?}' value: {}", constraint_name, table_name, cols, value.to_satn())]
pub struct UniqueConstraintViolation {
    pub constraint_name: RawNamespacedIdentifier,
    pub table_name: TableName,
    pub cols: Vec<Identifier>,
    pub value: AlgebraicValue,
}

impl UniqueConstraintViolation {
    /// Returns a unique constraint violation error for the given `index`
    /// and the `value` that would have been duplicated.
    ///
    /// In this version, the [`IndexSchema`] is looked up in `schema` based on `index_id`.
    #[cold]
    fn build(schema: &TableSchema, index: &TableIndex, index_id: IndexId, value: AlgebraicValue) -> Self {
        let index_schema = schema.indexes.iter().find(|i| i.index_id == index_id).unwrap();
        Self::build_with_index_schema(schema, index, index_schema, value)
    }

    /// Returns a unique constraint violation error for the given `index`
    /// and the `value` that would have been duplicated.
    ///
    /// In this version, the `index_schema` is explicitly passed.
    #[cold]
    pub fn build_with_index_schema(
        schema: &TableSchema,
        index: &TableIndex,
        index_schema: &IndexSchema,
        value: AlgebraicValue,
    ) -> Self {
        // Fetch the table name.
        let table_name = schema.table_name.clone();

        // Fetch the names of the columns used in the index.
        let cols = schema
            .get_columns(index.indexed_columns())
            .map(|(_, cs)| cs.unwrap().col_name.clone())
            .collect();

        // Fetch the name of the index.
        let constraint_name = index_schema.index_name.clone();

        Self {
            constraint_name,
            table_name,
            cols,
            value,
        }
    }
}

// Private API:
impl Table {
    /// Returns a unique constraint violation error for the given `index`
    /// and the `row` that caused the violation.
    #[cold]
    pub fn build_error_unique(
        &self,
        index: &TableIndex,
        index_id: IndexId,
        row: &RowRef<'_>,
    ) -> UniqueConstraintViolation {
        let value = index.project_row(row);
        let schema = self.get_schema();
        UniqueConstraintViolation::build(schema, index, index_id, value)
    }

    /// Returns a new empty table using the particulars passed.
    #[allow(clippy::too_many_arguments)]
    fn new_raw(
        schema: Arc<TableSchema>,
        row_layout: RowTypeLayout,
        static_layout: Option<(StaticLayout, StaticBsatnValidator)>,
        visitor_prog: VarLenVisitorProgram,
        squashed_offset: SquashedOffset,
        pointer_map: Option<PointerMap>,
        page_manager: Arc<PageManager>,
        eviction_policy: EvictionPolicy,
    ) -> Self {
        let fixed_row_size = row_layout.size();
        Self {
            inner: TableInner {
                row_layout,
                static_layout,
                visitor_prog,
                pages: PageSet::new(page_manager, eviction_policy, fixed_row_size),
            },
            is_scheduler: schema.schedule.is_some(),
            is_outbox: schema.outbox.is_some(),
            schema,
            indexes: BTreeMap::new(),
            pointer_map,
            squashed_offset,
            row_count: 0,
            blob_store_bytes: BlobNumBytes::default(),
            eviction_policy,
            row_changes: 0,
            unmodified_index_runs: BTreeMap::new(),
            unmodified_pointer_map_run: None,
        }
    }

    /// Returns whether the row at `ptr` is present or not.
    // TODO: Remove all uses of this method,
    //       or more likely, gate them behind `debug_assert!`
    //       so they don't have semantic meaning.
    //
    //       Unlike the previous `locking_tx_datastore::Table`'s `RowId`,
    //       `RowPointer` is not content-addressed.
    //       This means it is possible to:
    //       - have a `RowPointer` A* to row A,
    //       - Delete row A,
    //       - Insert row B into the same storage as freed from A,
    //       - Test `is_row_present(A*)`, which falsely reports that row A is still present.
    //
    //       In the final interface, this method is superfluous anyways,
    //       as `RowPointer` is not part of our public interface.
    //       Instead, we will always discover a known-present `RowPointer`
    //       during a table scan or index seek.
    //       As such, our `delete` and `insert` methods can be `unsafe`
    //       and trust that the `RowPointer` is valid.
    fn is_row_present(&self, ptr: RowPointer) -> Result<bool, PageError> {
        self.inner.is_row_present(self.squashed_offset, ptr)
    }

    /// Returns the row size for a row in the table.
    pub fn row_size(&self) -> Size {
        self.row_layout().size()
    }

    /// Returns the layout for a row in the table.
    fn row_layout(&self) -> &RowTypeLayout {
        &self.inner.row_layout
    }

    /// Returns the pages storing the physical rows of this table.
    fn pages(&self) -> &PageSet {
        &self.inner.pages
    }

    /// Iterates over each [`Page`] in this table, ensuring that its hash is computed before yielding it.
    ///
    /// Used when capturing a snapshot.
    //
    // TODO(disk-tables): Avoid faulting in pages that are already on disk.
    pub fn iter_pages_with_hashes(
        &mut self,
    ) -> impl Iterator<Item = Result<Option<(blake3::Hash, PageRef<'_>)>, PageError>> {
        self.inner.pages.iter_pages_with_hashes()
    }

    /// Returns the number of pages storing the physical rows of this table.
    fn num_pages(&self) -> usize {
        self.inner.pages.num_present_pages()
    }

    /// Returns the [`StaticLayout`] for this table,
    pub(crate) fn static_layout(&self) -> Option<&StaticLayout> {
        self.inner.static_layout.as_ref().map(|(s, _)| s)
    }

    /// Rebuild the [`PointerMap`] by iterating over all the rows in `self` and inserting them.
    ///
    /// Called when restoring from a snapshot after installing the pages,
    /// but after computing the row count,
    /// since snapshots do not save the pointer map..
    fn rebuild_pointer_map(&mut self, blobs: &BlobSet) -> Result<PointerMap, TableError> {
        // TODO(perf): Pre-allocate `PointerMap.map` with capacity `self.row_count`.
        // Alternatively, do this at the same time as `compute_row_count`.
        self.scan_rows(blobs)
            .map(|row_ref| row_ref.map(|row_ref| (row_ref.row_hash(), row_ref.pointer())))
            .collect()
    }
}

/// An insert planned during [Table::prepare_commit].
///
/// If possible, a planned insert will copy the row from the transaction into
/// the committed state table without serialization roundtrips.
/// Otherwise, it stores the [ProductValue] and the row is inserted via the
/// normal insert path.
pub struct PreparedInsert {
    inner: PreparedInsertInner,
    pub(crate) required_var_len_granules: u32,
    /// Existing pages that apply may read for pointer-map comparisons.
    pub(crate) extra_pages_to_pin: SmallVec<[PageIndex; 1]>,
}

impl PreparedInsert {
    pub(crate) fn into_product_value(self, inserted: Option<&RowRef<'_>>) -> ProductValue {
        match self.inner {
            PreparedInsertInner::Product(pv) => pv,
            PreparedInsertInner::CopyFixed { .. } => inserted.unwrap().to_product_value(),
        }
    }
}

enum PreparedInsertInner {
    Product(ProductValue),
    CopyFixed {
        source_page: PageHandle,
        source_offset: PageOffset,
    },
}

/// Page and blob pins held until a cache-policy migration is applied.
///
/// Apply after row changes have finished and released their page handles. Keep
/// the commit's insertion blob handles alive: they protect any newly added blobs
/// that were not referenced by the table's committed rows during preparation.
pub struct PreparedEvictionPolicy {
    old_policy: EvictionPolicy,
    policy: EvictionPolicy,
    pins: Option<PreparedEvictionPolicyPins>,
    /// The refcount per blob, after inserts and deletes within the same
    /// transaction.
    blob_refs: BTreeMap<BlobHash, NonZeroU64>,
}

#[allow(unused)]
enum PreparedEvictionPolicyPins {
    Memory {
        pages: Vec<PageHandle>,
        blobs: Vec<BlobHandle>,
    },
    Disk {
        pages: Vec<DiskPinnedPageHandle>,
        blobs: Vec<DiskPinnedBlobHandle>,
    },
}

impl PreparedEvictionPolicy {
    /// Increment the reference count of blob `hash`.
    fn clone_ref(&mut self, hash: BlobHash) {
        self.blob_refs
            .entry(hash)
            .and_modify(|count| *count = count.checked_add(1).expect("blob reference count overflow"))
            .or_insert(NonZeroU64::MIN);
    }

    /// Decrement the reference count of blob `hash`.
    fn free_ref(&mut self, hash: BlobHash) {
        let btree_map::Entry::Occupied(mut entry) = self.blob_refs.entry(hash) else {
            panic!("deleted blob reference must belong to the table");
        };
        match NonZeroU64::new(entry.get().get() - 1) {
            Some(count) => {
                entry.insert(count);
            }
            None => {
                entry.remove();
            }
        }
    }

    /// Apply a prepared cache-policy change while holding the database write lock.
    /// Other users of the shared storage must not request eviction concurrently.
    pub fn apply(self, table: &mut Table, blobs: &BlobSet) {
        assert_eq!(table.eviction_policy, self.old_policy);
        if self.policy == self.old_policy {
            return;
        }
        // A policy change is applied after all row changes.
        // Update the pin counts now, while the pins held by the prepared
        // commit are still live.
        // Since we collected the ref counts during preparation, we don't need
        // to scan the table here (i.e. no page faults).
        for (hash, count) in self.blob_refs {
            let hash = hash.into();
            for _ in 0..count.get() {
                match self.policy {
                    EvictionPolicy::Never => blobs
                        .pin(hash)
                        .expect("preparation and insertion handles keep blobs resident"),
                    EvictionPolicy::Memory => blobs.pin_disk(hash),
                    EvictionPolicy::Disk => {}
                }

                match self.old_policy {
                    EvictionPolicy::Never => blobs.unpin(hash),
                    EvictionPolicy::Memory => blobs.unpin_disk(hash),
                    EvictionPolicy::Disk => {}
                }
            }
        }

        // The caller holds the database write lock, excluding other transactions
        // and trimming. Conversion performs no faults or allocations that request
        // eviction, so preparation pins can be released before unwrapping frames.
        // Keep disk preparation protection until permanent backing pins are installed.
        let disk_pins = self
            .pins
            .filter(|pins| matches!(pins, PreparedEvictionPolicyPins::Disk { .. }));
        table.inner.pages.apply_eviction_policy(self.policy);
        table.eviction_policy = self.policy;
        drop(disk_pins);
    }
}

/// Prepared release of a table's large-blob references.
///
/// Used to defer freeing blob references when a table is dropped.
///
/// Created by [Table::prepare_blob_release].
pub struct PreparedBlobRelease {
    /// All blob hashes referenced by the table, without deduplication.
    ///
    /// `apply` will decrement both usage and pin counts, so we need to ensure
    /// each blob is accounted for.
    blob_refs: Vec<BlobHash>,
    /// The eviction policy of the table. Needed for `free_ref` to decide
    /// whether the pin count needs to be decremented.
    eviction_policy: EvictionPolicy,
}

impl PreparedBlobRelease {
    pub fn apply(self, blobs: &BlobSet) {
        for hash in self.blob_refs {
            blobs
                .free_ref(hash.into(), self.eviction_policy)
                .expect("prepared reference belongs to a live row");
        }
    }
}

#[cfg(test)]
pub(crate) mod test {
    use super::*;
    use crate::indexes::PAGE_SIZE;
    use crate::page::tests::hash_unmodified_save_get;
    use crate::page_pool::PagePool;
    use crate::table_index::KeySize;
    use crate::tiered::{metrics::CacheTier, ByteBudget, ByteBudgetConfig, ResidentObjects, TieredStorage};
    use crate::var_len::VarLenGranule;
    use proptest::prelude::*;
    use proptest::test_runner::TestCaseResult;
    use spacetimedb_lib::db::raw_def::v9::{btree, RawModuleDefV9Builder};
    use spacetimedb_primitives::TableId;
    use spacetimedb_sats::bsatn::to_vec;
    use spacetimedb_sats::proptest::{generate_typed_row, generate_typed_row_vec, SIZE};
    use spacetimedb_sats::{product, AlgebraicType, ArrayValue};
    use spacetimedb_schema::def::{BTreeAlgorithm, ModuleDef};
    use spacetimedb_schema::schema::Schema as _;

    /// Create a `Table` from a `ProductType` without validation.
    pub(crate) fn table(ty: ProductType) -> Table {
        table_with_manager(PageManager::new_for_test().into(), ty)
    }

    pub(crate) fn table_with_manager(page_manager: Arc<PageManager>, ty: ProductType) -> Table {
        // Use a fast path here to avoid slowing down Miri in the proptests.
        // Does not perform validation.
        let schema = TableSchema::from_product_type(ty);
        Table::new(
            schema.into(),
            SquashedOffset::COMMITTED_STATE,
            page_manager,
            EvictionPolicy::Never,
        )
    }

    /// Returns a table of `(u64, u64)` rows with a non-unique B-tree index `IndexId(0)` on column 0,
    /// and so also a pointer map.
    fn table_with_index() -> (Table, BlobSet) {
        let ty = ProductType::from([AlgebraicType::U64, AlgebraicType::U64]);
        let mut table = table(ty.clone());
        let index = TableIndex::new(&ty, ColList::from(ColId(0)), IndexKind::BTree, false).unwrap();
        // SAFETY: The index was built for the table's row type.
        let pointer_map = unsafe { table.add_index(IndexId(0), index) };
        assert!(pointer_map.is_none(), "a non-unique index keeps the pointer map");
        (table, BlobSet::new_for_test())
    }

    #[test]
    fn row_changes_invalidate_unmodified_runs() {
        let (mut table, blobs) = table_with_index();
        let index = IndexId(0);
        let root = Some(IndexPageHash::hash_from_bytes(b"a run"));
        assert_eq!(table.unmodified_index_run(index), None);
        assert_eq!(table.unmodified_pointer_map_run(), None);

        let record = |table: &mut Table| {
            table.set_unmodified_index_run(index, root);
            table.set_unmodified_pointer_map_run(None);
            assert_eq!(table.unmodified_index_run(index), Some(root));
            assert_eq!(table.unmodified_pointer_map_run(), Some(None));
        };
        let assert_invalidated = |table: &Table| {
            assert_eq!(table.unmodified_index_run(index), None);
            assert_eq!(table.unmodified_pointer_map_run(), None);
        };

        record(&mut table);
        table.insert(&blobs, &product![1u64, 2u64]).unwrap();
        assert_invalidated(&table);

        record(&mut table);
        assert!(table.delete_equal_row(&blobs, &product![1u64, 2u64]).unwrap().is_some());
        assert_invalidated(&table);

        table.insert(&blobs, &product![3u64, 4u64]).unwrap();
        record(&mut table);
        assert_eq!(table.clear(&blobs).unwrap(), 1);
        assert_invalidated(&table);

        // Recording again after a change makes the runs valid again.
        record(&mut table);
    }

    #[test]
    fn replacing_an_index_forgets_its_run() {
        let (mut table, blobs) = table_with_index();
        let index = IndexId(0);
        table.set_unmodified_index_run(index, None);
        assert_eq!(table.unmodified_index_run(index), Some(None));

        table.delete_index(&blobs, index, None).unwrap().unwrap();
        let ty = ProductType::from([AlgebraicType::U64, AlgebraicType::U64]);
        let other = TableIndex::new(&ty, ColList::from(ColId(1)), IndexKind::BTree, false).unwrap();
        // SAFETY: The index was built for the table's row type.
        unsafe { table.add_index(index, other) };
        assert_eq!(table.unmodified_index_run(index), None);
    }

    #[test]
    fn pointer_map_entries_are_sorted() {
        let (mut table, blobs) = table_with_index();
        for i in 0..50u64 {
            table.insert(&blobs, &product![i, i * 7]).unwrap();
        }
        let entries = table.pointer_map_entries().unwrap();
        assert_eq!(entries.len(), 50);
        assert!(entries.is_sorted());
    }

    #[test]
    fn policy_blob_refs_apply_without_page_reads() {
        use std::sync::atomic::Ordering;

        // Both tightening and relaxing disk policy must apply without storage reads.
        for (old, new) in [
            (EvictionPolicy::Disk, EvictionPolicy::Memory),
            (EvictionPolicy::Memory, EvictionPolicy::Disk),
        ] {
            let (storage, fail_reads) = TieredStorage::with_failing_reads_for_test();
            let storage = Arc::new(storage);
            let resident = Arc::new(ResidentObjects::new(ByteBudget::unlimited()));
            let manager = Arc::new(PageManager::new(
                resident.clone(),
                PagePool::new_for_test(),
                storage.clone(),
            ));
            let blobs = BlobSet::new(resident, storage);
            let schema =
                TableSchema::from_product_type(ProductType::from([AlgebraicType::String, AlgebraicType::String]));
            let mut table = Table::new(schema.into(), SquashedOffset::COMMITTED_STATE, manager, old);
            let value = "x".repeat(2048);
            let row = product![value.clone(), value];
            drop(table.insert(&blobs, &row).unwrap());

            // Backing exists before preparation, so its guard need not retain RAM.
            table.inner.pages.evict(0).unwrap();
            let prepared = table.prepare_eviction_policy(&blobs, new).unwrap();
            table.inner.pages.evict(0).unwrap();
            fail_reads.store(true, Ordering::Relaxed);
            prepared.apply(&mut table, &blobs);
            fail_reads.store(false, Ordering::Relaxed);

            assert_eq!(table.scan_rows(&blobs).next().unwrap().unwrap().to_product_value(), row);
            table.prepare_blob_release().unwrap().apply(&blobs);
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn policy_blob_refs_match_final_rows(
            initial in proptest::collection::vec((any::<bool>(), any::<bool>(), any::<bool>()), 1..8),
            inserted in proptest::collection::vec((any::<bool>(), any::<bool>()), 0..8),
            old in 0usize..3,
            step in 1usize..3,
        ) {
            let policies = [EvictionPolicy::Never, EvictionPolicy::Memory, EvictionPolicy::Disk];
            let old_policy = policies[old];
            let new_policy = policies[(old + step) % policies.len()];
            let manager = Arc::new(PageManager::new_for_test());
            let blobs = BlobSet::new_for_test();
            let schema = Arc::new(TableSchema::from_product_type(ProductType::from([
                AlgebraicType::U64, AlgebraicType::String, AlgebraicType::String,
            ])));
            let mut table = Table::new(schema.clone(), SquashedOffset::COMMITTED_STATE, manager.clone(), old_policy);
            let mut source = Table::new(schema, SquashedOffset::TX_STATE, manager, EvictionPolicy::Never);
            let values = ["a".repeat(2048), "b".repeat(2048), "c".repeat(2048)];

            // Random references exercise sharing, duplicate fields, and complete removal.
            let mut deletes = Vec::new();
            for (id, &(remove, a, b)) in initial.iter().enumerate() {
                let row = product![id as u64, values[usize::from(a)].clone(), values[usize::from(b)].clone()];
                let (_, row) = table.insert(&blobs, &row).unwrap();
                if remove {
                    deletes.push(row.pointer());
                }
            }
            for (id, &(a, b)) in inserted.iter().enumerate() {
                let row = product![(id + initial.len()) as u64, values[usize::from(a)].clone(), values[usize::from(b) + 1].clone()];
                drop(source.insert(&blobs, &row).unwrap());
            }

            // Read hashes from source rows and the existing deletion preparation pass.
            let mut inserted_refs = Vec::new();
            let inserts = source.scan_rows(&blobs).map(|row| row.map(|row| {
                row.for_each_blob_ref(|hash| inserted_refs.push(hash));
                table.prepare_insert(row)
            }));
            let mut deleted_refs = Vec::new();
            let commit = table.prepare_commit_with_blob_refs(&blobs, deletes, inserts, Some(&mut deleted_refs)).unwrap();
            let prepared = table.prepare_eviction_policy_with_blob_refs(
                &blobs, new_policy, &deleted_refs, &inserted_refs,
            ).unwrap();
            commit.apply(&mut table, &blobs);

            // Compare the prepared multiset against an independent scan of the actual final rows.
            let mut actual = BTreeMap::<BlobHash, u64>::new();
            table.for_each_blob_ref(|hash| {
                *actual.entry(hash).or_default() += 1;

                Ok(())
            }).unwrap();
            let planned: BTreeMap<_, _> = prepared.blob_refs.iter()
                .map(|(hash, count)| (*hash, count.get())).collect();
            prop_assert_eq!(planned, actual);
            prepared.apply(&mut table, &blobs);

            // Releasing both tables checks that duplicate pin contributions balance.
            source.prepare_blob_release().unwrap().apply(&blobs);
            table.prepare_blob_release().unwrap().apply(&blobs);
            prop_assert_eq!(blobs.num_blobs(), 0);
        }
    }

    #[test]
    fn unique_violation_error() {
        let table_name = "UniqueIndexed";
        let index_name = "UniqueIndexed_unique_col_idx_btree";
        let mut builder = RawModuleDefV9Builder::new();
        builder
            .build_table_with_new_type(
                table_name,
                ProductType::from([("unique_col", AlgebraicType::I32), ("other_col", AlgebraicType::I32)]),
                true,
            )
            .with_unique_constraint(0)
            .with_index(btree(0), "accessor_name_doesnt_matter");

        let def: ModuleDef = builder.finish().try_into().expect("Failed to build schema");

        let schema = TableSchema::from_module_def(&def, def.table(table_name).unwrap(), (), TableId::SENTINEL);
        assert_eq!(schema.indexes.len(), 1);
        let index_schema = schema.indexes[0].clone();

        let mut table = Table::new(
            schema.into(),
            SquashedOffset::COMMITTED_STATE,
            PageManager::new_for_test().into(),
            EvictionPolicy::Never,
        );
        let blob_store = &mut BlobSet::new_for_test();
        let cols = ColList::new(0.into());
        let algo = BTreeAlgorithm { columns: cols.clone() }.into();

        let index = table.new_index(&algo, true).unwrap();
        // SAFETY: Index was derived from `table`.
        unsafe { table.insert_index(blob_store, index_schema.index_id, index) }
            .unwrap()
            .unwrap();

        // Reserve a page so that we can check the hash.
        let (_, row_ref) = table.insert(blob_store, &product![i32::MAX, i32::MAX]).unwrap();
        let pi = row_ref.pointer().page_index();
        let hash_pre_ins = table
            .inner
            .pages
            .with_page_mut(pi, table.row_size(), hash_unmodified_save_get)
            .unwrap();

        // Insert the row (0, 0).
        table
            .insert(blob_store, &product![0i32, 0i32])
            .expect("Initial insert failed");

        // Inserting cleared the hash.
        let hash_post_ins = table
            .inner
            .pages
            .with_page_mut(pi, table.row_size(), hash_unmodified_save_get)
            .unwrap();
        assert_ne!(hash_pre_ins, hash_post_ins);

        // Try to insert the row (0, 1), and assert that we get the expected error.
        match table.insert(blob_store, &product![0i32, 1i32]) {
            Ok(_) => panic!("Second insert with same unique value succeeded"),
            Err(InsertError::IndexError(UniqueConstraintViolation {
                constraint_name,
                table_name,
                cols,
                value,
            })) => {
                assert_eq!(&*constraint_name, index_name);
                assert_eq!(&*table_name, "UniqueIndexed");
                assert_eq!(cols.iter().map(|c| c.to_string()).collect::<Vec<_>>(), &["unique_col"]);
                assert_eq!(value, AlgebraicValue::I32(0));
            }
            Err(e) => panic!("Expected UniqueConstraintViolation but found {e:?}"),
        }

        // Second insert did clear the hash while we had a constraint violation,
        // as constraint checking is done after insertion and then rolled back.
        assert_eq!(
            table
                .inner
                .pages
                .get_page(pi)
                .expect("no page fault to occur")
                .expect("reserved page to be present")
                .read()
                .unmodified_hash(),
            None
        );
    }

    fn insert_retrieve_body(ty: impl Into<ProductType>, val: impl Into<ProductValue>) -> TestCaseResult {
        let val = val.into();
        let blob_store = BlobSet::new_for_test();
        let mut table = table(ty.into());
        let (hash, row) = table.insert(&blob_store, &val).unwrap();
        let hash = hash.unwrap();
        prop_assert_eq!(row.row_hash(), hash);
        let ptr = row.pointer();
        prop_assert_eq!(table.pointers_for(hash), &[ptr]);

        prop_assert_eq!(table.inner.pages.num_pages(), 1);
        prop_assert_eq!(
            table
                .inner
                .pages
                .get_page(PageIndex(0))
                .expect("no page fault to occur")
                .map(|page| page.read().num_rows()),
            Some(1)
        );

        let row_ref = table
            .get_row_ref(&blob_store, ptr)
            .expect("no page fault to occur")
            .expect("row to be present");
        prop_assert_eq!(row_ref.to_product_value(), val.clone());
        let bsatn_val = to_vec(&val).unwrap();
        prop_assert_eq!(&bsatn_val, &to_vec(&row_ref).unwrap());
        prop_assert_eq!(&bsatn_val, &row_ref.to_bsatn_vec().unwrap());

        prop_assert_eq!(
            &table
                .scan_rows(&blob_store)
                .map(|r| r.expect("no page fault to occur during scan").pointer())
                .collect::<Vec<_>>(),
            &[ptr]
        );

        Ok(())
    }

    #[test]
    fn repro_serialize_bsatn_empty_array() {
        let ty = AlgebraicType::array(AlgebraicType::U64);
        let arr = ArrayValue::from(Vec::<u64>::new().into_boxed_slice());
        insert_retrieve_body(ty, AlgebraicValue::from(arr)).unwrap();
    }

    #[test]
    fn repro_serialize_bsatn_debug_assert() {
        let ty = AlgebraicType::array(AlgebraicType::U64);
        let arr = ArrayValue::from((0..130u64).collect::<Box<_>>());
        insert_retrieve_body(ty, AlgebraicValue::from(arr)).unwrap();
    }

    fn reconstruct_index_num_key_bytes(table: &Table, blobs: &BlobSet, index_id: IndexId) -> u64 {
        let index = table.get_index_by_id(index_id).unwrap();

        index
            .iter()
            .map(|row_ptr| {
                let row_ref = table
                    .get_row_ref(blobs, row_ptr)
                    .expect("no page fault")
                    .expect("row to be present");
                index.project_row(&row_ref).key_size_in_bytes() as u64
            })
            .sum()
    }

    /// Given a row type `ty`, a set of rows of that type `vals`,
    /// and a set of columns within that type `indexed_columns`,
    /// populate a table with `vals`, add an index on the `indexed_columns`,
    /// and perform various assertions that the reported index size metrics are correct.
    fn test_index_size_reporting(
        ty: ProductType,
        vals: Vec<ProductValue>,
        indexed_columns: ColList,
        index_kind: IndexKind,
        is_unique: bool,
    ) -> Result<(), TestCaseError> {
        let blob_store = BlobSet::new_for_test();
        let mut table = table(ty.clone());

        for row in &vals {
            prop_assume!(table.insert(&blob_store, row).is_ok());
        }

        // We haven't added any indexes yet, so there should be 0 rows in indexes.
        prop_assert_eq!(table.num_rows_in_indexes(), 0);

        let index_id = IndexId::SENTINEL;

        let index = TableIndex::new(&ty, indexed_columns.clone(), index_kind, is_unique).unwrap();
        // Add an index on column 0.
        // Safety:
        // We're using `ty` as the row type for both `table` and the new index.
        let insert_result =
            unsafe { table.insert_index(&blob_store, index_id, index) }.expect("page fault while inserting index");
        prop_assume!(insert_result.is_ok());

        // We have one index, which should be fully populated,
        // so in total we should have the same number of rows in indexes as we have rows.
        prop_assert_eq!(table.num_rows_in_indexes(), table.num_rows());

        let index = table.get_index_by_id(index_id).unwrap();

        // One index, so table's reporting of bytes used should match that index's reporting.
        prop_assert_eq!(table.bytes_used_by_index_keys(), index.num_key_bytes());

        // Walk all the rows in the index, sum their key size,
        // and assert it matches the `index.num_key_bytes()`
        prop_assert_eq!(
            index.num_key_bytes(),
            reconstruct_index_num_key_bytes(&table, &blob_store, index_id)
        );

        // Walk all the rows we inserted, project them to the cols that will be their keys,
        // sum their key size,
        // and assert it matches the `index.num_key_bytes()`
        let key_size_in_pvs = vals
            .iter()
            .map(|row| crate::table_index::KeySize::key_size_in_bytes(&row.project(&indexed_columns).unwrap()) as u64)
            .sum::<u64>();
        prop_assert_eq!(index.num_key_bytes(), key_size_in_pvs);

        let index = TableIndex::new(&ty, indexed_columns, IndexKind::BTree, false).unwrap();
        // Add a duplicate of the same index, so we can check that all above quantities double.
        // Safety:
        // As above, we're using `ty` as the row type for both `table` and the new index.
        unsafe { table.insert_index(&blob_store, IndexId(1), index) }
            .expect("page fault while inserting index")
            .expect("already inserted this index, should not error");

        prop_assert_eq!(table.num_rows_in_indexes(), table.num_rows() * 2);
        prop_assert_eq!(table.bytes_used_by_index_keys(), key_size_in_pvs * 2);

        Ok(())
    }

    proptest! {
        #![proptest_config(ProptestConfig { max_shrink_iters: 0x10000000, ..Default::default() })]

        #[test]
        fn insert_retrieve((ty, val) in generate_typed_row()) {
            insert_retrieve_body(ty, val)?;
        }

        #[test]
        fn insert_delete_removed_from_pointer_map((ty, val) in generate_typed_row()) {
            let blob_store = BlobSet::new_for_test();
            let mut table = table(ty);
            let (hash, row) = table.insert(&blob_store, &val).unwrap();
            let hash = hash.unwrap();
            prop_assert_eq!(row.row_hash(), hash);
            let ptr = row.pointer();
            prop_assert_eq!(table.pointers_for(hash), &[ptr]);

            prop_assert_eq!(table.inner.pages.num_pages(), 1);
            prop_assert_eq!(table.inner.pages.get_page(PageIndex(0)).unwrap().map(|page| page.read().num_rows()), Some(1));
            prop_assert_eq!(&table.scan_rows(&blob_store).map(|r| r.unwrap().pointer()).collect::<Vec<_>>(), &[ptr]);
            prop_assert_eq!(table.row_count, 1);

            let hash_pre_del = table.inner.pages.with_page_mut(ptr.page_index(), table.row_size(), hash_unmodified_save_get).unwrap();

            table.delete(&blob_store, ptr, |_| ()).unwrap();

            // Deleting the only row frees the tiered page slot.
            prop_assert!(table.inner.pages.get_page(ptr.page_index()).unwrap().is_none());
            let _ = hash_pre_del;

            prop_assert_eq!(table.pointers_for(hash), &[]);

            prop_assert_eq!(table.inner.pages.num_pages(), 1);
            prop_assert!(table.inner.pages.get_page(PageIndex(0)).unwrap().is_none());
            prop_assert_eq!(table.row_count, 0);

            prop_assert!(&table.scan_rows(&blob_store).next().is_none());
        }

        #[test]
        fn insert_duplicate_set_semantic((ty, val) in generate_typed_row()) {
            let blob_store = BlobSet::new_for_test();
            let mut table = table(ty);

            let (hash, row) = table.insert(&blob_store, &val).unwrap();
            let hash = hash.unwrap();
            prop_assert_eq!(row.row_hash(), hash);
            let ptr = row.pointer();
            prop_assert_eq!(table.inner.pages.num_pages(), 1);
            prop_assert_eq!(table.pointers_for(hash), &[ptr]);
            prop_assert_eq!(table.row_count, 1);
            prop_assert_eq!(&table.scan_rows(&blob_store).map(|r| r.unwrap().pointer()).collect::<Vec<_>>(), &[ptr]);

            let blob_uses = blob_store.usage_counter();

            let hash_pre_ins = table.inner.pages.with_page_mut(ptr.page_index(), table.row_size(), hash_unmodified_save_get).unwrap();

            prop_assert!(table.insert(&blob_store, &val).is_err());

            // Hash was cleared and is different despite failure to insert.
            let hash_post_ins = table.inner.pages.with_page_mut(ptr.page_index(), table.row_size(), hash_unmodified_save_get).unwrap();
            assert_ne!(hash_pre_ins, hash_post_ins);

            prop_assert_eq!(table.row_count, 1);
            prop_assert_eq!(table.inner.pages.num_pages(), 1);
            prop_assert_eq!(table.pointers_for(hash), &[ptr]);

            let blob_uses_after = blob_store.usage_counter();

            prop_assert_eq!(blob_uses_after, blob_uses);
            prop_assert_eq!(table.inner.pages.get_page(PageIndex(0)).unwrap().map(|page| page.read().num_rows()), Some(1));
            prop_assert_eq!(&table.scan_rows(&blob_store).map(|r| r.unwrap().pointer()).collect::<Vec<_>>(), &[ptr]);
        }

        #[test]
        fn insert_bsatn_same_as_pv((ty, val) in generate_typed_row()) {
            let page_manager = Arc::new(PageManager::new_for_test());
            let bs_pv = BlobSet::new_for_test();
            let mut table_pv = table_with_manager(page_manager.clone(), ty.clone());
            let _res_pv = table_pv.insert(&bs_pv, &val);

            let mut bs_bsatn = BlobSet::new_for_test();
            let mut table_bsatn = table_with_manager(page_manager.clone(), ty);
            let _res_bsatn = insert_bsatn(&mut table_bsatn, &mut bs_bsatn, &val);

            //prop_assert_eq!(res_pv, res_bsatn);
            //prop_assert_eq!(bs_pv.entries(), bs_bsatn.entries());
            prop_assert_eq!(bs_pv.keys(), bs_bsatn.keys());
            //prop_assert_eq!(table_pv, table_bsatn);
        }

        #[test]
        fn row_size_reporting_matches_slow_implementations((ty, vals) in generate_typed_row_vec(0..SIZE, 128, 2048)) {
            let blob_store = BlobSet::new_for_test();
            let mut table = table(ty.clone());

            for row in &vals {
                prop_assume!(table.insert(&blob_store, row).is_ok());
            }

            prop_assert_eq!(table.bytes_used_by_rows(), table.reconstruct_bytes_used_by_rows());
            prop_assert_eq!(table.num_rows(), table.reconstruct_num_rows());
            prop_assert_eq!(table.num_rows(), vals.len() as u64);

            // TODO(testing): Determine if there's a meaningful way to test that the blob store reporting is correct.
            // I (pgoldman 2025-01-27) doubt it, as the test would be "visit every blob and sum their size,"
            // which is already what the actual implementation does.
        }

        /// Test that the recording of non-full pages and counts of var-len granules available
        /// by the page manager are correct after insertions and deletes.
        ///
        /// Tested here rather than in pages.rs because it's easier to test with typed rows than raw byte buffers.
        #[test]
        fn non_full_pages_consistent((ty, vals) in generate_typed_row_vec(0..SIZE, 128, 2048)) {
            let blob_store = BlobSet::new_for_test();
            let mut table = table(ty);
            let mut inserted_row_ptrs = Vec::new();

            table.inner.pages.assert_non_full_pages_consistent(table.row_size());

            // Insert 3 rows at a time, then delete the last 1.
            // This keeps the page usage growing towards fullness, but also includes some deletes.
            for rows in vals.chunks(3) {
                for row in rows {
                    let row_ptr = match table.insert(&blob_store, row) {
                        Ok((_, row_ref)) => row_ref.pointer(),
                        Err(InsertError::Duplicate(_)) => continue,
                        Err(e) => return Err(TestCaseError::fail(format!("unexpected insert error: {e:?}"))),
                    };
                    inserted_row_ptrs.push(row_ptr);
                    table.inner.pages.assert_non_full_pages_consistent(table.row_size());
                }

                if let Some(row_ptr) = inserted_row_ptrs.pop() {
                    table.delete(&blob_store, row_ptr, |_| ()).unwrap();
                    table.inner.pages.assert_non_full_pages_consistent(table.row_size());
                }
            }
        }

        #[test]
        fn index_size_reporting_matches_slow_implementations_single_column(
            (ty, vals) in generate_typed_row_vec(1..SIZE, 128, 2048),
            index_kind: IndexKind,
            is_unique: bool
        ) {
            test_index_size_reporting(ty, vals, [0].into(), index_kind, is_unique)?;
        }

        #[test]
        fn index_size_reporting_matches_slow_implementations_two_column(
            (ty, vals) in generate_typed_row_vec(2..SIZE, 128, 2048),
            index_kind: IndexKind,
            is_unique: bool
        ) {
            test_index_size_reporting(ty, vals, [0, 1].into(), index_kind, is_unique)?
        }
    }

    fn insert_bsatn<'a>(
        table: &'a mut Table,
        blobs: &'a mut BlobSet,
        val: &ProductValue,
    ) -> Result<(Option<RowHash>, RowRef<'a>), InsertError> {
        let row = &to_vec(&val).unwrap();

        // Optimistically insert the `row` before checking any constraints
        // under the assumption that errors (unique constraint & set semantic violations) are rare.
        let (row_ref, blob_bytes) = table.insert_physically_bsatn(blobs, row)?;
        let row_pin = row_ref.into_pinned_row();

        // Confirm the insertion, checking any constraints, removing the physical row on error.
        // SAFETY: We just inserted `ptr`, so it must be present.
        let (hash, row_ptr) = unsafe { table.confirm_insertion::<true>(blobs, row_pin, blob_bytes) }?;
        // SAFETY: Per post-condition of `confirm_insertion`, `row_ptr` refers to a valid row.
        let row_ref = unsafe { table.get_row_ref_unchecked(blobs, row_ptr) }?;
        Ok((hash, row_ref))
    }

    // Compare `scan_rows` against a simpler implementation.
    #[test]
    fn table_scan_iter_eq_flatmap() {
        let blob_store = BlobSet::new_for_test();
        let mut table = table(AlgebraicType::U64.into());
        for v in 0..2u64.pow(14) {
            table.insert(&blob_store, &product![v]).unwrap();
        }

        let complex = table.scan_rows(&blob_store).map(|r| r.unwrap().pointer());
        let simple = table.inner.pages.iter_present_page_indexes().flat_map(|pi| {
            let page = table
                .inner
                .pages
                .get_page(pi)
                .expect("no page faults")
                .expect("page to be present");
            page.read()
                .iter_fixed_len(table.row_size())
                .map(move |po| RowPointer::new(false, pi, po, table.squashed_offset))
                .collect::<Vec<_>>()
        });
        assert!(complex.eq(simple));
    }

    /// Assert that we prefer inserting into lower-`PageIndex` pages when possible,
    /// and that `non_full_pages` is correctly updated even for pages with no var-len granules available.
    ///
    /// A previous incorrect implementation of [`Pages`]
    /// used only the available number of var-len granules to decide if a page was full,
    /// not considering that a page with zero var-len granules available could still have space for one or more rows,
    /// provided those rows were entirely fixed-len.
    /// This test demonstrates that we will insert an entirely fixed-len row into a non-full page with zero granules available.
    ///
    /// This test also demonstrates that, when searching for a page to insert into, we'll prefer the lowest-indexed page,
    /// assuming no other reason to prefer a different page.
    #[test]
    fn prefer_earlier_non_full_page() {
        let blob_store = BlobSet::new_for_test();
        let mut table = table(ProductType::from([AlgebraicType::I32]));

        let mut inserted_ptrs = Vec::new();
        let mut next_value = 0i32;
        while table.num_pages() < 2 {
            let (_, row_ref) = table.insert(&blob_store, &product![next_value]).unwrap();
            inserted_ptrs.push(row_ref.pointer());
            next_value += 1;
        }

        {
            let first_page = table
                .inner
                .pages
                .get_page(PageIndex(0))
                .expect("no page faults")
                .expect("page zero to be present after inserting many rows");
            let second_page = table
                .inner
                .pages
                .get_page(PageIndex(1))
                .expect("no page faults")
                .expect("page one to be present after inserting many rows");

            let first_page = first_page.read();
            let second_page = second_page.read();
            assert!(first_page.is_full(table.row_size()));
            assert_eq!(first_page.available_var_len_granules(), 0);
            assert!(!second_page.is_full(table.row_size()));
            assert!(second_page.available_var_len_granules() > 0);
        }

        let first_ptr = inserted_ptrs[0];
        table.delete(&blob_store, first_ptr, |_| ()).unwrap();

        {
            let first_page = table
                .inner
                .pages
                .get_page(PageIndex(0))
                .expect("no page faults")
                .expect("page zero to still be present after a delete that does not empty it");
            let first_page = first_page.read();
            assert!(!first_page.is_full(table.row_size()));
            assert_eq!(first_page.available_var_len_granules(), 0);
        }

        let (_, row_ref) = table.insert(&blob_store, &product![next_value]).unwrap();
        let new_ptr = row_ref.pointer();
        assert_eq!(new_ptr.page_index(), first_ptr.page_index());
        assert_eq!(new_ptr.page_offset(), first_ptr.page_offset());

        let first_page = table
            .inner
            .pages
            .get_page(PageIndex(0))
            .expect("no page faults")
            .expect("page zero to still be present after an insert");
        let first_page = first_page.read();
        assert!(first_page.is_full(table.row_size()));
        assert_eq!(first_page.available_var_len_granules(), 0);
    }

    #[test]
    #[should_panic]
    fn read_row_unaligned_page_offset_soundness() {
        // Insert a `u64` into a table.
        let pt = AlgebraicType::U64.into();
        let pv = product![42u64];
        let mut table = table(pt);
        let blob_store = &mut BlobSet::new_for_test();
        let (_, row_ref) = table.insert(blob_store, &pv).unwrap();

        // Manipulate the page offset to 1 instead of 0.
        // This now points into the "middle" of a row.
        let ptr = row_ref.pointer().with_page_offset(PageOffset(1));

        // We expect this to panic.
        // Miri should not have any issue with this call either.
        table
            .get_row_ref(&BlobSet::new_for_test(), ptr)
            .expect("no page faults")
            .unwrap()
            .to_product_value();
    }

    #[test]
    fn test_blob_store_bytes() {
        let page_manager = Arc::new(PageManager::new_for_test());
        let pt: ProductType = [AlgebraicType::String, AlgebraicType::I32].into();
        let blob_store = &mut BlobSet::new_for_test();
        let insert =
            |table: &mut Table, string, num| table.insert(blob_store, &product![string, num]).unwrap().1.pointer();
        let mut table1 = table_with_manager(page_manager.clone(), pt.clone());

        // Insert short string, `blob_store_bytes` should be 0.
        let short_str = std::str::from_utf8(&[98; 6]).unwrap();
        let short_row_ptr = insert(&mut table1, short_str, 0);
        assert_eq!(table1.blob_store_bytes.0, 0);

        // Insert long string, `blob_store_bytes` should be the length of the string.
        const BLOB_OBJ_LEN: BlobNumBytes = BlobNumBytes(VarLenGranule::OBJECT_SIZE_BLOB_THRESHOLD + 1);
        let long_str = std::str::from_utf8(&[98; BLOB_OBJ_LEN.0]).unwrap();
        let long_row_ptr = insert(&mut table1, long_str, 0);
        assert_eq!(table1.blob_store_bytes, BLOB_OBJ_LEN);

        // Insert previous long string in the same table,
        // `blob_store_bytes` should count the length twice,
        // even though `BlobSet` deduplicates it.
        let long_row_ptr2 = insert(&mut table1, long_str, 1);
        const BLOB_OBJ_LEN_2X: BlobNumBytes = BlobNumBytes(BLOB_OBJ_LEN.0 * 2);
        assert_eq!(table1.blob_store_bytes, BLOB_OBJ_LEN_2X);

        // Insert previous long string in a new table,
        // `blob_store_bytes` should show the length,
        // even though `BlobSet` deduplicates it.
        let mut table2 = table_with_manager(page_manager, pt);
        let _ = insert(&mut table2, long_str, 0);
        assert_eq!(table2.blob_store_bytes, BLOB_OBJ_LEN);

        // Delete `short_str` row. This should not affect the byte count.
        table1.delete(blob_store, short_row_ptr, |_| ()).unwrap();
        assert_eq!(table1.blob_store_bytes, BLOB_OBJ_LEN_2X);

        // Delete the first long string row. This gets us down to `BLOB_OBJ_LEN` (we had 2x before).
        table1.delete(blob_store, long_row_ptr, |_| ()).unwrap();
        assert_eq!(table1.blob_store_bytes, BLOB_OBJ_LEN);

        // Delete the first long string row. This gets us down to 0 (we've now deleted 2x).
        table1.delete(blob_store, long_row_ptr2, |_| ()).unwrap();
        assert_eq!(table1.blob_store_bytes, 0usize.into());
    }

    /// Assert that calling `get_row_ref` to get a row ref to a non-existent `RowPointer`
    /// does not panic.
    #[test]
    fn get_row_ref_no_panic() {
        let blob_store = &mut BlobSet::new_for_test();
        let table = table([AlgebraicType::String, AlgebraicType::I32].into());

        // This row pointer has an incorrect `SquashedOffset`, and so does not point into `table`.
        assert!(table
            .get_row_ref(
                blob_store,
                RowPointer::new(false, PageIndex(0), PageOffset(0), SquashedOffset::TX_STATE),
            )
            .expect("no page faults")
            .is_none());

        // This row pointer has the correct `SquashedOffset`, but points out-of-bounds within `table`.
        assert!(table
            .get_row_ref(
                blob_store,
                RowPointer::new(false, PageIndex(0), PageOffset(0), SquashedOffset::COMMITTED_STATE),
            )
            .expect("no page faults")
            .is_none());
    }

    #[test]
    fn table_iter_skips_absent_pages() {
        let blob_store = &mut BlobSet::new_for_test();
        let mut table = table([AlgebraicType::I32].into());

        let mut next_value = 0i32;
        let mut row_ptrs = vec![];
        loop {
            let (_, row_ref) = table.insert(blob_store, &product![next_value]).unwrap();
            next_value += 1;
            let pointer = row_ref.pointer();
            row_ptrs.push(pointer);
            if pointer.page_index() == PageIndex(1) {
                break;
            }
        }
        assert_eq!(table.pages().num_present_pages(), 2);

        let scanned_rows = table
            .scan_rows(blob_store)
            .map_ok(|row| row.read_col::<i32>(0).unwrap())
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let expected_contents = (0..next_value).collect::<Vec<_>>();
        assert_eq!(scanned_rows, expected_contents);

        // Delete all the rows from page 0 before freeing it, to avoid leaving stale entries in the pointer map.
        for ptr in row_ptrs.into_iter().take_while(|ptr| ptr.page_index() == PageIndex(0)) {
            table
                .delete(blob_store, ptr, |_| ())
                .expect("deleted row to have been present");
        }

        let scanned_rows = table
            .scan_rows(blob_store)
            .map_ok(|row| row.read_col::<i32>(0).unwrap())
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(scanned_rows.len(), 1);
        assert_eq!(scanned_rows[0], next_value - 1);
    }

    #[test]
    fn alloc_new_page_fills_hole() {
        let blob_store = &mut BlobSet::new_for_test();
        let mut table = table([AlgebraicType::I32].into());

        fn has_two_full_pages(table: &Table) -> bool {
            table.pages().num_pages() >= 2
                && table
                    .pages()
                    .get_page(PageIndex(0))
                    .expect("no page faults")
                    .map(|page| page.read().is_full(table.row_size()))
                    .unwrap_or(false)
                && table
                    .pages()
                    .get_page(PageIndex(1))
                    .expect("no page faults")
                    .map(|page| page.read().is_full(table.row_size()))
                    .unwrap_or(false)
        }

        let mut next_value = 0i32;
        let mut row_ptrs = vec![];
        loop {
            let (_, row_ref) = table.insert(blob_store, &product![next_value]).unwrap();
            next_value += 1;
            row_ptrs.push(row_ref.pointer());
            if has_two_full_pages(&table) {
                break;
            }
        }

        // Delete all the rows from page 0 before freeing it, to avoid leaving stale entries in the pointer map.
        for ptr in row_ptrs.into_iter().take_while(|ptr| ptr.page_index() == PageIndex(0)) {
            table
                .delete(blob_store, ptr, |_| ())
                .expect("deleted row to have been present");
        }

        assert!(table.pages().get_page(PageIndex(0)).expect("no page faults").is_none());
        assert!(table
            .pages()
            .get_page(PageIndex(1))
            .expect("no page faults")
            .expect("full page to still be present")
            .read()
            .is_full(table.row_size()));

        assert_eq!(table.num_pages(), 1);
        assert_eq!(table.pages().num_pages(), 2);

        let (_, row_ref) = table.insert(blob_store, &product![next_value]).unwrap();
        let ptr = row_ref.pointer();
        assert_eq!(ptr.page_index(), PageIndex(0));

        assert_eq!(table.num_pages(), 2);
        assert_eq!(table.pages().num_pages(), 2);
        assert!(table.pages().get_page(PageIndex(0)).expect("no page faults").is_some());
    }

    #[test]
    fn pointer_map_rebuild_failure_prevents_index_deletion() {
        // Allow only one resident page so we can force rebuilding the pointer
        // map to fail while faulting this table's page back in.
        let budget = ByteBudget::new(ByteBudgetConfig {
            tier: CacheTier::Memory,
            low_water_bytes: 0,
            soft_limit_bytes: PAGE_SIZE as u64,
            hard_limit_bytes: PAGE_SIZE as u64,
        })
        .unwrap();
        let manager = Arc::new(PageManager::new(
            Arc::new(ResidentObjects::new(budget)),
            PagePool::new_for_test(),
            Arc::new(TieredStorage::new_for_test()),
        ));
        let schema = TableSchema::from_product_type(ProductType::from([AlgebraicType::U64]));
        let mut table = Table::new(
            schema.clone().into(),
            SquashedOffset::COMMITTED_STATE,
            manager.clone(),
            EvictionPolicy::Memory,
        );
        let blobs = BlobSet::new_for_test();
        let index_id = IndexId(1);
        let index = table
            .new_index(
                &BTreeAlgorithm {
                    columns: ColList::new(0.into()),
                }
                .into(),
                true,
            )
            .unwrap();
        // A unique index provides set semantics, so the table has no pointer
        // map. Deleting this index will need to build one from the stored rows.
        unsafe { table.insert_index(&blobs, index_id, index) }.unwrap().unwrap();
        table.insert(&blobs, &product![0_u64]).unwrap();
        table.inner.pages.evict(0).unwrap();

        // Occupy and pin the entire resident-page budget with another table.
        // The target table's evicted page therefore cannot be faulted in.
        let mut blocker = Table::new(schema.into(), SquashedOffset::TX_STATE, manager, EvictionPolicy::Memory);
        let (_, blocker_pin) = blocker.insert(&blobs, &product![1_u64]).unwrap();

        // Rebuilding the pointer map fails. The unique index must remain in
        // place so the table never loses both forms of set-semantic lookup.
        let error = table.delete_index(&blobs, index_id, None).unwrap_err();
        assert!(matches!(error, TableError::Page(_)));
        assert!(table.indexes[&index_id].is_unique());
        assert!(!table.has_pointer_map());

        // Once the budget is available, the same transition succeeds: the
        // unique index is removed and the replacement pointer map is present.
        drop(blocker_pin);
        drop(blocker);
        assert!(table.delete_index(&blobs, index_id, None).unwrap().is_some());
        assert!(!table.has_unique_index());
        assert!(table.has_pointer_map());
    }

    #[test]
    fn make_index_non_unique_failure_preserves_old_index() {
        // Allow only one resident page so we can force rebuilding the pointer
        // map to fail while faulting this table's page back in.
        let budget = ByteBudget::new(ByteBudgetConfig {
            tier: CacheTier::Memory,
            low_water_bytes: 0,
            soft_limit_bytes: PAGE_SIZE as u64,
            hard_limit_bytes: PAGE_SIZE as u64,
        })
        .unwrap();
        let manager = Arc::new(PageManager::new(
            Arc::new(ResidentObjects::new(budget)),
            PagePool::new_for_test(),
            Arc::new(TieredStorage::new_for_test()),
        ));
        let schema = TableSchema::from_product_type(ProductType::from([AlgebraicType::U64]));
        let mut table = Table::new(
            schema.clone().into(),
            SquashedOffset::COMMITTED_STATE,
            manager.clone(),
            EvictionPolicy::Memory,
        );
        let blobs = BlobSet::new_for_test();
        let index_id = IndexId(1);
        // Create a unique index.
        let index = table
            .new_index(
                &BTreeAlgorithm {
                    columns: ColList::new(0.into()),
                }
                .into(),
                true,
            )
            .unwrap();
        unsafe { table.insert_index(&blobs, index_id, index) }.unwrap().unwrap();
        table.insert(&blobs, &product![0_u64]).unwrap();
        table.inner.pages.evict(0).unwrap();

        // Occupy and pin the entire resident-page budget with another table.
        // The target table's evicted page therefore cannot be faulted in.
        let mut blocker = Table::new(schema.into(), SquashedOffset::TX_STATE, manager, EvictionPolicy::Memory);
        let (_, blocker_pin) = blocker.insert(&blobs, &product![1_u64]).unwrap();

        // Rebuilding the pointer map fails. The unique index must remain in
        // place so the table never loses both forms of set-semantic lookup.
        let error = table.make_index_non_unique(index_id, &blobs).unwrap_err();
        assert!(matches!(error, TableError::Page(_)));
        assert!(table.indexes[&index_id].is_unique());
        assert!(!table.has_pointer_map());

        // Once the budget is available, the same transition succeeds: the
        // index is non-unique and the replacement pointer map is present.
        drop(blocker_pin);
        drop(blocker);
        table.make_index_non_unique(index_id, &blobs).unwrap();
        assert!(!table.indexes[&index_id].is_unique());
        assert!(table.has_pointer_map());
    }

    #[test]
    fn clear_succeeds_with_external_blobs() {
        let blobs = BlobSet::new_for_test();
        let mut table = table(ProductType::from([AlgebraicType::String]));
        let large = "x".repeat(VarLenGranule::OBJECT_SIZE_BLOB_THRESHOLD + 1);
        table.insert(&blobs, &product![large]).unwrap();

        assert_eq!(blobs.num_blobs(), 1);
        assert_eq!(table.clear(&blobs).unwrap(), 1);
        assert_eq!(table.num_rows(), 0);
        assert_eq!(blobs.num_blobs(), 0);
    }

    #[test]
    fn delete_equal_row_failure_removes_temporary_row() {
        let budget = ByteBudget::new(ByteBudgetConfig {
            tier: CacheTier::Memory,
            low_water_bytes: 0,
            soft_limit_bytes: PAGE_SIZE as u64,
            hard_limit_bytes: PAGE_SIZE as u64,
        })
        .unwrap();
        let manager = PageManager::new(
            Arc::new(ResidentObjects::new(budget)),
            PagePool::new_for_test(),
            Arc::new(TieredStorage::new_for_test()),
        );
        let schema = TableSchema::from_product_type(ProductType::from([AlgebraicType::U64]));
        let mut table = Table::new(
            schema.into(),
            SquashedOffset::COMMITTED_STATE,
            Arc::new(manager),
            EvictionPolicy::Memory,
        );
        let blobs = BlobSet::new_for_test();

        let mut value = 0_u64;
        loop {
            table.insert(&blobs, &product![value]).unwrap();
            value += 1;
            let page = table.inner.pages.get_page(PageIndex(0)).unwrap().unwrap();
            if page.read().is_full(table.row_size()) {
                break;
            }
        }
        assert_eq!(table.inner.pages.num_pages(), 1);
        assert_eq!(table.num_rows(), value);
        table.inner.pages.evict(0).unwrap();

        let error = table.delete_equal_row(&blobs, &product![0_u64]).unwrap_err();
        assert!(matches!(error, Error::Table(TableError::Page(_))));
        assert_eq!(table.scan_rows(&blobs).count() as u64, table.num_rows());
    }

    #[test]
    fn delete_equal_row_storage_failure_preserves_rows_and_blob_references() {
        use std::sync::atomic::Ordering;

        let large = "x".repeat(VarLenGranule::OBJECT_SIZE_BLOB_THRESHOLD + 1);
        // One page plus the single deduplicated blob. Lookup cannot have both
        // the original full page and the temporary row's new page resident.
        let hard_limit_bytes = PAGE_SIZE as u64 + large.len() as u64;
        let budget = ByteBudget::new(ByteBudgetConfig {
            tier: CacheTier::Memory,
            low_water_bytes: 0,
            soft_limit_bytes: hard_limit_bytes,
            hard_limit_bytes,
        })
        .unwrap();
        let resident = Arc::new(ResidentObjects::new(budget));
        let (storage, fail_reads) = TieredStorage::with_failing_reads_for_test();
        let storage = Arc::new(storage);
        let blobs = BlobSet::new(resident.clone(), storage.clone());
        let manager = Arc::new(PageManager::new(resident, PagePool::new_for_test(), storage));
        let schema = TableSchema::from_product_type(ProductType::from([AlgebraicType::U64, AlgebraicType::String]));
        let mut table = Table::new(
            schema.into(),
            SquashedOffset::COMMITTED_STATE,
            manager,
            EvictionPolicy::Memory,
        );
        let mut expected = Vec::new();
        loop {
            let row = product![expected.len() as u64, large.clone()];
            table.insert(&blobs, &row).unwrap();
            expected.push(row);
            let page = table.inner.pages.get_page(PageIndex(0)).unwrap().unwrap();
            if !page.read().has_space_for_row(table.row_size(), 1) {
                break;
            }
        }
        assert_eq!(table.inner.pages.num_pages(), 1);
        let blob_bytes_before = blobs.bytes_used_by_blobs();
        table.inner.pages.evict(0).unwrap();

        // Without the temporary-row pin, trying to load the original page
        // evicts the temporary page. A failed read then leaves cleanup needing
        // another read, which also fails and leaks the temporary row and blob ref.
        fail_reads.store(true, Ordering::Relaxed);
        assert!(table.delete_equal_row(&blobs, &expected[0]).is_err());
        fail_reads.store(false, Ordering::Relaxed);

        let actual = table
            .scan_rows(&blobs)
            .map(|row| row.unwrap().to_product_value())
            .collect::<Vec<_>>();
        assert_eq!(actual, expected);
        assert_eq!(table.num_rows(), expected.len() as u64);
        assert_eq!(blobs.num_blobs(), 1);
        assert_eq!(blobs.bytes_used_by_blobs(), blob_bytes_before);
        table.inner.pages.assert_non_full_pages_consistent(table.row_size());
    }

    #[test]
    fn delete_equal_row_blob_pin_failure_removes_temporary_row() {
        let first = "x".repeat(VarLenGranule::OBJECT_SIZE_BLOB_THRESHOLD + 1);
        let second = "y".repeat(first.len());
        let hard_limit_bytes = PAGE_SIZE as u64 + first.len() as u64;
        let budget = ByteBudget::new(ByteBudgetConfig {
            tier: CacheTier::Memory,
            low_water_bytes: 0,
            soft_limit_bytes: hard_limit_bytes,
            hard_limit_bytes,
        })
        .unwrap();
        let resident = Arc::new(ResidentObjects::new(budget));
        let storage = Arc::new(TieredStorage::new_for_test());
        let blobs = BlobSet::new(resident.clone(), storage.clone());
        let manager = Arc::new(PageManager::new(resident, PagePool::new_for_test(), storage));
        let schema = TableSchema::from_product_type(ProductType::from([AlgebraicType::String, AlgebraicType::String]));
        let mut table = Table::new(
            schema.into(),
            SquashedOffset::COMMITTED_STATE,
            manager,
            EvictionPolicy::Memory,
        );

        // The two blobs can be written one at a time, evicting the previous one,
        // but constructing a RowRef cannot keep both pinned within this budget.
        // Even this error, before lookup completes, must remove the physical row
        // and both catalog references from the otherwise empty table.
        let error = table.delete_equal_row(&blobs, &product![first, second]).unwrap_err();
        assert!(matches!(error, Error::Table(TableError::Blob(error))
            if matches!(*error, BlobError::MemoryLimitExceeded(_))));
        assert_eq!(table.num_rows(), 0);
        assert!(table.scan_all_row_ptrs().unwrap().is_empty());
        assert_eq!(blobs.num_blobs(), 0);
        assert_eq!(blobs.bytes_used_by_blobs(), 0);
    }

    #[test]
    fn delete_equal_row_prepared_deletion_updates_indices_and_statistics() {
        // Exercise both lookup paths, with blobs shared by distinct rows so
        // deleting the temporary and matching rows must preserve the other use.
        for unique_index in [false, true] {
            let blobs = BlobSet::new_for_test();
            let mut table = table(ProductType::from([AlgebraicType::U64, AlgebraicType::String]));
            let index_id = IndexId(1);
            if unique_index {
                let index = table
                    .new_index(
                        &BTreeAlgorithm {
                            columns: ColList::new(0.into()),
                        }
                        .into(),
                        true,
                    )
                    .unwrap();
                // SAFETY: The index was constructed for this table's row layout.
                unsafe { table.insert_index(&blobs, index_id, index) }.unwrap().unwrap();
            }
            let large = "x".repeat(VarLenGranule::OBJECT_SIZE_BLOB_THRESHOLD + 1);
            let row = product![0_u64, large.clone()];
            let survivor = product![1_u64, large.clone()];
            let (_, inserted) = table.insert(&blobs, &row).unwrap();
            let original_ptr = inserted.pointer();
            table.insert(&blobs, &survivor).unwrap();
            let blob_bytes_before = blobs.bytes_used_by_blobs();

            // Sharing a unique key alone is not enough to match the whole row.
            assert_eq!(
                table.delete_equal_row(&blobs, &product![0_u64, "different"]).unwrap(),
                None
            );
            assert_eq!(table.num_rows(), 2);
            assert_eq!(blobs.bytes_used_by_blobs(), blob_bytes_before);

            assert_eq!(table.delete_equal_row(&blobs, &row).unwrap(), Some(original_ptr));
            assert!(!table.is_row_present(original_ptr).unwrap());
            assert_eq!(table.num_rows(), 1);
            assert_eq!(blobs.num_blobs(), 1);
            assert_eq!(blobs.bytes_used_by_blobs(), large.len() as u64);
            let remaining = table
                .scan_rows(&blobs)
                .map(|row| row.unwrap().to_product_value())
                .collect::<Vec<_>>();
            assert_eq!(remaining, [survivor]);
            if unique_index {
                let index = &table.indexes[&index_id];
                let key = AlgebraicValue::U64(0);
                assert!(index.seek_point(&index.key_from_algebraic_value(&key)).next().is_none());
            }

            // A repeated delete must be a no-op, including blob refcounts.
            assert_eq!(table.delete_equal_row(&blobs, &row).unwrap(), None);
            assert_eq!(table.num_rows(), 1);
            assert_eq!(blobs.bytes_used_by_blobs(), large.len() as u64);
        }
    }

    #[test]
    fn physical_insert_blob_pin_failure_rolls_back_both_encodings() {
        // Exercise the physical insertion helpers behind replay (ProductValue)
        // and regular transactions (BSATN). Neither may leave a row behind when
        // serialization succeeds but constructing the returned RowRef fails.
        for bsatn in [false, true] {
            // Distinct contents prevent deduplication from turning two blob
            // references into a single resident allocation. Share one budget
            // between pages and blobs: it holds one page and only one blob.
            let first = "x".repeat(VarLenGranule::OBJECT_SIZE_BLOB_THRESHOLD + 1);
            let second = "y".repeat(first.len());
            let hard_limit_bytes = PAGE_SIZE as u64 + first.len() as u64;
            let budget = ByteBudget::new(ByteBudgetConfig {
                tier: CacheTier::Memory,
                low_water_bytes: 0,
                soft_limit_bytes: hard_limit_bytes,
                hard_limit_bytes,
            })
            .unwrap();
            let resident = Arc::new(ResidentObjects::new(budget));
            let storage = Arc::new(TieredStorage::new_for_test());
            let mut blobs = BlobSet::new(resident.clone(), storage.clone());
            let manager = Arc::new(PageManager::new(resident, PagePool::new_for_test(), storage));
            let schema =
                TableSchema::from_product_type(ProductType::from([AlgebraicType::String, AlgebraicType::String]));
            let mut table = Table::new(schema.into(), SquashedOffset::TX_STATE, manager, EvictionPolicy::Memory);
            let row = product![first, second];

            // Serialization can write and evict the blobs one at a time. The
            // failure comes afterward: a RowRef must pin both simultaneously.
            let error = if bsatn {
                table.insert_physically_bsatn(&mut blobs, &to_vec(&row).unwrap())
            } else {
                table.insert_physically_pv(&blobs, &row, None)
            }
            .unwrap_err();
            assert!(matches!(error, Error::Table(TableError::Blob(error))
                if matches!(*error, BlobError::MemoryLimitExceeded(_))));
            // Statistics alone cannot detect this bug: physical inserts are
            // not counted yet. Inspect occupied row slots as well as both blob
            // catalog entries to prove that the successful writes were undone.
            assert_eq!(table.num_rows(), 0);
            assert!(table.scan_all_row_ptrs().unwrap().is_empty(), "encoding: bsatn={bsatn}");
            assert_eq!(blobs.num_blobs(), 0);
            assert_eq!(blobs.bytes_used_by_blobs(), 0);
        }
    }

    #[test]
    fn clear_releases_evicted_blobs_without_reading_them() {
        use std::sync::atomic::Ordering;

        // Clearing all rows should need blob hashes, not blob contents. Check
        // both set-semantic lookup structures: an ordinary index plus pointer
        // map, and a unique index with no pointer map.
        for unique_index in [false, true] {
            // Use an unlimited memory budget so the only possible injected
            // failure is a storage read, not page or blob budget exhaustion.
            let (storage, fail_reads) = TieredStorage::with_failing_reads_for_test();
            let storage = Arc::new(storage);
            let resident = Arc::new(ResidentObjects::new(ByteBudget::unlimited()));
            let manager = Arc::new(PageManager::new(
                resident.clone(),
                PagePool::new_for_test(),
                storage.clone(),
            ));
            let blobs = BlobSet::new(resident, storage);
            let schema = TableSchema::from_product_type(ProductType::from([AlgebraicType::U64, AlgebraicType::String]));
            let mut table = Table::new(
                schema.into(),
                SquashedOffset::COMMITTED_STATE,
                manager,
                EvictionPolicy::Memory,
            );
            // Keep an index in both cases: clearing must discard its entries,
            // whether set semantics are provided by it or by a pointer map.
            let index_id = IndexId(1);
            let index = table
                .new_index(&BTreeAlgorithm { columns: 0.into() }.into(), unique_index)
                .unwrap();
            // SAFETY: The index was constructed for this table's row layout.
            unsafe { table.insert_index(&blobs, index_id, index) }.unwrap().unwrap();
            // Put the inline row first: the old row-by-row clear removed it
            // successfully before encountering the second row's evicted blob.
            table.insert(&blobs, &product![0_u64, "small"]).unwrap();
            let large = "x".repeat(VarLenGranule::OBJECT_SIZE_BLOB_THRESHOLD + 1);
            table.insert(&blobs, &product![1_u64, large.clone()]).unwrap();
            // Another owner still references the same blob, so clear must
            // decrement the reference count rather than remove it outright.
            let other_use = blobs.insert(EvictionPolicy::Memory, large.as_bytes()).unwrap();
            let hash = other_use.hash();
            // Drop the residency pin, but retain the logical reference created
            // by insert. Eviction can now move the bytes out of memory.
            drop(other_use);
            blobs.evict(0).unwrap();

            // Pages remain resident; only the blob would require a storage read.
            // Previously clear deleted the small row, then failed on the blob.
            fail_reads.store(true, Ordering::Relaxed);
            assert_eq!(table.clear(&blobs).unwrap(), 2);
            fail_reads.store(false, Ordering::Relaxed);
            // Rows, pages, index entries, and table statistics must all be
            // cleared while preserving the table's original index definitions.
            assert_eq!(table.num_rows(), 0);
            assert_eq!(table.page_bytes(), 0);
            assert_eq!(table.blob_store_bytes, BlobNumBytes::default());
            assert_eq!(table.has_pointer_map(), !unique_index);
            // The table's reference is gone, but the other owner's reference
            // remains. Freeing that last reference must empty the catalog.
            assert_eq!(blobs.num_blobs(), 1);
            assert_eq!(blobs.bytes_used_by_blobs(), large.len() as u64);
            let index = table.get_index_by_id(index_id).unwrap();
            let key = AlgebraicValue::U64(0);
            assert!(index.seek_point(&index.key_from_algebraic_value(&key)).next().is_none());
            blobs.free_ref(hash, EvictionPolicy::Memory).unwrap();
            assert_eq!(blobs.num_blobs(), 0);
            // The empty index and page set must remain usable after clear.
            table.insert(&blobs, &product![0_u64, "new"]).unwrap();
            assert_eq!(table.num_rows(), 1);
        }
    }

    #[test]
    fn clear_page_fault_preserves_rows_and_blob_references() {
        use std::sync::atomic::Ordering;

        // Unlike an evicted blob, an evicted page must be read to discover its
        // blob hashes. A failure on a later page must leave earlier pages and
        // their blob references untouched, even though they were already read.
        let (storage, fail_reads) = TieredStorage::with_failing_reads_for_test();
        let storage = Arc::new(storage);
        let resident = Arc::new(ResidentObjects::new(ByteBudget::unlimited()));
        let manager = Arc::new(PageManager::new(
            resident.clone(),
            PagePool::new_for_test(),
            storage.clone(),
        ));
        let blobs = BlobSet::new(resident, storage);
        let schema = TableSchema::from_product_type(ProductType::from([AlgebraicType::U64, AlgebraicType::String]));
        let mut table = Table::new(
            schema.into(),
            SquashedOffset::COMMITTED_STATE,
            manager,
            EvictionPolicy::Memory,
        );
        let large = "x".repeat(VarLenGranule::OBJECT_SIZE_BLOB_THRESHOLD + 1);
        // Distinct IDs make every row unique; the shared string gives one blob
        // many references. Fill two pages so the failure occurs after some work.
        let mut count = 0_u64;
        while table.inner.pages.num_pages() < 2 {
            table.insert(&blobs, &product![count, large.clone()]).unwrap();
            count += 1;
        }
        let blob_bytes_before = blobs.bytes_used_by_blobs();
        table.inner.pages.evict(0).unwrap();
        // Keep the first page resident so clear collects its blob references
        // before hitting the injected read failure on the second page.
        let first_page = table.inner.pages.get_page(PageIndex(0)).unwrap().unwrap();
        let first_pin = match first_page {
            PageRef::Tiered(handle) => handle,
            PageRef::Resident(_) => unreachable!("test uses evictable pages"),
        };
        fail_reads.store(true, Ordering::Relaxed);
        assert!(matches!(table.clear(&blobs), Err(TableError::Page(error))
            if matches!(*error, PageError::Storage(_))));
        fail_reads.store(false, Ordering::Relaxed);
        drop(first_pin);

        // Restore storage reads before examining data, so a new read failure
        // cannot conceal rows or references accidentally lost by clear.
        // No catalog references, row slots, statistics, or pointer-map entries
        // may be removed until all page reads have succeeded.
        assert_eq!(table.num_rows(), count);
        assert_eq!(table.scan_all_row_ptrs().unwrap().len() as u64, count);
        assert_eq!(blobs.bytes_used_by_blobs(), blob_bytes_before);
        for (id, row) in table.scan_rows(&blobs).enumerate() {
            assert_eq!(row.unwrap().read_col::<u64>(0).unwrap(), id as u64);
        }
        // A duplicate remains detectable through the original pointer map.
        assert!(matches!(
            table.insert(&blobs, &product![0_u64, large]),
            Err(InsertError::Duplicate(_))
        ));
    }

    #[test]
    fn temporary_row_lookup_failure_cleans_up_across_tables() {
        // A value-based delete temporarily writes its needle into the tx table
        // to compare it with committed rows. Fail that comparison and verify
        // that neither the temporary row nor its extra blob reference survives.
        let large = "x".repeat(VarLenGranule::OBJECT_SIZE_BLOB_THRESHOLD + 1);
        let hard_limit_bytes = PAGE_SIZE as u64 + large.len() as u64;
        let budget = ByteBudget::new(ByteBudgetConfig {
            tier: CacheTier::Memory,
            low_water_bytes: 0,
            soft_limit_bytes: hard_limit_bytes,
            hard_limit_bytes,
        })
        .unwrap();
        let resident = Arc::new(ResidentObjects::new(budget));
        let storage = Arc::new(TieredStorage::new_for_test());
        let blobs = BlobSet::new(resident.clone(), storage.clone());
        let manager = Arc::new(PageManager::new(resident, PagePool::new_for_test(), storage));
        let schema = TableSchema::from_product_type(ProductType::from([AlgebraicType::U64, AlgebraicType::String]));
        let mut committed = Table::new(
            schema.into(),
            SquashedOffset::COMMITTED_STATE,
            manager,
            EvictionPolicy::Memory,
        );
        let row = product![0_u64, large.clone()];
        committed.insert(&blobs, &row).unwrap();
        // The target page is now evicted. Its empty tx-table clone
        // shares the same page budget, so writing the needle takes all the room
        // needed to fault the target page back in. Blob contents are shared too.
        committed.inner.pages.trim().unwrap();
        let mut tx_table = committed.clone_structure(SquashedOffset::TX_STATE);

        // This is the lookup used by live delete_by_row_value: the temporary
        // needle lives in the tx table, but the candidate is in committed state.
        // Pinning the needle consumes the sole page budget, so the committed
        // page cannot be faulted in. The error must still clean up the needle.
        let error = tx_table
            .with_temporary_row(&blobs, &row, |_, needle| {
                // SAFETY: clone_structure preserves the committed table's layout.
                unsafe { Table::find_same_row(&committed, &needle, None).map_err(Into::into) }
            })
            .unwrap_err();
        // Require a page-budget error from lookup, rather than accepting a
        // serialization or blob-insertion error before the callback was entered.
        assert!(matches!(error, Error::Table(TableError::Page(error))
            if matches!(*error, PageError::MemoryLimitExceeded(_))));
        // Temporary rows are never counted, so a zero row count alone could
        // pass with a leaked row. Inspect physical slots and logical blob uses.
        assert_eq!(tx_table.num_rows(), 0);
        assert!(tx_table.scan_all_row_ptrs().unwrap().is_empty());
        assert_eq!(blobs.bytes_used_by_blobs(), large.len() as u64);
        // Cleanup must remove only the needle's use of the blob. The committed
        // row and its reference must remain readable once the tx page is freed.
        assert_eq!(committed.num_rows(), 1);
        assert_eq!(
            committed.scan_rows(&blobs).next().unwrap().unwrap().to_product_value(),
            row
        );
    }

    #[test]
    fn insert_pointer_map_page_fault_removes_optimistic_row() {
        use std::sync::atomic::Ordering;

        let (storage, fail_reads) = TieredStorage::with_failing_reads_for_test();
        let storage = Arc::new(storage);
        let resident = Arc::new(ResidentObjects::new(ByteBudget::unlimited()));
        let manager = Arc::new(PageManager::new(
            resident.clone(),
            PagePool::new_for_test(),
            storage.clone(),
        ));
        let blobs = BlobSet::new(resident, storage);
        let schema = TableSchema::from_product_type(ProductType::from([AlgebraicType::U64, AlgebraicType::String]));
        let mut table = Table::new(
            schema.into(),
            SquashedOffset::COMMITTED_STATE,
            manager,
            EvictionPolicy::Memory,
        );
        // Fill the first page completely. Remove the row that overflowed onto
        // the second page so the next insertion can allocate a fresh page
        // without first reading the old one from storage.
        let inline = "x".repeat(128);
        let row = product![0_u64, inline.clone()];
        for id in 0..PAGE_SIZE as u64 {
            let (_, inserted) = table.insert(&blobs, &product![id, inline.clone()]).unwrap();
            let pointer = inserted.pointer();
            if pointer.page_index() == PageIndex(1) {
                table.delete(&blobs, pointer, |_| ()).unwrap();
                break;
            }
        }
        assert_eq!(table.inner.pages.num_pages(), 2);
        assert_eq!(table.inner.pages.num_present_pages(), 1);
        let count_before = table.num_rows();
        table.inner.pages.evict(0).unwrap();

        // Physical serialization of the duplicate succeeds on a new page.
        // Confirmation then follows the pointer map to the original row;
        // reading that evicted page is the first operation we force to fail.
        fail_reads.store(true, Ordering::Relaxed);
        let error = table.insert(&blobs, &row).unwrap_err();
        assert!(matches!(error, InsertError::Table(TableError::Page(error))
            if matches!(*error, PageError::Storage(_))));
        fail_reads.store(false, Ordering::Relaxed);

        // Replay calls Table::insert directly, with no tx table to discard on
        // failure. Count physical rows too: the optimistic row is not counted
        // until confirmation succeeds, so row_count alone cannot detect a leak.
        assert_eq!(table.num_rows(), count_before);
        assert_eq!(table.scan_all_row_ptrs().unwrap().len() as u64, count_before);
    }

    #[test]
    fn clearing_never_evict_table_releases_shared_blob_policy_pin() {
        let blobs = BlobSet::new_for_test();
        let mut table = table(ProductType::from([AlgebraicType::String]));
        let large = "x".repeat(VarLenGranule::OBJECT_SIZE_BLOB_THRESHOLD + 1);

        // An evictable table still logically owns the bytes after this table
        // is cleared. Drop its read handle so it does not pin residency itself.
        let other_owner = blobs.insert(EvictionPolicy::Memory, large.as_bytes()).unwrap();
        let hash = other_owner.hash();
        drop(other_owner);
        drop(table.insert(&blobs, &product![large]).unwrap());
        assert_eq!(blobs.usage_counter().get(&hash), Some(&2));

        assert_eq!(table.clear(&blobs).unwrap(), 1);
        assert_eq!(blobs.usage_counter().get(&hash), Some(&1));
        // The remaining owner allows eviction. A policy pin belonging to the
        // deleted row must not keep these bytes in the resident memory budget.
        blobs.evict(0).unwrap();
        assert_eq!(blobs.resident_usage().accounted_bytes(), 0);
    }

    #[test]
    fn temporary_never_evict_lookup_does_not_pin_another_tables_blob() {
        let blobs = BlobSet::new_for_test();
        let mut table = table(ProductType::from([AlgebraicType::String]));
        let large = "x".repeat(VarLenGranule::OBJECT_SIZE_BLOB_THRESHOLD + 1);
        let other_owner = blobs.insert(EvictionPolicy::Memory, large.as_bytes()).unwrap();
        let hash = other_owner.hash();
        drop(other_owner);

        // Replay looks up a missing row by inserting it temporarily. Even
        // though no row is ever retained here, it visits the shared blob.
        assert_eq!(table.delete_equal_row(&blobs, &product![large]).unwrap(), None);
        assert_eq!(table.num_rows(), 0);
        assert!(table.scan_all_row_ptrs().unwrap().is_empty());
        assert_eq!(blobs.usage_counter().get(&hash), Some(&1));

        // Cleanup must undo residency policy as well as the logical reference.
        blobs.evict(0).unwrap();
        assert_eq!(blobs.resident_usage().accounted_bytes(), 0);
    }

    #[test]
    fn row_insertion_applies_table_policy_to_blobs() {
        for policy in [EvictionPolicy::Memory, EvictionPolicy::Never] {
            for use_bsatn in [false, true] {
                let blobs = &mut BlobSet::new_for_test();
                let schema = TableSchema::from_product_type(ProductType::from([AlgebraicType::String]));
                let mut table = Table::new(
                    schema.into(),
                    SquashedOffset::COMMITTED_STATE,
                    PageManager::new_for_test().into(),
                    policy,
                );
                let large = "x".repeat(VarLenGranule::OBJECT_SIZE_BLOB_THRESHOLD + 1);
                let row = product![large.clone()];

                // Exercise both serializers: BSATN's variable-length path must
                // receive the policy just as ProductValue insertion does.
                if use_bsatn {
                    drop(table.insert_physically_bsatn(blobs, &to_vec(&row).unwrap()).unwrap());
                } else {
                    drop(table.insert(blobs, &row).unwrap());
                }
                blobs.evict(0).unwrap();
                assert_eq!(
                    blobs.resident_usage().accounted_bytes(),
                    match policy {
                        EvictionPolicy::Never => large.len() as u64,
                        EvictionPolicy::Memory | EvictionPolicy::Disk => 0,
                    }
                );
                // Reading after eviction must preserve the stored value too.
                assert_eq!(table.scan_rows(blobs).next().unwrap().unwrap().to_product_value(), row);
            }
        }
    }

    #[test]
    fn snapshot_restore_applies_table_policy_to_shared_blobs() {
        for policy in [EvictionPolicy::Memory, EvictionPolicy::Never] {
            let blobs = BlobSet::new_for_test();
            let schema = TableSchema::from_product_type(ProductType::from([AlgebraicType::U64, AlgebraicType::String]));
            let mut table = Table::new(
                schema.into(),
                SquashedOffset::COMMITTED_STATE,
                PageManager::new_for_test().into(),
                policy,
            );
            let large = "x".repeat(VarLenGranule::OBJECT_SIZE_BLOB_THRESHOLD + 1);
            let rows = [product![1_u64, large.clone()], product![2_u64, large.clone()]];
            let mut page = Page::new(table.row_size());
            for row in &rows {
                // Build snapshot contents without policy pins. Recovery must
                // derive residency from the restored table, not the writer.
                // SAFETY: The page, layout, visitor and values share the schema above.
                unsafe {
                    crate::bflatn_to::write_row_to_page(
                        &mut page,
                        &blobs,
                        &table.inner.visitor_prog,
                        &table.inner.row_layout,
                        row,
                        EvictionPolicy::Memory,
                    )
                }
                .unwrap();
            }
            blobs.evict(0).unwrap();
            assert_eq!(blobs.resident_usage().accounted_bytes(), 0);

            // SAFETY: These pages were written using this exact table's layout.
            unsafe { table.set_pages(vec![Some(page)], &blobs) }.unwrap();
            assert_eq!(table.num_rows(), 2);
            assert_eq!(table.blob_store_bytes.0, 2 * large.len());
            assert_eq!(blobs.num_blobs(), 1);
            let hash = blobs.usage_counter().into_keys().next().unwrap();
            assert_eq!(blobs.usage_counter().get(&hash), Some(&2));

            // No RowRef remains live here. Only recovery's permanent policy
            // pins may keep the shared bytes resident after this eviction.
            blobs.evict(0).unwrap();
            assert_eq!(
                blobs.resident_usage().accounted_bytes(),
                match policy {
                    EvictionPolicy::Never => large.len() as u64,
                    EvictionPolicy::Memory | EvictionPolicy::Disk => 0,
                }
            );
            let actual = table
                .scan_rows(&blobs)
                .map(|row| row.unwrap().to_product_value())
                .collect::<Vec<_>>();
            assert_eq!(actual, rows);
            // Reconstructed pointer-map entries must enforce set semantics.
            assert!(matches!(table.insert(&blobs, &rows[0]), Err(InsertError::Duplicate(_))));
            assert_eq!(table.num_rows(), 2);
            assert_eq!(blobs.usage_counter().get(&hash), Some(&2));
        }
    }

    #[test]
    fn restored_duplicate_blob_fields_retain_pins_after_deleting_one_row() {
        let blobs = BlobSet::new_for_test();
        let mut table = table(ProductType::from([
            AlgebraicType::U64,
            AlgebraicType::String,
            AlgebraicType::String,
        ]));
        let large = "x".repeat(VarLenGranule::OBJECT_SIZE_BLOB_THRESHOLD + 1);
        let rows = [
            product![1_u64, large.clone(), large.clone()],
            product![2_u64, large.clone(), large.clone()],
        ];
        let mut page = Page::new(table.row_size());
        for row in &rows {
            // Snapshot bytes have four logical references to the same blob.
            // Recovery must reconstruct a policy pin for each reference, even
            // though reading a row only needs one deduplicated blob handle.
            // SAFETY: The page, visitor and values use this table's layout.
            unsafe {
                crate::bflatn_to::write_row_to_page(
                    &mut page,
                    &blobs,
                    &table.inner.visitor_prog,
                    &table.inner.row_layout,
                    row,
                    EvictionPolicy::Memory,
                )
            }
            .unwrap();
        }
        blobs.evict(0).unwrap();
        assert_eq!(blobs.resident_usage().accounted_bytes(), 0);
        // SAFETY: This page was written with this exact table's layout.
        unsafe { table.set_pages(vec![Some(page)], &blobs) }.unwrap();
        assert_eq!(blobs.usage_counter().into_values().collect::<Vec<_>>(), [4]);
        blobs.evict(0).unwrap();
        assert_eq!(blobs.resident_usage().accounted_bytes(), large.len() as u64);

        // Deleting either row releases two references, but the other row still
        // belongs to a never-evict table and must retain its residency pins.
        assert!(table.delete_equal_row(&blobs, &rows[0]).unwrap().is_some());
        assert_eq!(table.num_rows(), 1);
        assert_eq!(blobs.usage_counter().into_values().collect::<Vec<_>>(), [2]);
        blobs.evict(0).unwrap();
        assert_eq!(blobs.resident_usage().accounted_bytes(), large.len() as u64);
    }

    #[test]
    fn clearing_evictable_table_preserves_never_evict_blob_policy_pin() {
        let blobs = BlobSet::new_for_test();
        let schema = Arc::new(TableSchema::from_product_type(ProductType::from([
            AlgebraicType::String,
        ])));
        let manager = Arc::new(PageManager::new_for_test());
        let mut required = Table::new(
            schema.clone(),
            SquashedOffset::COMMITTED_STATE,
            manager.clone(),
            EvictionPolicy::Never,
        );
        let mut evictable = Table::new(schema, SquashedOffset::COMMITTED_STATE, manager, EvictionPolicy::Memory);
        let large = "x".repeat(VarLenGranule::OBJECT_SIZE_BLOB_THRESHOLD + 1);
        let row = product![large.clone()];
        drop(required.insert(&blobs, &row).unwrap());
        drop(evictable.insert(&blobs, &row).unwrap());
        assert_eq!(blobs.num_blobs(), 1);

        // Removing an evictable owner must not consume the required table's
        // policy pin. Both RowRefs have been dropped, so they cannot mask it.
        assert_eq!(evictable.clear(&blobs).unwrap(), 1);
        assert_eq!(required.num_rows(), 1);
        assert_eq!(blobs.usage_counter().into_values().collect::<Vec<_>>(), [1]);
        blobs.evict(0).unwrap();
        assert_eq!(blobs.resident_usage().accounted_bytes(), large.len() as u64);
    }

    fn assert_prepared_commit_protects_pointer_map_candidates(fail_during_preparation: bool, fixed_rows: bool) {
        use std::sync::atomic::Ordering;

        let (storage, fail_reads) = TieredStorage::with_failing_reads_for_test();
        let storage = Arc::new(storage);
        let resident = Arc::new(ResidentObjects::new(ByteBudget::unlimited()));
        let manager = Arc::new(PageManager::new(
            resident.clone(),
            PagePool::new_for_test(),
            storage.clone(),
        ));
        let blobs = BlobSet::new(resident, storage);
        let value_type = if fixed_rows {
            AlgebraicType::U64
        } else {
            AlgebraicType::String
        };
        let schema = TableSchema::from_product_type(ProductType::from([AlgebraicType::U64, value_type]));
        let mut table = Table::new(
            schema.into(),
            SquashedOffset::COMMITTED_STATE,
            manager,
            EvictionPolicy::Memory,
        );
        let value: AlgebraicValue = if fixed_rows {
            42_u64.into()
        } else {
            "x".repeat(128).into()
        };
        let mut first_pointer = None;
        let mut deletion = None;
        // Leave a full first page and a row on the second page. The commit
        // replaces the second-page row, so placement need not read the first.
        for id in 0..PAGE_SIZE as u64 {
            let (_, row) = table.insert(&blobs, &product![id, value.clone()]).unwrap();
            first_pointer.get_or_insert(row.pointer());
            if row.pointer().page_index() == PageIndex(1) {
                deletion = Some((row.to_product_value(), row.into_pinned_row()));
                break;
            }
        }
        let first_pointer = first_pointer.unwrap();
        let (deleted_value, deleted_pin) = deletion.expect("fixture must fill the first page");
        let mut source = table.clone_structure(SquashedOffset::TX_STATE);
        let incoming = product![u64::MAX, value];
        let (_, row) = source.insert(&blobs, &incoming).unwrap();
        let hash = row.row_hash();
        // Force the bucket lookup used by a hash collision, without searching
        // for a real 64-bit collision. The rows still compare unequal.
        assert!(table.pointers_for(hash).is_empty());
        table.pointer_map.as_mut().unwrap().insert(hash, first_pointer);
        let insert = table.prepare_insert(row);
        let pointers_before = table.pointer_map.clone();
        let count_before = table.num_rows();

        if fail_during_preparation {
            // The deletion page stays pinned, isolating the fault to the
            // comparison candidate on the otherwise untouched first page.
            table.inner.pages.evict(0).unwrap();
            fail_reads.store(true, Ordering::Relaxed);
        }
        let result = table.prepare_commit(&blobs, [deleted_pin.pointer()], [Ok(insert)]);
        if fail_during_preparation {
            assert!(matches!(result, Err(TableError::Page(error))
                if matches!(*error, PageError::Storage(_))));
            fail_reads.store(false, Ordering::Relaxed);
            assert_eq!(table.pointer_map, pointers_before);
            assert_eq!(table.num_rows(), count_before);
            assert_eq!(table.scan_all_row_ptrs().unwrap().len() as u64, count_before);
            assert!(table.scan_rows(&blobs).any(|row| row.unwrap() == deleted_value));
        } else {
            let prepared = result.unwrap();
            drop(deleted_pin);
            // After preparation, eviction and failed storage reads must not
            // interrupt apply, even after its deletion has already happened.
            table.inner.pages.evict(0).unwrap();
            fail_reads.store(true, Ordering::Relaxed);
            let (deletes, inserts) = prepared.apply(&mut table, &blobs).into_parts();
            fail_reads.store(false, Ordering::Relaxed);
            assert_eq!(&*deletes, std::slice::from_ref(&deleted_value));
            assert_eq!(&*inserts, std::slice::from_ref(&incoming));
            assert_eq!(table.num_rows(), count_before);
            let rows = table
                .scan_rows(&blobs)
                .map(|row| row.unwrap().to_product_value())
                .collect::<Vec<_>>();
            assert_eq!(rows.len() as u64, count_before);
            assert!(rows.contains(&incoming));
            assert!(!rows.contains(&deleted_value));
        }
        // Remove the synthetic association; the first row's real hash entry
        // has remained intact throughout the test.
        assert!(table.pointer_map.as_mut().unwrap().remove(hash, first_pointer));
    }

    #[test]
    fn prepared_commit_pointer_map_fault_precedes_mutations() {
        assert_prepared_commit_protects_pointer_map_candidates(true, false);
    }

    #[test]
    fn prepared_commit_retains_pointer_map_candidate_pins() {
        assert_prepared_commit_protects_pointer_map_candidates(false, false);
    }

    #[test]
    fn prepared_fixed_commit_retains_pointer_map_candidate_pins() {
        assert_prepared_commit_protects_pointer_map_candidates(false, true);
    }

    proptest! {
        #[test]
        fn cache_policy_changes_preserve_shared_blobs(
            value in "[a-z]{1024,1100}",
            restored in any::<bool>(),
            initial_policy in prop_oneof![
                Just(EvictionPolicy::Never),
                Just(EvictionPolicy::Memory),
            ],
        ) {
            use crate::tiered::{BackingStore, MemoryObjectStore, Object};

            // Give remote eviction a real alternative while measuring local reservations.
            let local_budget = ByteBudget::unlimited();
            let storage = Arc::new(TieredStorage::empty(
                BackingStore {
                    object_store: Box::new(MemoryObjectStore::default()),
                    budget: local_budget.clone(),
                },
                Some(BackingStore {
                    object_store: Box::new(MemoryObjectStore::default()),
                    budget: ByteBudget::unlimited(),
                }),
            ));
            let resident = Arc::new(ResidentObjects::new(ByteBudget::unlimited()));
            let manager = Arc::new(PageManager::new(
                resident.clone(),
                PagePool::new_for_test(),
                storage.clone(),
            ));
            let blobs = BlobSet::new(resident, storage.clone());
            let schema =
                TableSchema::from_product_type([AlgebraicType::String, AlgebraicType::String].into());
            let mut table = Table::new(
                schema.into(),
                SquashedOffset::COMMITTED_STATE,
                manager,
                initial_policy,
            );
            let row = product![value.clone(), value.clone()];
            let hash = BlobHash::hash_from_bytes(value.as_bytes());

            // Both insertion and snapshot recovery must contribute two independent policy pins.
            if restored {
                let mut page = Page::new(table.row_size());
                // SAFETY: The page, layout, visitor, and row all use the table's schema.
                unsafe {
                    crate::bflatn_to::write_row_to_page(
                        &mut page,
                        &blobs,
                        &table.inner.visitor_prog,
                        &table.inner.row_layout,
                        &row,
                        EvictionPolicy::Disk,
                    )
                }
                .unwrap();
                // SAFETY: The page was written with this exact table's layout.
                unsafe { table.set_pages(vec![Some(page)], &blobs) }.unwrap();
            } else {
                drop(table.insert(&blobs, &row).unwrap());
            }

            // A Disk row shares the object without relaxing the table's current residency.
            // Install a disk copy to model backing left behind by an earlier policy.
            drop(
                blobs
                    .insert(EvictionPolicy::Disk, value.as_bytes())
                    .unwrap(),
            );
            let handle = blobs.get(hash.into()).unwrap();
            let object = Object::from(&handle);
            let copy = storage.write(object, EvictionPolicy::Disk).unwrap();
            let key = copy.key();
            drop(copy);
            drop(handle);

            // Moving to Never makes the previous disk copy redundant. Moving back to Memory
            // must restore disk protection before the resident bytes become evictable.
            for policy in [
                EvictionPolicy::Never,
                EvictionPolicy::Memory,
                EvictionPolicy::Never,
                EvictionPolicy::Memory,
            ] {
                table
                    .prepare_eviction_policy(&blobs, policy)
                    .unwrap()
                    .apply(&mut table, &blobs);
                blobs.evict(0).unwrap();
                let freed = storage.evict(0).unwrap();
                match policy {
                    // Never keeps the blob resident, so a copy left on disk must be evictable.
                    EvictionPolicy::Never => {
                        prop_assert_eq!(freed, value.len() as u64);
                        prop_assert_eq!(local_budget.usage().accounted_bytes, 0);
                        prop_assert!(blobs.resident_bytes_used_by_blobs() >= value.len() as u64);
                        let actual = table
                            .scan_rows(&blobs)
                            .next()
                            .unwrap()
                            .unwrap()
                            .to_product_value();
                        prop_assert_eq!(&actual, &row);
                    }
                    // Memory allows the resident frame to leave but must retain its disk copy.
                    EvictionPolicy::Memory => {
                        prop_assert_eq!(freed, 0);
                        prop_assert_eq!(local_budget.usage().accounted_bytes, value.len() as u64);
                        prop_assert_eq!(blobs.resident_bytes_used_by_blobs(), 0);
                    }
                    EvictionPolicy::Disk => {
                        unreachable!("this sequence tests memory/disk residency changes")
                    }
                }
                prop_assert_eq!(blobs.uses(hash.into()), Some(3));
            }

            // Releasing the final Memory policy drops its disk pins while the Disk row stays alive.
            table.prepare_blob_release().unwrap().apply(&blobs);
            drop(table);
            blobs.evict(0).unwrap();
            prop_assert_eq!(storage.evict(0).unwrap(), value.len() as u64);
            prop_assert_eq!(local_budget.usage().accounted_bytes, 0);
            let recovered = storage.read(key).unwrap();
            prop_assert_eq!(recovered.as_ref(), value.as_bytes());

            blobs.free_ref(hash.into(), EvictionPolicy::Disk).unwrap();
            storage.reclaim().unwrap();
            prop_assert!(!storage.contains(key));
            prop_assert_eq!(local_budget.usage().accounted_bytes, 0);
        }
    }
}
