use super::mut_tx::FilterDeleted;
use super::{committed_state::CommittedState, datastore::Result, tx_state::TxState};
use crate::error::{DatastoreError, TableError};
use crate::locking_tx_datastore::mut_tx::{IndexScanPoint, IndexScanRanged};
use crate::system_tables::{
    ConnectionIdViaU128, StColumnAccessorFields, StColumnAccessorRow, StColumnFields, StColumnRow,
    StConnectionCredentialsFields, StConnectionCredentialsRow, StConstraintFields, StConstraintRow, StEventTableFields,
    StEventTableRow, StIndexAccessorFields, StIndexAccessorRow, StIndexFields, StIndexRow, StOutboundMsgFields,
    StOutboundStreamFields, StOutboundStreamRow, StOutboxFields, StOutboxRow, StScheduledFields, StScheduledRow,
    StSequenceFields, StSequenceRow, StTableAccessorFields, StTableAccessorRow, StTableFields, StTableRow,
    StViewFields, StViewParamFields, StViewParamRow, StViewRow, SystemTable, ST_COLUMN_ACCESSOR_ID, ST_COLUMN_ID,
    ST_CONNECTION_CREDENTIALS_ID, ST_CONSTRAINT_ID, ST_EVENT_TABLE_ID, ST_INDEX_ACCESSOR_ID, ST_INDEX_ID,
    ST_OUTBOUND_MSG_ID, ST_OUTBOUND_STREAM_ID, ST_OUTBOX_ID, ST_SCHEDULED_ID, ST_SEQUENCE_ID, ST_TABLE_ACCESSOR_ID,
    ST_TABLE_ID, ST_VIEW_ID, ST_VIEW_PARAM_ID,
};
use crate::system_tables::{StTableCachePolicyFields, StTableCachePolicyRow, ST_TABLE_CACHE_POLICY_ID};
use crate::system_tables::{StViewEventFields, ST_VIEW_EVENT_ID};
use anyhow::anyhow;
use core::ops::RangeBounds;
use spacetimedb_lib::ConnectionId;
use spacetimedb_primitives::{col_list, ColList, TableId};
use spacetimedb_sats::{product, AlgebraicValue};
use spacetimedb_schema::schema::{ColumnSchema, IndexSchema, OutboxSchema, TableSchema, ViewDefInfo};
use spacetimedb_table::{
    table::{self, RowRef, Table},
    tiered::BlobSet,
};
use std::marker::PhantomData;
use std::sync::Arc;

// StateView trait, is designed to define the behavior of viewing internal datastore states.
// Currently, it applies to: CommittedState, MutTxId, and TxId.
pub trait StateView {
    type Iter<'a>: Iterator<Item = Result<RowRef<'a>>>
    where
        Self: 'a;
    type IterByColRange<'a, R: RangeBounds<AlgebraicValue>>: Iterator<Item = Result<RowRef<'a>>>
    where
        Self: 'a;
    type IterByColEq<'a, 'r>: Iterator<Item = Result<RowRef<'a>>>
    where
        Self: 'a;

    fn get_schema(&self, table_id: TableId) -> Option<&Arc<TableSchema>>;

    fn table_id_from_name(&self, table_name: &str) -> Result<Option<TableId>> {
        let name = &<Box<str>>::from(table_name).into();
        match self.iter_by_col_eq(ST_TABLE_ID, StTableFields::TableName, name)?.next() {
            Some(row) => {
                let row = row?;
                let table_id = row.read_col(StTableFields::TableId).unwrap();
                Ok(Some(table_id))
            }
            None => Ok(None),
        }
    }

    /// Looks up a table id by the table's canonical name or its accessor/alias name.
    fn table_id_from_name_or_alias(&self, table_name_or_alias: &str) -> Result<Option<TableId>> {
        if let Some(table_id) = self.table_id_from_name(table_name_or_alias)? {
            return Ok(Some(table_id));
        }
        let Some(row) = self.find_st_table_accessor_row(table_name_or_alias)? else {
            return Ok(None);
        };
        self.table_id_from_name(&row.table_name)
    }

    /// Returns the number of rows in the table identified by `table_id`.
    fn table_row_count(&self, table_id: TableId) -> Option<u64>;

    fn iter(&self, table_id: TableId) -> Result<Self::Iter<'_>>;

    fn table_name(&self, table_id: TableId) -> Option<&str> {
        self.get_schema(table_id).map(|s| &*s.table_name)
    }

    /// Returns an iterator,
    /// yielding every row in the table identified by `table_id`,
    /// where the values of `cols` are contained in `range`.
    fn iter_by_col_range<R: RangeBounds<AlgebraicValue>>(
        &self,
        table_id: TableId,
        cols: ColList,
        range: R,
    ) -> Result<Self::IterByColRange<'_, R>>;

    fn iter_by_col_eq<'a, 'r>(
        &'a self,
        table_id: TableId,
        cols: impl Into<ColList>,
        value: &'r AlgebraicValue,
    ) -> Result<Self::IterByColEq<'a, 'r>>;

    /// Find a sender-side stream by its durable stream id.
    fn st_outbound_stream_by_id(&self, stream_id: u64) -> Result<Option<StOutboundStreamRow>> {
        self.iter_by_col_eq(
            ST_OUTBOUND_STREAM_ID,
            StOutboundStreamFields::StreamId,
            &stream_id.into(),
        )?
        .map(|row| StOutboundStreamRow::try_from(row?))
        .next()
        .transpose()
    }

    /// Find a pending delivery without decoding its payload.
    fn outbound_msg_by_stream_seq(&self, stream_id: u64, seq: u64) -> Result<Option<RowRef<'_>>> {
        let key = AlgebraicValue::Product(product![stream_id, seq]);
        self.iter_by_col_eq(
            ST_OUTBOUND_MSG_ID,
            col_list![StOutboundMsgFields::StreamId, StOutboundMsgFields::Seq],
            &key,
        )?
        .next()
        .transpose()
    }

    /// Look up the `st_table` row which describes `table_id`.
    ///
    /// Default method calls `iter_by_col_eq`.
    /// The implementation for [`super::committed_state::CommittedState`]
    /// overwrites this method to inspect an additional side table during replay
    /// to handle replay of schema-altering migrations.
    fn find_st_table_row(&self, table_id: TableId) -> Result<StTableRow> {
        let row_ref = self
            .iter_by_col_eq(ST_TABLE_ID, StTableFields::TableId, &table_id.into())?
            .next()
            .ok_or_else(|| TableError::IdNotFound(SystemTable::st_table, table_id.into()))?;
        StTableRow::try_from(row_ref?)
    }

    fn find_st_event_table_row(&self, table_id: TableId) -> Result<StEventTableRow> {
        let row_ref = self
            .iter_by_col_eq(ST_EVENT_TABLE_ID, StEventTableFields::TableId, &table_id.into())?
            .next()
            .ok_or_else(|| TableError::IdNotFound(SystemTable::st_event_table, table_id.into()))?;
        StEventTableRow::try_from(row_ref?)
    }

    /// Look up an `st_table_accessor` row by its accessor name
    fn find_st_table_accessor_row(&self, accessor_name: &str) -> Result<Option<StTableAccessorRow>> {
        self.iter_by_col_eq(
            ST_TABLE_ACCESSOR_ID,
            StTableAccessorFields::AccessorName,
            &accessor_name.into(),
        )?
        .next()
        .map(|row| row.and_then(StTableAccessorRow::try_from))
        .transpose()
    }

    /// Look up an `st_index_accessor` row by its accessor name
    fn find_st_index_accessor_row(&self, accessor_name: &str) -> Result<Option<StIndexAccessorRow>> {
        self.iter_by_col_eq(
            ST_INDEX_ACCESSOR_ID,
            StIndexAccessorFields::AccessorName,
            &accessor_name.into(),
        )?
        .next()
        .map(|row| row.and_then(StIndexAccessorRow::try_from))
        .transpose()
    }

    /// Look up an `st_index_accessor` row by its canonical index name.
    fn find_st_index_accessor_row_by_index_name(&self, index_name: &str) -> Result<Option<StIndexAccessorRow>> {
        match self.iter_by_col_eq(
            ST_INDEX_ACCESSOR_ID,
            StIndexAccessorFields::IndexName,
            &index_name.into(),
        ) {
            Ok(mut iter) => iter
                .next()
                .map(|row| row.and_then(StIndexAccessorRow::try_from))
                .transpose(),
            // `schema_for_table_raw` is called while restoring snapshots,
            // before `migrate_system_tables` creates newer system tables.
            // Treat a missing `st_index_accessor` as "no aliases yet" here.
            Err(DatastoreError::Table(TableError::IdNotFound(..))) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Look up an `st_column_accessor` row by its canonical table and column names
    fn find_st_column_accessor_row(&self, table_name: &str, col_name: &str) -> Result<Option<StColumnAccessorRow>> {
        match self.iter_by_col_eq(
            ST_COLUMN_ACCESSOR_ID,
            [StColumnAccessorFields::TableName, StColumnAccessorFields::ColName],
            &AlgebraicValue::product([table_name.into(), col_name.into()]),
        ) {
            Ok(mut iter) => iter
                .next()
                .map(|row| row.and_then(StColumnAccessorRow::try_from))
                .transpose(),
            // `schema_for_table_raw` is called while restoring snapshots,
            // before `migrate_system_tables` creates newer system tables.
            // We therefore treat a missing `st_column_accessor` as "no aliases yet".
            //
            // Note this is different behavior from `find_st_table_accessor_row`,
            // because that utility is used for name resolution **after** startup,
            // where missing accessor tables should be surfaced as real errors.
            Err(DatastoreError::Table(TableError::IdNotFound(..))) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Reads the schema information for the specified `table_id` directly from the database.
    fn schema_for_table_raw(&self, table_id: TableId) -> Result<TableSchema> {
        // Look up the table_name for the table in question.
        let row = self.find_st_table_row(table_id)?;
        let table_name = row.table_name;
        let table_id: TableId = row.table_id;
        let table_type = row.table_type;
        let table_access = row.table_access;
        let table_primary_key = row.table_primary_key.as_ref().and_then(ColList::as_singleton);

        // Look up the columns for the table in question.
        let mut columns: Vec<ColumnSchema> = iter_st_column_for_table(self, &table_id.into())?
            .map(|row_ref| {
                let row = StColumnRow::try_from(row_ref?)?;
                let mut column_schema = ColumnSchema::from(row);
                let alias = self
                    .find_st_column_accessor_row(table_name.as_ref(), &column_schema.col_name)?
                    .map(|row| row.accessor_name);
                column_schema.alias = alias;
                Ok(column_schema)
            })
            .collect::<Result<Vec<_>>>()?;
        columns.sort_by_key(|col| col.col_pos);

        let value_eq = &AlgebraicValue::from(table_id);

        // Look up the constraints for the table in question.
        let constraints = self
            .iter_by_col_eq(ST_CONSTRAINT_ID, StConstraintFields::TableId, value_eq)?
            .map(|row| {
                let row = StConstraintRow::try_from(row?)?;
                Ok(row.into())
            })
            .collect::<Result<Vec<_>>>()?;

        // Look up the sequences for the table in question.
        let sequences = self
            .iter_by_col_eq(ST_SEQUENCE_ID, StSequenceFields::TableId, value_eq)?
            .map(|row| {
                let row = StSequenceRow::try_from(row?)?;
                Ok(row.into())
            })
            .collect::<Result<Vec<_>>>()?;

        // Look up the indexes for the table in question.
        let indexes = self
            .iter_by_col_eq(ST_INDEX_ID, StIndexFields::TableId, value_eq)?
            .map(|row| {
                let row = StIndexRow::try_from(row?)?;
                let mut index_schema = IndexSchema::from(row);
                index_schema.alias = self
                    .find_st_index_accessor_row_by_index_name(index_schema.index_name.as_ref())?
                    .map(|row| row.accessor_name);
                Ok(index_schema)
            })
            .collect::<Result<Vec<_>>>()?;

        let schedule = self
            .iter_by_col_eq(ST_SCHEDULED_ID, StScheduledFields::TableId, value_eq)?
            .next()
            .map(|row| -> Result<_> {
                let row = StScheduledRow::try_from(row?)?;
                Ok(row.into())
            })
            .transpose()?;

        // Look up the view info for the table in question, if any.
        let view_info: Option<ViewDefInfo> = self
            .iter_by_col_eq(
                ST_VIEW_ID,
                StViewFields::TableId,
                &AlgebraicValue::OptionSome(value_eq.clone()),
            )
            .map(|mut iter| {
                iter.next().map(|row| -> Result<_> {
                    let row = StViewRow::try_from(row?)?;

                    // Look up the view's parameters, in position order.
                    let mut params =
                        match self.iter_by_col_eq(ST_VIEW_PARAM_ID, StViewParamFields::ViewId, &row.view_id.into()) {
                            Ok(iter) => iter
                                .map(|row| StViewParamRow::try_from(row?))
                                .collect::<Result<Vec<_>>>()?,
                            // Recovery creates this table when it loads parameter definitions.
                            // Zero-argument views have none, so the table may not exist yet.
                            // A missing table has no loaded parameters, so an empty list is correct.
                            Err(DatastoreError::Table(TableError::IdNotFound(..))) => Vec::new(),
                            Err(e) => return Err(e),
                        };
                    params.sort_by_key(|param| param.param_pos);

                    Ok(ViewDefInfo {
                        view_id: row.view_id,
                        is_anonymous: row.is_anonymous,
                        params: ViewDefInfo::params_from_columns(
                            params.into_iter().map(|param| (param.param_name, param.param_type.0)),
                        ),
                    })
                })
            })
            .unwrap_or(None)
            .transpose()?;

        // Check if this table is an event table by looking up `st_event_table`.
        //
        // When restoring a pre-event-tables snapshot, `st_event_table` won't exist yet:
        //   1. `restore_from_snapshot` restores pages and calls `schema_for_table_raw` (here)
        //   2. `apply_history` replays the commit log
        //   3. `migrate_system_tables` creates any missing system tables, including `st_event_table`
        //
        // We're in step 1, so `st_event_table` may not exist. Default to `false` in that case.
        // After step 3 it will be a proper (empty) system table.
        let is_event = match self.iter_by_col_eq(ST_EVENT_TABLE_ID, StEventTableFields::TableId, value_eq) {
            Ok(mut iter) => iter.next().is_some(),
            Err(DatastoreError::Table(TableError::IdNotFound(..))) => false,
            Err(e) => return Err(e),
        };
        // `st_view_event` may be missing for the same reason.
        let is_event_view = match &view_info {
            Some(info) => {
                match self.iter_by_col_eq(ST_VIEW_EVENT_ID, StViewEventFields::ViewId, &info.view_id.into()) {
                    Ok(mut iter) => iter.next().is_some(),
                    Err(DatastoreError::Table(TableError::IdNotFound(..))) => false,
                    Err(e) => return Err(e),
                }
            }
            None => false,
        };
        let is_event = is_event || is_event_view;

        // During restore from snapshots produced before IDC outboxes existed,
        // `st_outbox` is missing until `migrate_system_tables` runs.
        // Treat that as "no outbox metadata" while reconstructing raw schemas.
        let outbox = match self.iter_by_col_eq(ST_OUTBOX_ID, StOutboxFields::TableId, value_eq) {
            Ok(mut iter) => iter
                .next()
                .transpose()?
                .map(StOutboxRow::try_from)
                .transpose()?
                .map(OutboxSchema::try_from)
                .transpose()?,
            Err(DatastoreError::Table(TableError::IdNotFound(..))) => None,
            Err(e) => return Err(e),
        };

        // During restore from snapshots produced before `st_table_accessor` existed,
        // this system table is missing until `migrate_system_tables` runs.
        // Handle that here so schema reconstruction can proceed during restore.
        let table_alias = match self.iter_by_col_eq(
            ST_TABLE_ACCESSOR_ID,
            StTableAccessorFields::TableName,
            &table_name.as_ref().into(),
        ) {
            Ok(mut iter) => iter
                .next()
                .map(|row| row.and_then(StTableAccessorRow::try_from))
                .transpose()?
                .map(|row| row.accessor_name),
            Err(DatastoreError::Table(TableError::IdNotFound(..))) => None,
            Err(e) => return Err(e),
        };
        // Older snapshots may not have this system table. If the table or the
        // policy row is missing, default to keeping pages in memory.
        let cache_policy =
            match self.iter_by_col_eq(ST_TABLE_CACHE_POLICY_ID, StTableCachePolicyFields::TableId, value_eq) {
                Ok(mut iter) => iter
                    .next()
                    .transpose()?
                    .map(StTableCachePolicyRow::try_from)
                    .transpose()?
                    .map(|row| row.policy)
                    .unwrap_or_default(),
                Err(DatastoreError::Table(TableError::IdNotFound(..))) => Default::default(),
                Err(e) => return Err(e),
            };
        let mut schema = TableSchema::new(
            table_id,
            table_name,
            view_info,
            columns,
            indexes,
            constraints,
            sequences,
            table_type,
            table_access,
            schedule,
            table_primary_key,
            is_event,
            table_alias,
            outbox,
        );
        schema.cache_policy = cache_policy;
        Ok(schema)
    }

    /// Reads the schema information for the specified `table_id`, consulting the `cache` first.
    ///
    /// If the schema is not found in the cache, the method calls [Self::schema_for_table_raw].
    ///
    /// Note: The responsibility of populating the cache is left to the caller.
    fn schema_for_table(&self, table_id: TableId) -> Result<Arc<TableSchema>> {
        if let Some(schema) = self.get_schema(table_id) {
            return Ok(schema.clone());
        }

        self.schema_for_table_raw(table_id).map(Arc::new)
    }

    fn get_jwt_payload(&self, connection_id: ConnectionId) -> Result<Option<String>> {
        log::trace!("Getting JWT payload for connection id: {}", connection_id.to_hex());
        let mut buf: Vec<u8> = Vec::new();
        self.iter_by_col_eq(
            ST_CONNECTION_CREDENTIALS_ID,
            StConnectionCredentialsFields::ConnectionId,
            &ConnectionIdViaU128::from(connection_id).into(),
        )?
            .next()
            .transpose()?
            .map(|row| {
                row.read_via_bsatn::<StConnectionCredentialsRow>(&mut buf).map(|r| r.jwt_payload)
            })
            .transpose()
            .map_err(|e| {
                log::error!(
                    "[{connection_id}]: get_jwt_payload: failed to get JWT payload for connection id ({connection_id}), error: {e}"
                );
                DatastoreError::Other(
                    anyhow!(
                        "Failed to get JWT payload for connection id ({connection_id}): {e}"
                    )
                )
            })
    }
}

/// Returns an iterator over all `st_column` rows for `table_id`.
pub(crate) fn iter_st_column_for_table<'a>(
    this: &'a (impl StateView + ?Sized),
    table_id: &'a AlgebraicValue,
) -> Result<impl 'a + Iterator<Item = Result<RowRef<'a>>>> {
    this.iter_by_col_eq(ST_COLUMN_ID, StColumnFields::TableId, table_id)
}

pub struct IterMutTx<'a> {
    tx_state_ins: Option<(&'a Table, &'a BlobSet)>,
    stage: ScanStage<'a>,
}

impl<'a> IterMutTx<'a> {
    pub(super) fn new(table_id: TableId, tx_state: &'a TxState, committed_state: &'a CommittedState) -> Result<Self> {
        // If the table exist, the committed state has it as we apply schema changes immediately.
        let Some(commit_table) = committed_state.get_table(table_id) else {
            return Err(TableError::IdNotFound(SystemTable::st_table, table_id.0).into());
        };

        // I can neither confirm nor deny that we have a tx insert table.
        let tx_state_ins = tx_state
            .insert_tables
            .get(&table_id)
            .map(|table| (table, &tx_state.blob_store));

        let iter = commit_table.scan_rows(committed_state.storage.blobs()).err_into();
        let stage = if let Some(deletes) = tx_state.get_delete_table(table_id) {
            // There are deletes in the tx state
            // so we must exclude those (1b).
            let iter = FilterDeleted { iter, deletes };
            ScanStage::CommittedWithTxDeletes { iter }
        } else {
            // There are no deletes in the tx state
            // so we don't need to care about those (1a).
            ScanStage::CommittedNoTxDeletes { iter }
        };

        Ok(Self { tx_state_ins, stage })
    }
}

enum ScanStage<'a> {
    /// Yielding rows from the current tx.
    CurrentTx { iter: TableScanIter<'a> },
    /// Yielding rows from the committed state
    /// without considering tx state deletes as there are none.
    CommittedNoTxDeletes { iter: TableScanIter<'a> },
    /// Yielding rows from the committed state
    /// but there are deleted rows in the tx state,
    /// so we must check against those.
    CommittedWithTxDeletes { iter: FilterDeleted<'a, TableScanIter<'a>> },
}

impl<'a> Iterator for IterMutTx<'a> {
    type Item = Result<RowRef<'a>>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        // The finite state machine goes:
        //
        //  CommittedNoTxDeletes ------\
        //                             |----> CurrentTx ---> STOP
        //  CommittedWithTxDeletes ----/
        loop {
            match &mut self.stage {
                ScanStage::CommittedNoTxDeletes { iter } => {
                    // (1a) Go through the committed state for this table
                    // but do not consider deleted rows.
                    if let Some(next) = iter.next() {
                        return Some(next);
                    }
                }
                ScanStage::CommittedWithTxDeletes { iter } => {
                    // (1b) Check the committed row's state in the current tx.
                    // If it's been deleted, skip it.
                    // If it's still present, yield it.
                    // Note that the committed state and the insert tables are disjoint sets,
                    // so at this point we know the row will not be yielded in (3).
                    //
                    // NOTE for future MVCC implementors:
                    // In MVCC, it is no longer valid to elide inserts in this way.
                    // When a transaction inserts a row, that row *must* appear in its insert tables,
                    // even if the row is already present in the committed state.
                    //
                    // Imagine a chain of committed but un-squashed transactions:
                    // `Committed 0: Insert Row A` - `Committed 1: Delete Row A`
                    // where `Committed 1` happens after `Committed 0`.
                    // Imagine a transaction `Running 2: Insert Row A`,
                    // which began before `Committed 1` was committed.
                    // Because `Committed 1` has since been committed,
                    // `Running 2` *must* happen after `Committed 1`.
                    // Therefore, the correct sequence of events is:
                    // - Insert Row A
                    // - Delete Row A
                    // - Insert Row A
                    // This is impossible to recover if `Running 2` elides its insert.
                    //
                    // As a result, in MVCC, this branch will need to check if the `row_ref`
                    // also exists in the `tx_state.insert_tables` and ensure it is yielded only once.
                    if let Some(next) = iter.next() {
                        return Some(next);
                    }
                }
                ScanStage::CurrentTx { iter } => {
                    // (3) look for inserts in the current tx.
                    return iter.next();
                }
            }

            // (2) We got here, so we must've exhausted the committed changes.
            // Start looking in the current tx for inserts, if any, in (3).
            let (insert_table, blob_store) = self.tx_state_ins?;
            let iter = insert_table.scan_rows(blob_store).err_into();
            self.stage = ScanStage::CurrentTx { iter };
        }
    }
}

/// Error conversion iterator adapter.
pub struct ErrInto<I, E> {
    iter: I,
    _err: PhantomData<E>,
}

impl<I, E> ErrInto<I, E> {
    pub fn new(iter: I) -> Self {
        Self {
            iter,
            _err: PhantomData,
        }
    }
}

impl<T, I, E, F> Iterator for ErrInto<I, F>
where
    I: Iterator<Item = std::result::Result<T, E>>,
    F: From<E>,
{
    type Item = std::result::Result<T, F>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.iter.next().map(|item| item.map_err(F::from))
    }
}

/// Extension trait that permits postfix construction of `ErrInto`.
pub trait ErrIntoExt<E>: Sized {
    fn err_into(self) -> ErrInto<Self, E>;
}

impl<T, I, E, F> ErrIntoExt<F> for I
where
    I: Iterator<Item = std::result::Result<T, E>>,
    F: From<E>,
{
    fn err_into(self) -> ErrInto<I, F> {
        ErrInto::new(self)
    }
}

/// A filter on a row.
pub trait RowFilter {
    /// Does this filter include `row`?
    fn filter(&self, row: &RowRef<'_>) -> bool;
}

/// A row filter that matches `range` for the given `cols` of rows.
pub struct RangeOnColumn<R> {
    pub cols: ColList,
    pub range: R,
}

impl<R: RangeBounds<AlgebraicValue>> RowFilter for RangeOnColumn<R> {
    fn filter(&self, row: &RowRef<'_>) -> bool {
        self.range.contains(&row.project(&self.cols).unwrap())
    }
}

/// A row filter that matches `val` for the given `cols` of rows.
pub struct EqOnColumn<'r> {
    pub cols: ColList,
    pub val: &'r AlgebraicValue,
}

impl RowFilter for EqOnColumn<'_> {
    fn filter(&self, row: &RowRef<'_>) -> bool {
        self.val == &row.project(&self.cols).unwrap()
    }
}

/// Applies filter `F` to `I`, producing another iterator.
pub struct ApplyFilter<F, I> {
    iter: I,
    filter: F,
}

impl<F, I> ApplyFilter<F, I> {
    /// Returns an iterator that applies `filer` to `iter`.
    pub(super) fn new(filter: F, iter: I) -> Self {
        Self { iter, filter }
    }
}

impl<'a, F: RowFilter, I: Iterator<Item = Result<RowRef<'a>>>> Iterator for ApplyFilter<F, I> {
    type Item = Result<RowRef<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        for row in &mut self.iter {
            match row {
                Err(err) => return Some(Err(err)),
                Ok(row) if self.filter.filter(&row) => return Some(Ok(row)),
                Ok(_) => {}
            }
        }
        None
    }
}

pub type TableScanIter<'a> = ErrInto<table::TableScanIter<'a>, DatastoreError>;
type ScanFilterTx<'a, F> = ApplyFilter<F, TableScanIter<'a>>;
pub type IterByColRangeTx<'a, R> =
    ScanOrIndex<ScanFilterTx<'a, RangeOnColumn<R>>, ErrInto<table::IndexScanRangeIter<'a>, DatastoreError>>;
pub type IterByColEqTx<'a, 'r> =
    ScanOrIndex<ScanFilterTx<'a, EqOnColumn<'r>>, ErrInto<table::IndexScanPointIter<'a>, DatastoreError>>;

type ScanFilterMutTx<'a, F> = ApplyFilter<F, IterMutTx<'a>>;
pub type IterByColRangeMutTx<'a, R> = ScanOrIndex<ScanFilterMutTx<'a, RangeOnColumn<R>>, IndexScanRanged<'a>>;
pub type IterByColEqMutTx<'a, 'r> = ScanOrIndex<ScanFilterMutTx<'a, EqOnColumn<'r>>, IndexScanPoint<'a>>;

/// An iterator that either scans or index scans.
pub enum ScanOrIndex<S, I> {
    /// When the column in question does not have an index.
    Scan(S),

    /// When the column has an index.
    Index(I),
}

impl<R, I, Idx> ScanOrIndex<ApplyFilter<RangeOnColumn<R>, I>, Idx> {
    /// Returns a scan that applies a `RangeOnColumn` filter to `iter`.
    pub(super) fn scan_range(cols: ColList, range: R, iter: I) -> Self {
        Self::Scan(ApplyFilter::new(RangeOnColumn { cols, range }, iter))
    }
}

impl<'r, I, Idx> ScanOrIndex<ApplyFilter<EqOnColumn<'r>, I>, Idx> {
    /// Returns a scan that applies a `EqOnColumn` filter to `iter`.
    pub(super) fn scan_eq(cols: ColList, val: &'r AlgebraicValue, iter: I) -> Self {
        Self::Scan(ApplyFilter::new(EqOnColumn { cols, val }, iter))
    }
}

impl<'a, S, I> Iterator for ScanOrIndex<S, I>
where
    S: Iterator<Item = Result<RowRef<'a>>>,
    I: Iterator<Item = Result<RowRef<'a>>>,
{
    type Item = Result<RowRef<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Scan(iter) => iter.next(),
            Self::Index(iter) => iter.next(),
        }
    }
}
