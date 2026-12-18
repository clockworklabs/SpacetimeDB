#[cfg(feature = "execution")]
use super::view_reads::{ViewReadRecorder, ViewReads};
use super::{
    committed_state::{CommitTableForInsertion, CommittedState},
    datastore::{Result, TxMetrics},
    delete_table::DeleteTable,
    state_view::{IterByColEqMutTx, IterByColRangeMutTx, IterMutTx, StateView},
    time::{now_timestamp, Instant},
    tx::TxId,
    tx_state::{IndexIdMap, PendingSchemaChange, TxState, TxTableForInsertion},
    SharedWriteGuard,
};
use crate::system_tables::{StTableCachePolicyFields, StTableCachePolicyRow, ST_TABLE_CACHE_POLICY_ID};
use crate::traits::TxOffset;
use crate::{
    error::ViewError,
    locking_tx_datastore::state_view::{ErrInto, ErrIntoExt},
    system_tables::{
        system_tables, ConnectionIdViaU128, IdentityViaU256, StConnectionCredentialsFields, StConnectionCredentialsRow,
        StViewColumnFields, StViewFields, StViewParamFields, StViewParamRow, StViewSubFields,
        ST_CONNECTION_CREDENTIALS_ID, ST_VIEW_COLUMN_ID, ST_VIEW_ID, ST_VIEW_PARAM_ID, ST_VIEW_SUB_ID,
    },
};
use crate::{
    error::{DatastoreError, IndexError, SequenceError, TableError},
    system_tables::{
        with_sys_table_buf, StClientFields, StClientRow, StColumnAccessorFields, StColumnAccessorRow, StColumnFields,
        StColumnRow, StConstraintFields, StConstraintRow, StEventTableFields, StEventTableRow, StFields as _,
        StInboundMsgFields, StInboundMsgResultStatus, StInboundMsgRow, StInboundStreamFields, StInboundStreamRow,
        StIndexAccessorFields, StIndexAccessorRow, StIndexFields, StIndexRow, StOutboundMsgFields, StOutboundMsgRow,
        StOutboundStreamFields, StOutboundStreamRow, StOutboxFields, StOutboxRow, StRowLevelSecurityFields,
        StRowLevelSecurityRow, StScheduledFields, StScheduledRow, StSequenceFields, StSequenceRow,
        StTableAccessorFields, StTableAccessorRow, StTableFields, StTableRow, SystemTable,
        INITIAL_OUTBOUND_STREAM_ACK_PREFIX, INITIAL_OUTBOUND_STREAM_NEXT_SEQ, ST_CLIENT_ID, ST_COLUMN_ACCESSOR_ID,
        ST_COLUMN_ID, ST_CONSTRAINT_ID, ST_EVENT_TABLE_ID, ST_INBOUND_MSG_ID, ST_INBOUND_STREAM_ID,
        ST_INDEX_ACCESSOR_ID, ST_INDEX_ID, ST_OUTBOUND_MSG_ID, ST_OUTBOUND_STREAM_ID, ST_OUTBOX_ID,
        ST_ROW_LEVEL_SECURITY_ID, ST_SCHEDULED_ID, ST_SEQUENCE_ID, ST_TABLE_ACCESSOR_ID, ST_TABLE_ID,
    },
};
use crate::{execution_context::ExecutionContext, system_tables::StViewColumnRow};
use crate::{execution_context::Workload, system_tables::StViewRow};
use crate::{
    locking_tx_datastore::state_view::ScanOrIndex,
    traits::{InsertFlags, RowTypeForTable, TxData, UpdateFlags},
};
use anyhow::anyhow;
use bytes::Bytes;
use core::{cell::RefCell, iter, ops::RangeBounds};
use itertools::Either;
use rand_core::RngCore;
use rand_xoshiro::Xoshiro128PlusPlus;
use smallvec::SmallVec;
use spacetimedb_data_structures::map::{HashMap, HashSet, IntMap};
#[cfg(feature = "execution")]
use spacetimedb_execution::{dml::MutDatastore, Datastore, DeltaStore, Row};
use spacetimedb_lib::{
    db::auth::StAccess, db::raw_def::v9::RawSql, empty_view_arg_hash_value, metrics::ExecutionMetrics,
    sender_view_arg_hash_value, view_instance_arg_hash_value, ConnectionId, Identity, Timestamp,
};
use spacetimedb_primitives::{
    col_list, ColId, ColList, ColSet, ConstraintId, IndexId, ScheduleId, SequenceId, TableId, ViewId,
};
use spacetimedb_sats::{
    bsatn::to_writer,
    memory_usage::MemoryUsage,
    product,
    raw_identifier::{RawIdentifier, RawNamespacedIdentifier},
    ser::Serialize,
    AlgebraicValue, ProductType, ProductValue,
};
use spacetimedb_schema::schema::TableCachePolicy;
use spacetimedb_schema::{
    def::{ModuleDef, ViewColumnDef, ViewDef, ViewParamDef},
    identifier::{Identifier, NamespacePath, NamespacedIdentifier},
    reducer_name::ReducerName,
    schema::{
        ColumnSchema, ConstraintSchema, IndexSchema, OutboxSchema, RowLevelSecuritySchema, SequenceSchema, TableSchema,
        VIEW_ARG_HASH_COL,
    },
    table_name::TableName,
};
use spacetimedb_table::{
    indexes::{RowPointer, SquashedOffset},
    static_assert_size,
    table::{
        BlobNumBytes, DuplicateError, IndexScanPointIter, IndexScanRangeIter, InsertError, PinnedRow, RowRef, Table,
        TableAndIndex, UniqueConstraintViolation,
    },
    table_index::{IndexCannotSeekRange, IndexKey, IndexSeekRangeResult, PointOrRange, TableIndex},
    tiered::BlobSet,
};
use std::{fmt, marker::PhantomData, sync::Arc, time::Duration};

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct ViewCallInfo {
    pub view_id: ViewId,
    pub arg_hash: AlgebraicValue,
}

impl ViewCallInfo {
    /// A call with no args, to an anonymous view without params.
    pub fn anonymous(view_id: ViewId) -> Self {
        Self {
            view_id,
            arg_hash: MutTxId::anonymous_view_arg_hash(),
        }
    }

    /// A call with no args, to a sender-scoped view without params.
    pub fn sender(view_id: ViewId, sender: Identity) -> Self {
        Self {
            view_id,
            arg_hash: MutTxId::view_arg_hash(sender),
        }
    }

    pub fn from_args(view_id: ViewId, args: &ViewInstanceArgs) -> Self {
        Self {
            view_id,
            arg_hash: view_instance_arg_hash_value(args.sender(), args.args()),
        }
    }
}

impl MemoryUsage for ViewCallInfo {
    fn heap_usage(&self) -> usize {
        self.arg_hash.heap_usage()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ViewInstanceArgs {
    Anonymous { args: ProductValue },
    Sender { sender: Identity, args: ProductValue },
}

impl ViewInstanceArgs {
    /// Builds the variant matching the view's schema-level scope.
    pub fn for_schema(is_anonymous: bool, sender: Identity, args: ProductValue) -> Self {
        if is_anonymous {
            Self::Anonymous { args }
        } else {
            Self::Sender { sender, args }
        }
    }

    pub fn sender(&self) -> Option<Identity> {
        match self {
            Self::Anonymous { .. } => None,
            Self::Sender { sender, .. } => Some(*sender),
        }
    }

    pub fn args(&self) -> &ProductValue {
        match self {
            Self::Anonymous { args } | Self::Sender { args, .. } => args,
        }
    }
}

impl MemoryUsage for ViewInstanceArgs {
    fn heap_usage(&self) -> usize {
        self.args().heap_usage()
    }
}

#[derive(Debug)]
#[cfg_attr(any(test, feature = "test"), derive(Clone))]
pub(super) struct ViewInstanceState {
    pub(super) args: ViewInstanceArgs,
    pub(super) active_subscribers: HashMap<Identity, u64>,
    pub(super) last_used: Timestamp,
}

impl MemoryUsage for ViewInstanceState {
    fn heap_usage(&self) -> usize {
        self.active_subscribers.capacity() * std::mem::size_of::<(Identity, u64)>() + self.args.heap_usage()
    }
}

pub struct ViewCleanupResult {
    pub cleaned: usize,
    pub backlog: bool,
}

impl ViewInstanceState {
    fn new(args: ViewInstanceArgs, last_used: Timestamp) -> Self {
        Self {
            args,
            active_subscribers: HashMap::default(),
            last_used,
        }
    }
}

#[derive(Default)]
pub(super) struct ViewInstanceDelta {
    pub(super) subscriber_counts: HashMap<Identity, u64>,
    pub(super) last_used: Option<Timestamp>,
}

pub(super) enum ViewInstanceChange {
    Created(ViewInstanceState),
    Updated(ViewInstanceDelta),
    Deleted,
}

impl ViewInstanceChange {
    fn set_subscriber_count(&mut self, subscriber: Identity, count: u64) {
        match self {
            Self::Created(state) => {
                if count == 0 {
                    state.active_subscribers.remove(&subscriber);
                } else {
                    state.active_subscribers.insert(subscriber, count);
                }
            }
            Self::Updated(delta) => {
                // Keep zero overrides to hide subscribers still present in committed state.
                delta.subscriber_counts.insert(subscriber, count);
            }
            Self::Deleted => unreachable!("get_or_create_change_mut must precede field updates"),
        }
    }

    fn set_last_used(&mut self, last_used: Timestamp) {
        match self {
            Self::Created(state) => state.last_used = last_used,
            Self::Updated(delta) => delta.last_used = Some(last_used),
            Self::Deleted => unreachable!("get_or_create_change_mut must precede field updates"),
        }
    }
}

struct EffectiveViewInstance<'a> {
    base: &'a ViewInstanceState,
    delta: Option<&'a ViewInstanceDelta>,
}

impl<'a> EffectiveViewInstance<'a> {
    /// Combines committed state with this transaction's pending change for one call.
    /// `committed` must be `Some` when `change` is `Updated`.
    fn resolve(committed: Option<&'a ViewInstanceState>, change: Option<&'a ViewInstanceChange>) -> Option<Self> {
        match change {
            Some(ViewInstanceChange::Created(state)) => Some(Self {
                base: state,
                delta: None,
            }),
            Some(ViewInstanceChange::Updated(delta)) => Some(Self {
                base: committed.expect("updated view instance must have committed state"),
                delta: Some(delta),
            }),
            Some(ViewInstanceChange::Deleted) => None,
            None => committed.map(|base| Self { base, delta: None }),
        }
    }

    fn has_subscribers(&self) -> bool {
        let mut active_identities = self.base.active_subscribers.len();
        if let Some(delta) = self.delta {
            // Count membership changes, not changes to reference counts.
            for (identity, count) in &delta.subscriber_counts {
                let was_active = self.base.active_subscribers.contains_key(identity);
                let is_active = *count > 0;
                match (was_active, is_active) {
                    (false, true) => active_identities += 1,
                    (true, false) => active_identities -= 1,
                    _ => {}
                }
            }
        }
        active_identities > 0
    }

    fn subscriber_count(&self, identity: &Identity) -> u64 {
        self.delta
            .and_then(|delta| delta.subscriber_counts.get(identity))
            .copied()
            .unwrap_or_else(|| self.base.active_subscribers.get(identity).copied().unwrap_or(0))
    }

    fn args(&self) -> &'a ViewInstanceArgs {
        &self.base.args
    }

    fn last_used(&self) -> Timestamp {
        self.delta
            .and_then(|delta| delta.last_used)
            .unwrap_or(self.base.last_used)
    }
}

/// Transaction-local overlay for materialized view lifecycle state.
///
/// Created instances own their state and are mutated in place. Updates to committed
/// instances store only changed fields and replacement counts for touched identities;
/// a zero count hides a committed subscriber. Deleted entries hide entire instances.
/// Missing entries leave committed state unchanged.
#[derive(Default)]
pub(super) struct ViewInstanceTxState {
    changes: HashMap<ViewCallInfo, ViewInstanceChange>,
}

impl ViewInstanceTxState {
    fn get<'a>(
        &'a self,
        committed_state: &'a CommittedState,
        call: &ViewCallInfo,
    ) -> Option<EffectiveViewInstance<'a>> {
        EffectiveViewInstance::resolve(committed_state.view_instance(call), self.changes.get(call))
    }

    /// Retrieves or creates a writable pending change for `call`, recreating deleted instances.
    /// `args` must match the supplied call key and remain fixed for an instance's lifetime.
    /// Arguments and timestamp initialize new instances; existing fields are left unchanged.
    fn get_or_create_change_mut(
        &mut self,
        committed_state: &CommittedState,
        call: ViewCallInfo,
        args: ViewInstanceArgs,
        last_used: Timestamp,
    ) -> &mut ViewInstanceChange {
        use spacetimedb_data_structures::map::hash_map::Entry;

        match self.changes.entry(call) {
            Entry::Occupied(entry) => {
                let change = entry.into_mut();
                if matches!(change, ViewInstanceChange::Deleted) {
                    // Recreation must not inherit the deleted instance's committed subscribers.
                    *change = ViewInstanceChange::Created(ViewInstanceState::new(args, last_used));
                }
                change
            }
            Entry::Vacant(entry) => {
                let change = if committed_state.view_instance(entry.key()).is_some() {
                    ViewInstanceChange::Updated(ViewInstanceDelta::default())
                } else {
                    ViewInstanceChange::Created(ViewInstanceState::new(args, last_used))
                };
                entry.insert(change)
            }
        }
    }

    /// Retrieves a writable pending change for `call` if it has an instance.
    /// Unlike `get_or_create_change_mut`, this never creates or recreates an instance, so it takes no `args`.
    fn get_change_mut(
        &mut self,
        committed_state: &CommittedState,
        call: ViewCallInfo,
    ) -> Option<&mut ViewInstanceChange> {
        use spacetimedb_data_structures::map::hash_map::Entry;

        match self.changes.entry(call) {
            Entry::Occupied(entry) => match entry.into_mut() {
                ViewInstanceChange::Deleted => None,
                change => Some(change),
            },
            Entry::Vacant(entry) => {
                if committed_state.view_instance(entry.key()).is_some() {
                    Some(entry.insert(ViewInstanceChange::Updated(ViewInstanceDelta::default())))
                } else {
                    None
                }
            }
        }
    }

    fn remove(&mut self, call: ViewCallInfo) {
        self.changes.insert(call, ViewInstanceChange::Deleted);
    }

    fn active_view_calls_for_subscriber(
        &self,
        committed_state: &CommittedState,
        subscriber: Identity,
    ) -> HashSet<ViewCallInfo> {
        let mut calls = committed_state.active_view_calls_for_subscriber(subscriber);
        for call in self.changes.keys() {
            let active = self
                .get(committed_state, call)
                .is_some_and(|state| state.subscriber_count(&subscriber) > 0);
            if active {
                calls.insert(call.clone());
            } else {
                calls.remove(call);
            }
        }
        calls
    }

    pub(super) fn into_changes(self) -> HashMap<ViewCallInfo, ViewInstanceChange> {
        self.changes
    }
}

/// The most index keys a view may record on one table before the table is recorded as a full table scan.
/// This bounds read-set memory and refresh cost for views that fan out.
#[cfg(feature = "execution")]
pub const MAX_VIEW_POINTS_PER_TABLE: usize = 1_000;

/// A data structure for tracking the database rows/keys that are read by views
#[derive(Default)]
#[cfg_attr(any(test, feature = "test"), derive(Clone))]
pub struct ViewReadSets {
    tables: IntMap<TableId, TableReadSet>,
    /// The dependencies of each call. Used to remove a call's read set without scanning `tables`.
    by_call: HashMap<ViewCallInfo, HashSet<ReadKey>>,
    replacements: HashSet<ViewCallInfo>,
    view_removals: HashSet<ViewId>,
    removals: HashSet<ViewCallInfo>,
}

#[cfg(test)]
pub(super) type ViewDependency = (ViewCallInfo, TableId, Option<(ColList, AlgebraicValue)>);

#[derive(PartialEq, Eq, Hash)]
#[cfg_attr(any(test, feature = "test"), derive(Clone))]
enum ReadKey {
    Table(TableId),
    Point(TableId, ColList, AlgebraicValue),
}

impl MemoryUsage for ReadKey {
    fn heap_usage(&self) -> usize {
        match self {
            Self::Table(_) => 0,
            Self::Point(_, cols, key) => cols.heap_usage() + key.heap_usage(),
        }
    }
}

impl MemoryUsage for ViewReadSets {
    fn heap_usage(&self) -> usize {
        let Self {
            tables,
            by_call,
            replacements,
            view_removals,
            removals,
        } = self;
        tables.heap_usage()
            + by_call.heap_usage()
            + replacements.heap_usage()
            + view_removals.heap_usage()
            + removals.heap_usage()
    }
}

impl ViewReadSets {
    /// Returns whether there are no read sets recorded.
    pub fn is_empty(&self) -> bool {
        self.tables.is_empty()
            && self.replacements.is_empty()
            && self.view_removals.is_empty()
            && self.removals.is_empty()
    }

    /// Returns the views that perform a full scan of this table
    pub fn views_for_table_scan(&self, table_id: &TableId) -> impl Iterator<Item = &ViewCallInfo> + use<'_> {
        self.tables
            .get(table_id)
            .into_iter()
            .flat_map(TableReadSet::views_for_table_scan)
    }

    /// Record that a view performs a full scan of this table
    pub fn insert_full_table_scan(&mut self, table_id: TableId, call: ViewCallInfo) {
        self.tables.entry(table_id).or_default().insert_table_scan(call.clone());
        self.by_call.entry(call).or_default().insert(ReadKey::Table(table_id));
    }

    /// Record that `call` was successfully materialized in this transaction.
    ///
    /// On commit, the committed read set for this exact view call should be replaced
    /// by the dependencies recorded in this transaction.
    pub fn replace_view_read_set(&mut self, call: ViewCallInfo) {
        self.replacements.insert(call);
    }

    /// Removes keys for `view_id` from the read set.
    pub fn remove_view(&mut self, view_id: ViewId) {
        self.tables.retain(|_, readset| {
            readset.remove_view(view_id);
            !readset.is_empty()
        });
        self.by_call.retain(|call, _| call.view_id != view_id);
    }

    /// On commit, removes keys for `call` from the committed read set.
    pub fn remove_view_on_commit(&mut self, call: ViewCallInfo) {
        self.removals.insert(call);
    }

    /// On commit, removes all keys for `view_id` from the committed read set.
    pub fn remove_view_id_on_commit(&mut self, view_id: ViewId) {
        self.view_removals.insert(view_id);
    }

    /// Removes keys for exactly `call` from the read set.
    fn remove_view_call(&mut self, call: &ViewCallInfo) {
        let Some(keys) = self.by_call.remove(call) else {
            return;
        };
        for key in keys {
            let (ReadKey::Table(table_id) | ReadKey::Point(table_id, ..)) = key;
            let removed = match self.tables.get_mut(&table_id) {
                Some(readset) => {
                    let removed = readset.remove_read(call, key);
                    if readset.is_empty() {
                        self.tables.remove(&table_id);
                    }
                    removed
                }
                None => false,
            };
            debug_assert!(
                removed,
                "`by_call` has a dependency of {call:?} on {table_id:?} missing from `tables`"
            );
        }
    }

    /// Merge or union read sets together
    pub fn merge(&mut self, readset: Self) {
        for view_id in readset.view_removals {
            self.remove_view(view_id);
        }

        for call in readset.removals {
            self.remove_view_call(&call);
        }

        for call in readset.replacements {
            self.remove_view_call(&call);
        }

        for (table_id, rs) in readset.tables {
            self.tables.entry(table_id).or_default().merge(rs);
        }

        for (call, keys) in readset.by_call {
            self.by_call.entry(call).or_default().extend(keys);
        }
    }

    /// Record that a view reads a specific index key
    pub fn insert_index_scan(&mut self, table_id: TableId, cols: ColList, proj: AlgebraicValue, call: ViewCallInfo) {
        let table_readset = self.tables.entry(table_id).or_default();
        table_readset.insert_index_scan(cols.clone(), proj.clone(), call.clone());
        self.by_call
            .entry(call)
            .or_default()
            .insert(ReadKey::Point(table_id, cols, proj));
    }

    /// Returns the (call, dependency) pairs in `tables` and in `by_call`, which should be the same.
    /// A dependency is a table plus, for an index read, its columns and key.
    #[cfg(test)]
    pub(super) fn dependencies(&self) -> (Vec<ViewDependency>, Vec<ViewDependency>) {
        let mut in_tables = Vec::new();
        for (&table_id, t) in &self.tables {
            in_tables.extend(t.table_scans.iter().map(|call| (call.clone(), table_id, None)));
            for (cols, keys) in &t.index_reads {
                for (key, calls) in keys {
                    in_tables.extend(
                        calls
                            .iter()
                            .map(|call| (call.clone(), table_id, Some((cols.clone(), key.clone())))),
                    );
                }
            }
        }
        let in_by_call = self
            .by_call
            .iter()
            .flat_map(|(call, keys)| {
                keys.iter().map(|key| match key {
                    ReadKey::Table(table_id) => (call.clone(), *table_id, None),
                    ReadKey::Point(table_id, cols, key) => (call.clone(), *table_id, Some((cols.clone(), key.clone()))),
                })
            })
            .collect();
        (in_tables, in_by_call)
    }

    /// Returns the views that index seek on the given row pointer
    pub fn views_for_index_seek<'a>(
        &'a self,
        table_id: &TableId,
        row_ptr: RowRef<'a>,
    ) -> impl Iterator<Item = &'a ViewCallInfo> + use<'a> {
        self.tables
            .get(table_id)
            .into_iter()
            .flat_map(move |ts| ts.views_for_index_seek(row_ptr.clone()))
    }
}

type IndexKeyReadSet = HashMap<AlgebraicValue, HashSet<ViewCallInfo>>;
type IndexColReadSet = HashMap<ColList, IndexKeyReadSet>;

/// A table-level read set for views
#[derive(Default)]
#[cfg_attr(any(test, feature = "test"), derive(Clone))]
struct TableReadSet {
    table_scans: HashSet<ViewCallInfo>,
    index_reads: IndexColReadSet,
}

impl MemoryUsage for TableReadSet {
    fn heap_usage(&self) -> usize {
        let Self {
            table_scans,
            index_reads,
        } = self;
        table_scans.heap_usage() + index_reads.heap_usage()
    }
}

impl TableReadSet {
    /// Record that this view performs a full scan of this read set's table
    fn insert_table_scan(&mut self, call: ViewCallInfo) {
        self.table_scans.insert(call);
    }

    /// Returns the views that perform a full scan of this read set's table
    fn views_for_table_scan(&self) -> impl Iterator<Item = &ViewCallInfo> {
        self.table_scans.iter()
    }

    /// Record that a view reads a specific index key for this table
    fn insert_index_scan(&mut self, cols: ColList, key: AlgebraicValue, call: ViewCallInfo) {
        let key_map = self.index_reads.entry(cols).or_default();
        key_map.entry(key).or_default().insert(call);
    }

    /// Returns the views that index seek on the given row pointer (for this table)
    fn views_for_index_seek<'a>(&'a self, row: RowRef<'a>) -> impl Iterator<Item = &'a ViewCallInfo> + use<'a> {
        self.index_reads.iter().flat_map(move |(cols, av_set)| {
            row.project(cols)
                .ok()
                .and_then(|av| av_set.get(&av))
                .into_iter()
                .flat_map(|views| views.iter())
        })
    }

    /// Is this read set empty? (no table scans and no index reads)
    fn is_empty(&self) -> bool {
        self.table_scans.is_empty() && self.index_reads.is_empty()
    }

    /// Removes keys for `view_id` from the read set.
    fn remove_view(&mut self, view_id: ViewId) {
        let matches_call = |call: &ViewCallInfo| call.view_id == view_id;

        // Remove from table_scans
        self.table_scans.retain(|call| !matches_call(call));

        // Remove from index_reads
        self.index_reads.retain(|_cols, key_map| {
            key_map.retain(|_key, views| {
                views.retain(|call| !matches_call(call));
                !views.is_empty()
            });
            !key_map.is_empty()
        });
    }

    /// Removes one dependency of `call` from this table's read set.
    /// Returns whether `call` had that dependency.
    fn remove_read(&mut self, call: &ViewCallInfo, key: ReadKey) -> bool {
        match key {
            ReadKey::Table(_) => self.table_scans.remove(call),
            ReadKey::Point(_, cols, key) => {
                let Some(key_map) = self.index_reads.get_mut(&cols) else {
                    return false;
                };
                let mut removed = false;
                if let Some(calls) = key_map.get_mut(&key) {
                    removed = calls.remove(call);
                    if calls.is_empty() {
                        key_map.remove(&key);
                    }
                }
                if key_map.is_empty() {
                    self.index_reads.remove(&cols);
                }
                removed
            }
        }
    }

    /// Merge (union) another table read set into this one
    fn merge(&mut self, other: TableReadSet) {
        // merge table scans
        self.table_scans.extend(other.table_scans);

        // merge index reads: for each cols, for each av, extend the view set
        for (cols, other_av_set) in other.index_reads {
            let av_set = self.index_reads.entry(cols).or_default();
            for (av, other_views) in other_av_set {
                av_set.entry(av).or_default().extend(other_views);
            }
        }
    }
}

#[derive(Clone, Debug)]
/// The type of operation being performed against the datastore.
pub enum FuncCallType {
    Reducer,
    Procedure,
    View(ViewCallInfo),
}

/// Represents a Mutable transaction. Holds locks for its duration
///
/// The initialization of this struct is sensitive because improper
/// handling can lead to deadlocks. Therefore, it is strongly recommended to use
/// `Locking::begin_mut_tx()` for instantiation to ensure safe acquisition of locks.
pub struct MutTxId {
    pub(super) tx_state: TxState,
    pub(super) committed_state_write_lock: SharedWriteGuard<CommittedState>,
    pub(super) lock_wait_time: Duration,
    pub(super) read_sets: ViewReadSets,
    pub(super) view_instances: ViewInstanceTxState,
    // TODO(cloutiertyler): The below were made `pub` for the datastore split. We should
    // make these private again.
    pub timer: Instant,
    pub ctx: ExecutionContext,
    pub metrics: ExecutionMetrics,
    // Marks `MutTxId` as `!Send` by embedding a non-`Send` type.
    pub(crate) _not_send: PhantomData<std::rc::Rc<()>>,
}

impl fmt::Debug for MutTxId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MutTxId").finish_non_exhaustive()
    }
}

// The transaction-local blob map is inline to avoid an allocation when empty.
// Grew by 32 bytes for `ViewReadSets::by_call`.
static_assert_size!(MutTxId, 576);

impl MutTxId {
    /// Record that a view performs a table scan in this transaction's read set
    pub fn record_table_scan(&mut self, op: &FuncCallType, table_id: TableId) {
        if let FuncCallType::View(view) = op {
            self.read_sets.insert_full_table_scan(table_id, view.clone());
        }
    }

    /// Record that a view reads the rows of `table_id` whose column `col` is `value`, so that the view
    /// is re-evaluated only when such a row changes.
    pub fn record_column_eq(&mut self, op: &FuncCallType, table_id: TableId, col: ColId, value: AlgebraicValue) {
        if let FuncCallType::View(view) = op {
            self.read_sets
                .insert_index_scan(table_id, col.into(), value, view.clone());
        }
    }

    /// Replace the committed read set for `call` with the read set recorded in this transaction.
    ///
    /// This is transaction-local state. If the transaction rolls back, the committed read set is
    /// left unchanged.
    pub fn replace_view_read_set(&mut self, call: ViewCallInfo) {
        self.read_sets.replace_view_read_set(call);
    }

    /// Record that a view performs a ranged index scan in this transaction's read set.
    #[inline]
    pub fn record_index_scan_range(
        &mut self,
        op: &FuncCallType,
        table_id: TableId,
        index_id: IndexId,
        // The point that was scanned, if any.
        // Otherwise this was a range scan
        // and we'll conservatively record this as a full table scan.
        point: Option<IndexKey<'_>>,
    ) {
        if let FuncCallType::View(view) = op {
            self.record_index_scan_range_inner(view, table_id, index_id, point);
        };
    }

    // This is cold as we don't want it to be inlined in case it doesn't end up getting called.
    // This previously showed up in flamegraphs.
    #[cold]
    #[inline(never)]
    pub fn record_index_scan_range_inner(
        &mut self,
        view: &ViewCallInfo,
        table_id: TableId,
        index_id: IndexId,
        point: Option<IndexKey<'_>>,
    ) {
        if let Some(point) = point {
            // We got a precise index seek.
            self.record_index_scan_point_inner(view, table_id, index_id, point);
        } else {
            // Everything else is treated as a table scan.
            self.read_sets.insert_full_table_scan(table_id, view.clone());
        }
    }

    /// Record that a view performs a point index scan in this transaction's read set.
    #[inline]
    pub fn record_index_scan_point(
        &mut self,
        op: &FuncCallType,
        table_id: TableId,
        index_id: IndexId,
        point: IndexKey<'_>,
    ) {
        if let FuncCallType::View(view) = op {
            self.record_index_scan_point_inner(view, table_id, index_id, point);
        };
    }

    // This is cold as we don't want it to be inlined in case it doesn't end up getting called.
    // This previously showed up in flamegraphs.
    #[cold]
    fn record_index_scan_point_inner(
        &mut self,
        view: &ViewCallInfo,
        table_id: TableId,
        index_id: IndexId,
        point: IndexKey<'_>,
    ) {
        // Fetch index metadata
        let Some((_, idx, _)) = self.get_table_and_index(index_id) else {
            return;
        };

        let idx = idx.index();
        let cols = idx.indexed_columns().clone();
        let point = idx.key_into_algebraic_value(point);
        self.read_sets.insert_index_scan(table_id, cols, point, view.clone());
    }

    /// Runs `f` with a [`ViewReadRecorder`] and adds the reads it made to `call`'s read set.
    #[cfg(feature = "execution")]
    pub fn with_view_reads<R>(&mut self, call: &ViewCallInfo, f: impl FnOnce(&ViewReadRecorder<'_>) -> R) -> R {
        self.with_view_reads_capped(call, MAX_VIEW_POINTS_PER_TABLE, f)
    }

    #[cfg(feature = "execution")]
    pub(super) fn with_view_reads_capped<R>(
        &mut self,
        call: &ViewCallInfo,
        max_points_per_table: usize,
        f: impl FnOnce(&ViewReadRecorder<'_>) -> R,
    ) -> R {
        let recorder = ViewReadRecorder::new(self, max_points_per_table);
        let result = f(&recorder);

        let ViewReads { tables, points } = recorder.into_reads();
        for table_id in tables {
            self.read_sets.insert_full_table_scan(table_id, call.clone());
        }
        for (table_id, points) in points {
            for (index_id, point) in points {
                match self.get_table_and_index(index_id) {
                    Some((_, idx, _)) => {
                        let cols = idx.index().indexed_columns().clone();
                        self.read_sets.insert_index_scan(table_id, cols, point, call.clone());
                    }
                    // The index was just scanned, so this shouldn't happen, but never drop a read.
                    None => self.read_sets.insert_full_table_scan(table_id, call.clone()),
                }
            }
        }

        result
    }

    /// Returns the views whose read sets overlaps with this transaction's write set
    pub fn views_for_refresh(&self) -> Result<impl Iterator<Item = &ViewCallInfo> + '_> {
        // Return early if there are no views.
        // This is profitable as the method is also called for reducers.
        if self.committed_state_write_lock.has_no_views_for_table_scans() {
            return Ok(Either::Left(iter::empty()));
        }

        let mut res = self
            .tx_state
            .insert_tables
            .keys()
            .filter(|table_id| !self.tx_state.delete_tables.contains_key(table_id))
            .chain(self.tx_state.delete_tables.keys())
            .flat_map(|table_id| self.committed_state_write_lock.views_for_table_scan(table_id))
            .collect::<HashSet<_>>();

        // Include views that perform precise index seeks.
        let mut process_views = |table_id: &_, row_ref| {
            for view_call in self.committed_state_write_lock.views_for_index_seek(table_id, row_ref) {
                res.insert(view_call);
            }
        };

        for (table_id, deleted_table) in &self.tx_state.delete_tables {
            let (table, blob_store, _) = self
                .committed_state_write_lock
                .get_table_and_blob_store(*table_id)
                .expect("table must exist in committed state for deleted table");

            if table.indexes.is_empty() {
                continue;
            }

            for ptr in deleted_table.iter() {
                if let Some(row_ref) = table.get_row_ref(blob_store, ptr)? {
                    process_views(table_id, row_ref);
                }
            }
        }

        for (table_id, inserted_table) in &self.tx_state.insert_tables {
            let (table, ..) = self
                .committed_state_write_lock
                .get_table_and_blob_store(*table_id)
                .expect("table must exist in committed state for inserted table");

            if table.indexes.is_empty() {
                continue;
            }

            let blob_store = &self.tx_state.blob_store;
            for row_ref in inserted_table.scan_rows(blob_store) {
                process_views(table_id, row_ref?);
            }
        }
        Ok(Either::Right(res.into_iter()))
    }
    /// Removes keys for `view_id` from the committed read set on commit.
    /// Used for dropping views in an auto-migration.
    pub fn drop_view_from_committed_read_set(&mut self, view_id: ViewId) {
        self.read_sets.remove_view_id_on_commit(view_id)
    }

    /// Removes a specific view call from the committed read set on commit.
    pub fn drop_view_call_from_committed_read_set(&mut self, call: ViewCallInfo) {
        self.read_sets.remove_view_on_commit(call)
    }
}

#[cfg(feature = "execution")]
impl Datastore for MutTxId {
    type TableIter<'a>
        = ErrInto<IterMutTx<'a>, anyhow::Error>
    where
        Self: 'a;

    type RangeIndexIter<'a>
        = ErrInto<IndexScanRanged<'a>, anyhow::Error>
    where
        Self: 'a;

    type PointIndexIter<'a>
        = ErrInto<IndexScanPoint<'a>, anyhow::Error>
    where
        Self: 'a;

    fn row_count(&self, table_id: TableId) -> u64 {
        self.table_row_count(table_id).unwrap_or_default()
    }

    fn table_scan<'a>(&'a self, table_id: TableId) -> anyhow::Result<Self::TableIter<'a>> {
        Ok(self.iter(table_id)?.err_into())
    }

    fn index_scan_range<'a>(
        &'a self,
        table_id: TableId,
        index_id: IndexId,
        range: &impl RangeBounds<AlgebraicValue>,
    ) -> anyhow::Result<Self::RangeIndexIter<'a>> {
        // Extract the table id, and commit/tx indices.
        let (_, commit_index, tx_index) = self
            .get_table_and_index(index_id)
            .ok_or_else(|| IndexError::NotFound(index_id))?;

        Self::index_scan_range_via_algebraic_value(&self.tx_state, table_id, tx_index, commit_index, range)
            .map(ErrInto::new)
            .map_err(|IndexCannotSeekRange| IndexError::IndexCannotSeekRange(index_id).into())
    }

    fn index_scan_point<'a>(
        &'a self,
        table_id: TableId,
        index_id: IndexId,
        point: &AlgebraicValue,
    ) -> anyhow::Result<Self::PointIndexIter<'a>> {
        // Extract the table id, and commit/tx indices.
        let (_, commit_index, tx_index) = self
            .get_table_and_index(index_id)
            .ok_or_else(|| IndexError::NotFound(index_id))?;

        let point = commit_index.index().key_from_algebraic_value(point);
        Ok(Self::index_scan_point_inner(&self.tx_state, table_id, tx_index, commit_index, &point).err_into())
    }
}

/// Note, deltas are evaluated using read-only transactions, not mutable ones.
/// Nevertheless this contract is still required for query evaluation.
#[cfg(feature = "execution")]
impl DeltaStore for MutTxId {
    fn num_inserts(&self, _: TableId) -> usize {
        0
    }

    fn num_deletes(&self, _: TableId) -> usize {
        0
    }

    fn inserts_for_table(&self, _: TableId) -> Option<std::slice::Iter<'_, ProductValue>> {
        None
    }

    fn deletes_for_table(&self, _: TableId) -> Option<std::slice::Iter<'_, ProductValue>> {
        None
    }

    /// Subscriptions are currently evaluated using read-only transactions.
    /// Hence this will never be called on a mutable transaction.
    fn index_scan_range_for_delta(
        &self,
        _: TableId,
        _: IndexId,
        _: spacetimedb_lib::query::Delta,
        _: impl RangeBounds<AlgebraicValue>,
    ) -> impl Iterator<Item = Row<'_>> {
        std::iter::empty()
    }

    /// Subscriptions are currently evaluated using read-only transactions.
    /// Hence this will never be called on a mutable transaction.
    fn index_scan_point_for_delta(
        &self,
        _: TableId,
        _: IndexId,
        _: spacetimedb_lib::query::Delta,
        _: &AlgebraicValue,
    ) -> impl Iterator<Item = Row<'_>> {
        std::iter::empty()
    }
}

#[cfg(feature = "execution")]
impl MutDatastore for MutTxId {
    fn insert_product_value(&mut self, table_id: TableId, row: &ProductValue) -> anyhow::Result<bool> {
        Ok(match self.insert_via_serialize_bsatn(table_id, row)?.1 {
            RowRefInsertion::Inserted(_) => true,
            RowRefInsertion::Existed(_) => false,
        })
    }

    fn delete_product_value(&mut self, table_id: TableId, row: &ProductValue) -> anyhow::Result<bool> {
        Ok(self.delete_by_row_value(table_id, row)?)
    }
}

impl MutTxId {
    /// Push a pending schema change.
    fn push_schema_change(&mut self, change: PendingSchemaChange) {
        self.tx_state.pending_schema_changes.push(change);
    }

    /// Get the list of current pending schema changes, for testing.
    #[cfg(any(test, feature = "test"))]
    pub fn pending_schema_changes(&self) -> &[PendingSchemaChange] {
        &self.tx_state.pending_schema_changes
    }

    /// Deletes all the rows in table with `table_id`
    /// where the column with `col_pos` equals `value`.
    fn delete_col_eq(&mut self, table_id: TableId, col_pos: ColId, value: &AlgebraicValue) -> Result<()> {
        let rows = self.iter_by_col_eq(table_id, col_pos, value)?;
        let ptrs_to_delete = rows
            .map(|row_ref| row_ref.map(|row_ref| row_ref.pointer()))
            .collect::<Result<Vec<_>>>()?;

        for ptr in ptrs_to_delete {
            // TODO(error-handling,bikeshedding): Consider correct failure semantics here.
            // We can't really roll back the operation,
            // but we could conceivably attempt all the deletions rather than stopping at the first error.
            self.delete(table_id, ptr)?;
        }

        Ok(())
    }

    /// Create a backing table for a view and update the system tables.
    ///
    /// Requires:
    /// - Everything [`Self::create_table`] requires.
    ///
    /// Ensures:
    /// - Everything [`Self::create_table`] ensures.
    /// - The returned [`ViewId`] is unique and not [`ViewId::SENTINEL`].
    /// - All view metadata maintained by the datastore is created atomically
    pub fn create_view(&mut self, module_def: &ModuleDef, view_def: &ViewDef) -> Result<(ViewId, TableId)> {
        let table_schema = TableSchema::from_view_def_for_datastore(module_def, view_def);
        let table_id = self.create_table(table_schema)?;

        let ViewDef {
            name,
            param_columns,
            return_columns,
            ..
        } = view_def;

        let view_name: RawNamespacedIdentifier = RawIdentifier::from(name.clone()).into();

        // `create_table` inserts into `st_view` and updates the table schema.
        let view_id = self
            .view_id_from_name(&view_name)?
            .ok_or(ViewError::NotFound(view_name))?;

        self.insert_into_st_view_param(view_id, param_columns)?;
        self.insert_into_st_view_column(view_id, return_columns)?;

        self.committed_state_write_lock.ephemeral_tables.insert(table_id);

        Ok((view_id, table_id))
    }

    /// Like [`create_view`] but registers the view under `name_prefix + view_def.name`
    /// (e.g. `"lib.library_view"`), using `owning_def` for type resolution.
    ///
    /// The canonical `view_def.name` is used (not `accessor_name`) so that submodule views
    /// follow the same convention as root views ([`Self::create_view`]) and match the keys
    /// used by `ModuleDef::view_by_name_with_global_fn_ptr` and the auto-migrate plan.
    ///
    /// Used for submodule views whose canonical names are dot-namespaced.
    pub fn create_view_with_prefix(
        &mut self,
        owning_def: &ModuleDef,
        view_def: &ViewDef,
        name_prefix: &NamespacePath,
    ) -> Result<(ViewId, TableId)> {
        let mut table_schema = TableSchema::from_view_def_for_datastore(owning_def, view_def);
        let full_view_name = name_prefix.join(view_def.name.clone());
        table_schema.table_name = TableName::from(full_view_name.clone());

        // Namespace the alias rather than dropping it: a bare accessor name would collide
        // when two mounts have views with the same local name, but discarding it loses the
        // mapping codegen needs.
        table_schema.alias = table_schema.alias.map(|alias| name_prefix.join_namespaced(&alias));

        // Prefix index and constraint names so they remain globally unique across mounts.
        for index in &mut table_schema.indexes {
            index.index_name = name_prefix.join_raw(&index.index_name);
        }
        for constraint in &mut table_schema.constraints {
            constraint.constraint_name = name_prefix.join_raw(&constraint.constraint_name);
        }

        let table_id = self.create_table(table_schema)?;

        let view_name = RawNamespacedIdentifier::from(full_view_name);
        let view_id = self
            .view_id_from_name(&view_name)?
            .ok_or(ViewError::NotFound(view_name))?;

        self.insert_into_st_view_param(view_id, &view_def.param_columns)?;
        self.insert_into_st_view_column(view_id, &view_def.return_columns)?;

        self.committed_state_write_lock.ephemeral_tables.insert(table_id);

        Ok((view_id, table_id))
    }

    /// Drop the backing table of a view and update the system tables.
    pub fn drop_view(&mut self, view_id: ViewId) -> Result<()> {
        let st_view_row = self.lookup_st_view(view_id)?;
        // Drop the view's metadata
        self.drop_st_view(view_id)?;
        self.drop_st_view_param(view_id)?;
        self.drop_st_view_column(view_id)?;
        self.drop_st_view_sub(view_id)?;
        let calls = self
            .effective_view_instances_for_view(view_id)
            .map(|(call, _)| call.clone())
            .collect::<Vec<_>>();
        for call in calls {
            self.view_instances.remove(call);
        }
        self.drop_view_from_committed_read_set(view_id);

        // Drop the view's backing table if materialized
        if let StViewRow {
            table_id: Some(table_id),
            ..
        } = st_view_row
        {
            return self.drop_table(table_id);
        };

        Ok(())
    }

    /// Create a table.
    ///
    /// Requires:
    /// - All system IDs in the `table_schema` must be set to `SENTINEL`.
    /// - All names in the `table_schema` must be unique among named entities in the database.
    /// - System tables must use `TableCachePolicy::RequiredInMemory`.
    ///
    /// Ensures:
    /// - An in-memory insert table is created for the transaction, allowing the transaction to insert rows into the table.
    /// - The table metadata is inserted into the system tables.
    /// - The returned ID is unique and not `TableId::SENTINEL`.
    pub fn create_table(&mut self, mut table_schema: TableSchema) -> Result<TableId> {
        assert!(
            table_schema.table_type != spacetimedb_lib::db::auth::StTableType::System
                || table_schema.cache_policy == TableCachePolicy::RequiredInMemory,
            "system tables must remain in memory"
        );
        let matching_system_table_schema = system_tables().iter().find(|s| **s == table_schema).cloned();
        if table_schema.table_id != TableId::SENTINEL && matching_system_table_schema.is_none() {
            return Err(anyhow::anyhow!("`table_id` must be `TableId::SENTINEL` in `{table_schema:#?}`").into());
            // checks for children are performed in the relevant `create_...` functions.
        }

        let table_name = table_schema.table_name.clone();
        log::trace!("TABLE CREATING: {table_name}");

        // Insert the table row into `st_tables`
        // NOTE: Because `st_tables` has a unique index on `table_name`, this will
        // fail if the table already exists.
        let row = StTableRow {
            table_id: table_schema.table_id,
            table_name: table_name.clone(),
            table_type: table_schema.table_type,
            table_access: table_schema.table_access,
            table_primary_key: table_schema.primary_key.map(Into::into),
        };
        let table_id = self
            .insert_via_serialize_bsatn(ST_TABLE_ID, &row)?
            .1
            .collapse()
            .read_col(StTableFields::TableId)?;

        table_schema.update_table_id(table_id);
        // Save the policy so recovery knows whether the table's pages can be evicted.
        // The default in-memory policy needs no row.
        if table_schema.cache_policy != TableCachePolicy::RequiredInMemory {
            self.insert_via_serialize_bsatn(
                ST_TABLE_CACHE_POLICY_ID,
                &StTableCachePolicyRow {
                    table_id,
                    policy: table_schema.cache_policy,
                },
            )?;
        }
        self.insert_st_table_accessor(&table_name, table_schema.alias.as_ref())?;

        if let Some(info) = table_schema.view_info.as_mut() {
            info.view_id = self.insert_into_st_view(table_name.clone(), table_id, true, info.is_anonymous)?;
        }

        // Generate the full definition of the table, with the generated indexes, constraints, sequences...

        // Insert the columns into `st_column`.
        self.insert_st_column(&table_name, table_schema.columns())?;

        let schedule = table_schema.schedule.clone();
        let is_event = table_schema.is_event;
        let outbox = table_schema.outbox.clone();
        let mut schema_internal = table_schema;
        // Extract all indexes, constraints, and sequences from the schema.
        // We will add them back later with correct ids.
        let (indices, sequences, constraints) = schema_internal.take_adjacent_schemas();

        // Create the in memory representation of the table
        // NOTE: This should be done before creating the indexes
        // NOTE: This `TableSchema` will be updated when we call `create_...` below.
        //       This allows us to create the indexes, constraints, and sequences with the correct `index_id`, ...
        self.create_table_internal(schema_internal.into());

        // Insert the scheduled table entry into `st_scheduled`
        if let Some(schedule) = schedule {
            let row = StScheduledRow {
                table_id: schedule.table_id,
                schedule_id: schedule.schedule_id,
                schedule_name: schedule.schedule_name,
                reducer_name: schedule.function_name,
                at_column: schedule.at_column,
            };
            let id = self
                .insert_via_serialize_bsatn(ST_SCHEDULED_ID, &row)?
                .1
                .collapse()
                .read_col::<ScheduleId>(StScheduledFields::ScheduleId)?;
            let ((table, ..), _) = self.get_or_create_insert_table_mut(table_id)?;
            table.with_mut_schema(|s| s.schedule.as_mut().unwrap().schedule_id = id);
        }

        // Insert into st_event_table if this is an event table.
        if is_event {
            let row = StEventTableRow { table_id };
            self.insert_via_serialize_bsatn(ST_EVENT_TABLE_ID, &row)?;
        }

        if let Some(outbox) = outbox {
            self.insert_st_outbox(table_id, outbox)?;
        }

        // Create the indexes for the table.
        for index in indices {
            let col_set = ColSet::from(index.index_algorithm.columns());
            let is_unique = constraints.iter().any(|c| c.data.unique_columns() == Some(&col_set));
            self.create_index(index, is_unique)?;
        }

        // Insert constraints into `st_constraints`.
        // The fresh table has no `st_constraint` rows yet, so every row here is newly
        // inserted — the `bool` in the returned tuple is always `true` and is ignored.
        for constraint in constraints {
            let _ = self.create_st_constraint(constraint)?;
        }

        // Insert sequences into `st_sequences`.
        for seq in sequences {
            self.create_sequence(seq)?;
        }

        log::trace!("TABLE CREATED: {table_name}, table_id: {table_id}");

        Ok(table_id)
    }

    /// Insert `columns` into `st_column`, and their accessors into `st_column_accessor`.
    fn insert_st_column(&mut self, table_name: &TableName, columns: &[ColumnSchema]) -> Result<()> {
        columns.iter().try_for_each(|col| {
            let row: StColumnRow = col.clone().into();
            self.insert_via_serialize_bsatn(ST_COLUMN_ID, &row)?;
            self.insert_st_column_accessor(table_name, &col.col_name, col.alias.as_ref())?;
            Ok(())
        })
    }

    /// Insert a row into `st_table_accessor` for `table_name`, if an alias is present.
    fn insert_st_table_accessor(&mut self, table_name: &TableName, alias: Option<&NamespacedIdentifier>) -> Result<()> {
        let Some(accessor_name) = alias.cloned() else {
            return Ok(());
        };
        let row = StTableAccessorRow {
            table_name: table_name.clone(),
            accessor_name,
        };
        self.insert_via_serialize_bsatn(ST_TABLE_ACCESSOR_ID, &row)?;
        Ok(())
    }

    /// Insert a row into `st_column_accessor` for `(table_name, col_name)`, if an alias is present.
    fn insert_st_column_accessor(
        &mut self,
        table_name: &TableName,
        col_name: &Identifier,
        alias: Option<&Identifier>,
    ) -> Result<()> {
        let Some(accessor_name) = alias.cloned() else {
            return Ok(());
        };
        let row = StColumnAccessorRow {
            table_name: table_name.clone(),
            col_name: col_name.clone(),
            accessor_name,
        };
        self.insert_via_serialize_bsatn(ST_COLUMN_ACCESSOR_ID, &row)?;
        Ok(())
    }

    /// Insert a row into `st_index_accessor` for `index_name`, if an alias is present.
    fn insert_st_index_accessor(
        &mut self,
        index_name: &RawNamespacedIdentifier,
        alias: Option<&RawNamespacedIdentifier>,
    ) -> Result<()> {
        let Some(accessor_name) = alias.cloned() else {
            return Ok(());
        };
        let row = StIndexAccessorRow {
            index_name: index_name.clone(),
            accessor_name,
        };
        self.insert_via_serialize_bsatn(ST_INDEX_ACCESSOR_ID, &row)?;
        Ok(())
    }

    pub fn lookup_st_view(&self, view_id: ViewId) -> Result<StViewRow> {
        let row = self
            .iter_by_col_eq(ST_VIEW_ID, StViewFields::ViewId, &view_id.into())?
            .next()
            .transpose()?
            .ok_or_else(|| TableError::IdNotFound(SystemTable::st_view, view_id.into()))?;

        StViewRow::try_from(row)
    }

    pub fn lookup_st_view_by_name(&self, view: &str) -> Result<StViewRow> {
        let st_view_row = self
            .iter_by_col_eq(ST_VIEW_ID, StViewFields::ViewName, &view.into())?
            .next()
            .transpose()?
            .unwrap();

        StViewRow::try_from(st_view_row)
    }

    /// Check if view has parameters.
    pub fn is_view_parameterized(&self, view_id: ViewId) -> Result<bool> {
        let view_id = view_id.into();
        let mut iter = self.iter_by_col_eq(ST_VIEW_PARAM_ID, StViewParamFields::ViewId, &view_id)?;
        Ok(iter.next().transpose()?.is_some())
    }

    /// Insert a row into `st_view`, auto-increments and returns the [`ViewId`].
    fn insert_into_st_view(
        &mut self,
        view_name: TableName,
        table_id: TableId,
        is_public: bool,
        is_anonymous: bool,
    ) -> Result<ViewId> {
        Ok(self
            .insert_via_serialize_bsatn(
                ST_VIEW_ID,
                &StViewRow {
                    view_id: ViewId::SENTINEL,
                    view_name,
                    table_id: Some(table_id),
                    is_public,
                    is_anonymous,
                },
            )?
            .1
            .collapse()
            .read_col(StViewFields::ViewId)?)
    }

    /// For each parameter of a view, insert a row into `st_view_param`.
    /// This does not include the context parameter.
    fn insert_into_st_view_param(&mut self, view_id: ViewId, params: &[ViewParamDef]) -> Result<()> {
        for ViewParamDef { name, col_id, ty, .. } in params {
            self.insert_via_serialize_bsatn(
                ST_VIEW_PARAM_ID,
                &StViewParamRow {
                    view_id,
                    param_pos: *col_id,
                    param_name: name.clone().into(),
                    param_type: ty.clone().into(),
                },
            )?;
        }
        Ok(())
    }

    /// For each column or field returned in a view, insert a row into `st_view_column`.
    fn insert_into_st_view_column(&mut self, view_id: ViewId, columns: &[ViewColumnDef]) -> Result<()> {
        for def in columns {
            self.insert_via_serialize_bsatn(
                ST_VIEW_COLUMN_ID,
                &StViewColumnRow {
                    view_id,
                    col_pos: def.col_id,
                    col_name: def.name.clone(),
                    col_type: def.ty.clone().into(),
                },
            )?;
        }
        Ok(())
    }

    fn create_table_internal(&mut self, schema: Arc<TableSchema>) {
        // Construct the in memory tables.
        let table_id = schema.table_id;
        let commit_table = self.committed_state_write_lock.make_table(schema);
        let tx_table = commit_table.clone_structure(SquashedOffset::TX_STATE);

        // Add them to the committed and tx states.
        self.committed_state_write_lock.tables.insert(table_id, commit_table);
        self.tx_state.insert_tables.insert(table_id, tx_table);

        // Record that the committed state table is pending.
        self.push_schema_change(PendingSchemaChange::TableAdded(table_id));
    }

    fn get_row_type(&self, table_id: TableId) -> Option<&ProductType> {
        self.committed_state_write_lock
            .get_table(table_id)
            .map(|table| table.get_row_type())
    }

    pub fn row_type_for_table(&self, table_id: TableId) -> Result<RowTypeForTable<'_>> {
        // Fetch the `ProductType` from the in memory table if it exists.
        // The `ProductType` is invalidated if the schema of the table changes.
        if let Some(row_type) = self.get_row_type(table_id) {
            return Ok(RowTypeForTable::Ref(row_type));
        }

        // TODO(centril): if the table exists, this is now dead code,
        // as we will immediately insert a table into the committed state upon creation.
        // So simplify this and merge with `get_row_type`.
        //
        // Look up the columns for the table in question.
        // NOTE: This is quite an expensive operation, although we only need
        // to do this in situations where there is not currently an in memory
        // representation of a table. This would happen in situations where
        // we have created the table in the database, but have not yet
        // represented in memory or inserted any rows into it.
        Ok(RowTypeForTable::Arc(self.schema_for_table(table_id)?))
    }

    /// Drops all the columns of `table_id` in `st_column`.
    fn drop_st_column(&mut self, table_id: TableId) -> Result<()> {
        self.delete_col_eq(ST_COLUMN_ID, StColumnFields::TableId.col_id(), &table_id.into())
    }

    /// Drops rows in `st_column_accessor` for this canonical `table_name`.
    fn drop_st_column_accessor(&mut self, table_name: &TableName) -> Result<()> {
        let value = table_name.as_ref().into();
        self.delete_col_eq(
            ST_COLUMN_ACCESSOR_ID,
            StColumnAccessorFields::TableName.col_id(),
            &value,
        )
    }

    /// Drops the row in `st_table` for this `table_id`
    fn drop_st_table(&mut self, table_id: TableId) -> Result<()> {
        self.delete_col_eq(ST_TABLE_ID, StTableFields::TableId.col_id(), &table_id.into())
    }

    /// Drops rows in `st_table_accessor` for this canonical `table_name`.
    fn drop_st_table_accessor(&mut self, table_name: &TableName) -> Result<()> {
        let value = table_name.as_ref().into();
        self.delete_col_eq(ST_TABLE_ACCESSOR_ID, StTableAccessorFields::TableName.col_id(), &value)
    }

    /// Drops rows in `st_index_accessor` for this canonical `index_name`.
    fn drop_st_index_accessor(&mut self, index_name: &RawNamespacedIdentifier) -> Result<()> {
        let value = index_name.as_ref().into();
        self.delete_col_eq(ST_INDEX_ACCESSOR_ID, StIndexAccessorFields::IndexName.col_id(), &value)
    }

    /// Drops the row in `st_view` for this `view_id`
    fn drop_st_view(&mut self, view_id: ViewId) -> Result<()> {
        self.delete_col_eq(ST_VIEW_ID, StViewFields::ViewId.col_id(), &view_id.into())
    }

    /// Drops the rows in `st_view_param` for this `view_id`
    fn drop_st_view_param(&mut self, view_id: ViewId) -> Result<()> {
        self.delete_col_eq(ST_VIEW_PARAM_ID, StViewParamFields::ViewId.col_id(), &view_id.into())
    }

    /// Drops the rows in `st_view_column` for this `view_id`
    fn drop_st_view_column(&mut self, view_id: ViewId) -> Result<()> {
        self.delete_col_eq(ST_VIEW_COLUMN_ID, StViewColumnFields::ViewId.col_id(), &view_id.into())
    }

    /// Drops any legacy rows in `st_view_sub` for this `view_id`.
    fn drop_st_view_sub(&mut self, view_id: ViewId) -> Result<()> {
        self.delete_col_eq(ST_VIEW_SUB_ID, StViewSubFields::ViewId.col_id(), &view_id.into())
    }

    fn insert_st_outbox(&mut self, table_id: TableId, outbox: OutboxSchema) -> Result<()> {
        self.insert_via_serialize_bsatn(ST_OUTBOX_ID, &StOutboxRow::from((table_id, outbox)))?;
        Ok(())
    }

    fn drop_st_outbox(&mut self, table_id: TableId) -> Result<()> {
        self.delete_col_eq(ST_OUTBOX_ID, StOutboxFields::TableId.col_id(), &table_id.into())
    }

    pub fn drop_table(&mut self, table_id: TableId) -> Result<()> {
        self.clear_table(table_id)?;

        let schema = &*self.schema_for_table(table_id)?;

        for row in &schema.indexes {
            self.drop_index(row.index_id)?;
        }

        for row in &schema.sequences {
            self.drop_sequence(row.sequence_id)?;
        }

        for row in &schema.constraints {
            self.drop_constraint(row.constraint_id)?;
        }

        // Drop the table and their columns
        self.drop_st_table_accessor(&schema.table_name)?;
        self.drop_st_column_accessor(&schema.table_name)?;
        self.drop_st_table(table_id)?;
        self.drop_st_column(table_id)?;
        self.delete_col_eq(
            ST_TABLE_CACHE_POLICY_ID,
            StTableCachePolicyFields::TableId.col_id(),
            &table_id.into(),
        )?;

        if let Some(schedule) = &schema.schedule {
            self.delete_col_eq(
                ST_SCHEDULED_ID,
                StScheduledFields::ScheduleId.col_id(),
                &schedule.schedule_id.into(),
            )?;
        }

        // Remove the table's row from `st_event_table`, if it is an event table.
        if schema.is_event {
            self.delete_col_eq(
                ST_EVENT_TABLE_ID,
                StEventTableFields::TableId.col_id(),
                &table_id.into(),
            )?;
        }

        if schema.outbox.is_some() {
            self.drop_st_outbox(table_id)?;
        }

        // Delete the table from memory, both in the tx an committed states.
        self.tx_state.insert_tables.remove(&table_id);
        // No need to keep the delete tables.
        // By seeing `PendingSchemaChange::TableRemoved`, `merge` knows that all rows were deleted.
        self.tx_state.delete_tables.remove(&table_id);
        let commit_table = self
            .committed_state_write_lock
            .tables
            .remove(&table_id)
            .expect("there should be a schema in the committed state if we reach here");
        self.committed_state_write_lock
            .sub_datastore_page_bytes(commit_table.page_bytes());
        self.push_schema_change(PendingSchemaChange::TableRemoved(table_id, commit_table));

        Ok(())
    }

    // TODO(centril): remove this. It doesn't seem to be used by anything.
    pub fn rename_table(&mut self, table_id: TableId, new_name: TableName) -> Result<()> {
        // Update the table's name in st_tables.
        self.update_st_table_row(table_id, |st| st.table_name = new_name)
    }

    /// Moves the table `table_id` out of the way of a new table with the same names.
    ///
    /// Renames the table to `new_name` and each of its indexes with `rename_index`,
    /// and moves the accessor names of the table and its indexes under `accessor_prefix`.
    /// Column accessor names are kept, now keyed by `new_name`.
    /// Accessor rows are keyed by canonical name, so leaving them would let the new table's
    /// accessors resolve to this table, and dropping this table later would delete the
    /// new table's accessor rows. Renaming rather than removing them lets callers still find
    /// this table by its accessor name under `accessor_prefix`.
    /// All of it is undone if the transaction rolls back.
    pub fn move_table_aside(&mut self, table_id: TableId, prefix: &NamespacePath) -> Result<()> {
        assert!(!prefix.is_empty(), "moving a table aside must rename its accessors");
        let schema = self.schema_for_table(table_id)?;
        let old_name = schema.table_name.clone();
        let new_name = old_name.append_namespace(prefix);
        assert_eq!(self.find_st_table_row(table_id)?.table_name, old_name);

        let new_alias = schema.alias.as_ref().map(|alias| alias.append_namespace(prefix));
        self.drop_st_table_accessor(&old_name)?;
        self.insert_st_table_accessor(&new_name, new_alias.as_ref())?;

        self.drop_st_column_accessor(&old_name)?;
        for column in schema.columns() {
            self.insert_st_column_accessor(&new_name, &column.col_name, column.alias.as_ref())?;
        }

        self.update_st_table_row(table_id, |st| st.table_name = new_name.clone())?;

        let mut index_names = Vec::with_capacity(schema.indexes.len());
        for index in &schema.indexes {
            let new_index_name = NamespacedIdentifier::new(&index.index_name)
                .unwrap()
                .append_namespace(prefix)
                .into();
            let new_index_alias = index.alias.as_ref().map(|alias| {
                NamespacedIdentifier::new(alias)
                    .unwrap()
                    .append_namespace(prefix)
                    .into()
            });
            self.drop_st_index_accessor(&index.index_name)?;
            self.insert_st_index_accessor(&new_index_name, new_index_alias.as_ref())?;
            self.update_st_index_row(index.index_id, |st| st.index_name = new_index_name.clone())?;
            index_names.push((index.index_id, new_index_name, new_index_alias));
        }

        let ((tx_table, ..), (commit_table, ..)) = self.get_or_create_insert_table_mut(table_id)?;
        tx_table.with_mut_schema_and_clone(commit_table, |s| {
            s.table_name = new_name;
            s.alias = new_alias;
            assert_eq!(s.indexes.len(), index_names.len());
            for (index, (index_id, new_index_name, new_index_alias)) in s.indexes.iter_mut().zip(index_names) {
                assert_eq!(index.index_id, index_id);
                index.index_name = new_index_name;
                index.alias = new_index_alias;
            }
        });

        // Rollback undoes these in reverse, restoring the aliases before the names.
        self.push_schema_change(PendingSchemaChange::TableRename(table_id, old_name));
        for index in &schema.indexes {
            self.push_schema_change(PendingSchemaChange::IndexRename(
                table_id,
                index.index_id,
                index.index_name.clone(),
            ));
        }
        self.push_schema_change(PendingSchemaChange::TableAlterAccessorName(
            table_id,
            schema.alias.clone(),
        ));
        for index in &schema.indexes {
            self.push_schema_change(PendingSchemaChange::IndexAlterSourceName(
                table_id,
                index.index_id,
                index.alias.clone(),
            ));
        }
        Ok(())
    }

    fn update_st_index_row<R>(&mut self, index_id: IndexId, updater: impl FnOnce(&mut StIndexRow) -> R) -> Result<R> {
        let st_index_ref = self
            .iter_by_col_eq(ST_INDEX_ID, StIndexFields::IndexId, &index_id.into())?
            .next()
            .transpose()?
            .ok_or_else(|| TableError::IdNotFound(SystemTable::st_index, index_id.into()))?;
        let ptr = st_index_ref.pointer();
        let mut row = StIndexRow::try_from(st_index_ref)?;

        self.delete(ST_INDEX_ID, ptr)?;
        let ret = updater(&mut row);
        self.insert_via_serialize_bsatn(ST_INDEX_ID, &row)?;

        Ok(ret)
    }

    fn update_st_table_row<R>(&mut self, table_id: TableId, updater: impl FnOnce(&mut StTableRow) -> R) -> Result<R> {
        // Fetch the row.
        let st_table_ref = self
            .iter_by_col_eq(ST_TABLE_ID, StTableFields::TableId, &table_id.into())?
            .next()
            .transpose()?
            .ok_or_else(|| TableError::IdNotFound(SystemTable::st_table, table_id.into()))?;
        let ptr = st_table_ref.pointer();
        let mut row = StTableRow::try_from(st_table_ref)?;

        // Delete the row, run updates, and insert again.
        self.delete(ST_TABLE_ID, ptr)?;
        let ret = updater(&mut row);
        self.insert_via_serialize_bsatn(ST_TABLE_ID, &row)?;

        Ok(ret)
    }

    fn update_st_sequence_row<R>(
        &mut self,
        sequence_id: SequenceId,
        updater: impl FnOnce(&mut StSequenceRow) -> R,
    ) -> Result<R> {
        // Fetch the row.
        let st_sequence_ref = self
            .iter_by_col_eq(ST_SEQUENCE_ID, StSequenceFields::SequenceId, &sequence_id.into())?
            .last()
            .transpose()?
            .ok_or(SequenceError::NotFound(sequence_id))?;
        let ptr = st_sequence_ref.pointer();
        let mut row = StSequenceRow::try_from(st_sequence_ref)?;

        // Delete the row, run updates, and insert again.
        self.delete(ST_SEQUENCE_ID, ptr)?;
        let ret = updater(&mut row);
        self.insert_via_serialize_bsatn(ST_SEQUENCE_ID, &row)?;

        Ok(ret)
    }

    pub fn view_id_from_name(&self, view_name: &str) -> Result<Option<ViewId>> {
        let view_name = &view_name.into();
        let row = self
            .iter_by_col_eq(ST_VIEW_ID, StViewFields::ViewName, view_name)?
            .next()
            .transpose()?;
        Ok(row.map(|row| row.read_col(StViewFields::ViewId).unwrap()))
    }

    pub fn view_from_name(&self, view_name: &str) -> Result<Option<StViewRow>> {
        let view_name = &view_name.into();
        let row = self
            .iter_by_col_eq(ST_VIEW_ID, StViewFields::ViewName, view_name)?
            .next()
            .transpose()?;
        Ok(row.map(|row| row.try_into().expect("st_view row should be valid")))
    }

    pub fn table_id_from_name(&self, table_name: &str) -> Result<Option<TableId>> {
        let table_name = &table_name.into();
        let row = self
            .iter_by_col_eq(ST_TABLE_ID, StTableFields::TableName, table_name)?
            .next()
            .transpose()?;
        Ok(row.map(|row| row.read_col(StTableFields::TableId).unwrap()))
    }

    pub fn table_name_from_id(&self, table_id: TableId) -> Result<Option<Box<str>>> {
        self.iter_by_col_eq(ST_TABLE_ID, StTableFields::TableId, &table_id.into())?
            .next()
            .transpose()?
            .map(|row| row.read_col(StTableFields::TableName))
            .transpose()
            .map_err(Into::into)
    }

    /// Retrieves or creates the insert tx table for `table_id`.
    #[allow(clippy::type_complexity)]
    fn get_or_create_insert_table_mut(
        &mut self,
        table_id: TableId,
    ) -> Result<(TxTableForInsertion<'_>, (&mut Table, &BlobSet, &mut IndexIdMap))> {
        let (commit_table, commit_bs, idx_map) =
            self.committed_state_write_lock.get_table_and_blob_store_mut(table_id)?;
        // Get the insert table, so we can write the row into it.
        let tx = self
            .tx_state
            .get_table_and_blob_store_or_create_from(table_id, commit_table);

        let commit = (commit_table, commit_bs, idx_map);

        Ok((tx, commit))
    }
}

impl MutTxId {
    /// Set the table access of `table_id` to `access`.
    pub(crate) fn alter_table_access(&mut self, table_id: TableId, access: StAccess) -> Result<()> {
        let old_access = self.find_st_table_row(table_id)?.table_access;

        // Write to the table in the tx state.
        let ((tx_table, ..), (commit_table, ..)) = self.get_or_create_insert_table_mut(table_id)?;
        tx_table.with_mut_schema_and_clone(commit_table, |s| s.table_access = access);

        // Remember the pending change so we can undo it if a later system-table update fails.
        self.push_schema_change(PendingSchemaChange::TableAlterAccess(table_id, old_access));

        // Update system tables.
        self.update_st_table_row(table_id, |st| st.table_access = access)?;

        Ok(())
    }

    /// Request a cache-policy change as part of a migration transaction.
    /// Only metadata changes here. Commit loads the required pages and blobs,
    /// applies row changes under the old policy, then converts pages and adjusts blob pins.
    /// Deferring conversion avoids having to reverse it if a later migration step fails.
    pub(crate) fn alter_table_cache_policy(&mut self, table_id: TableId, policy: TableCachePolicy) -> Result<()> {
        let schema = self.schema_for_table(table_id)?;
        let old_policy = schema.cache_policy;
        if old_policy == policy {
            return Ok(());
        }
        if schema.table_type == spacetimedb_lib::db::auth::StTableType::System {
            return Err(anyhow!("system tables must remain in memory").into());
        }

        // Update the requested policy in the cached schemas. Pages and blobs
        // keep using the old policy until commit has applied all row changes.
        let ((tx_table, ..), (commit_table, ..)) = self.get_or_create_insert_table_mut(table_id)?;
        tx_table.with_mut_schema_and_clone(commit_table, |schema| schema.cache_policy = policy);
        // Record the old value before updating system-table rows: those updates
        // can fail, in which case rollback must restore the cached schema.
        self.push_schema_change(PendingSchemaChange::TableAlterCachePolicy(table_id, old_policy));

        self.delete_col_eq(
            ST_TABLE_CACHE_POLICY_ID,
            StTableCachePolicyFields::TableId.col_id(),
            &table_id.into(),
        )?;
        // No policy row means RequiredInMemory, including after a disk-to-memory migration.
        if policy != TableCachePolicy::RequiredInMemory {
            self.insert_via_serialize_bsatn(ST_TABLE_CACHE_POLICY_ID, &StTableCachePolicyRow { table_id, policy })?;
        }
        Ok(())
    }

    /// Change the primary key of the table identified by `table_id`.
    ///
    /// Updates both the in-memory schema and the `st_table` system table.
    /// See: <https://github.com/clockworklabs/SpacetimeDB/issues/3934>
    pub(crate) fn alter_table_primary_key(&mut self, table_id: TableId, new_primary_key: Option<ColId>) -> Result<()> {
        let old_pk = self.find_st_table_row(table_id)?.table_primary_key;

        // Write to the table in the tx state.
        let ((tx_table, ..), (commit_table, ..)) = self.get_or_create_insert_table_mut(table_id)?;
        tx_table.with_mut_schema_and_clone(commit_table, |s| s.primary_key = new_primary_key);

        // Remember the pending change so we can undo it if a later system-table update fails.
        let new_pk_col_list = new_primary_key.map(|col| col.into());
        self.push_schema_change(PendingSchemaChange::TableAlterPrimaryKey(table_id, old_pk));

        // Update system tables.
        self.update_st_table_row(table_id, |st| st.table_primary_key = new_pk_col_list)?;

        Ok(())
    }

    /// Change the IDC outbox metadata of the table identified by `table_id`.
    pub(crate) fn alter_table_outbox(&mut self, table_id: TableId, outbox: Option<OutboxSchema>) -> Result<()> {
        let ((tx_table, ..), (commit_table, ..)) = self.get_or_create_insert_table_mut(table_id)?;
        let old_outbox = tx_table.get_schema().outbox.clone();
        let new_outbox = outbox.clone();

        tx_table.set_outbox(outbox.clone());
        commit_table.set_outbox(outbox);

        self.push_schema_change(PendingSchemaChange::TableAlterOutbox(table_id, old_outbox));

        self.drop_st_outbox(table_id)?;
        if let Some(outbox) = new_outbox {
            self.insert_st_outbox(table_id, outbox)?;
        }

        Ok(())
    }

    /// Change the source-name alias of the index identified by `index_id`.
    pub(crate) fn alter_index_source_name(
        &mut self,
        index_id: IndexId,
        source_name: RawNamespacedIdentifier,
    ) -> Result<()> {
        let st_index_ref = self
            .iter_by_col_eq(ST_INDEX_ID, StIndexFields::IndexId, &index_id.into())?
            .next()
            .transpose()?
            .ok_or_else(|| TableError::IdNotFound(SystemTable::st_index, index_id.into()))?;
        let st_index_row = StIndexRow::try_from(st_index_ref)?;
        let table_id = st_index_row.table_id;

        let old_alias = self
            .find_st_index_accessor_row_by_index_name(st_index_row.index_name.as_ref())?
            .map(|row| row.accessor_name);

        if old_alias.as_ref() == Some(&source_name) {
            return Ok(());
        }

        let ((tx_table, ..), (commit_table, ..)) = self.get_or_create_insert_table_mut(table_id)?;
        let mut index_schema = tx_table
            .get_schema()
            .indexes
            .iter()
            .find(|index| index.index_id == index_id)
            .cloned()
            .ok_or_else(|| TableError::IdNotFound(SystemTable::st_index, index_id.into()))?;
        index_schema.alias = Some(source_name.clone());
        tx_table.with_mut_schema_and_clone(commit_table, |s| s.update_index(index_schema));
        self.push_schema_change(PendingSchemaChange::IndexAlterSourceName(table_id, index_id, old_alias));

        self.drop_st_index_accessor(&st_index_row.index_name)?;
        self.insert_st_index_accessor(&st_index_row.index_name, Some(&source_name))?;

        Ok(())
    }

    /// Change the accessor name alias of the table identified by `table_id`.
    pub(crate) fn alter_table_accessor_name(
        &mut self,
        table_id: TableId,
        new_alias: NamespacedIdentifier,
    ) -> Result<()> {
        let table_name = self.find_st_table_row(table_id)?.table_name;

        let old_alias = self
            .iter_by_col_eq(
                ST_TABLE_ACCESSOR_ID,
                StTableAccessorFields::TableName,
                &table_name.as_ref().into(),
            )?
            .next()
            .transpose()?
            .and_then(|row| StTableAccessorRow::try_from(row).ok())
            .map(|row| row.accessor_name);

        if old_alias.as_ref() == Some(&new_alias) {
            return Ok(());
        }

        let ((tx_table, ..), (commit_table, ..)) = self.get_or_create_insert_table_mut(table_id)?;
        tx_table.with_mut_schema_and_clone(commit_table, |s| s.alias = Some(new_alias.clone()));
        self.push_schema_change(PendingSchemaChange::TableAlterAccessorName(table_id, old_alias));

        self.drop_st_table_accessor(&table_name)?;
        self.insert_st_table_accessor(&table_name, Some(&new_alias))?;

        Ok(())
    }

    /// Change the accessor name alias of the column identified by `table_id` and `col_id`.
    pub(crate) fn alter_column_accessor_name(
        &mut self,
        table_id: TableId,
        col_id: ColId,
        new_alias: Identifier,
    ) -> Result<()> {
        let table_name = self.find_st_table_row(table_id)?.table_name;

        // Read old column info from the current schema
        let col_info: Vec<(Identifier, Option<Identifier>, ColId)> = self
            .schema_for_table(table_id)?
            .columns
            .iter()
            .map(|c| (c.col_name.clone(), c.alias.clone(), c.col_pos))
            .collect();

        let old_alias = col_info
            .iter()
            .find(|(_, _, pos)| *pos == col_id)
            .and_then(|(_, alias, _)| alias.clone());

        if old_alias.as_ref() == Some(&new_alias) {
            return Ok(());
        }

        // Update system tables: drop and re-insert all column accessor rows for this table
        self.drop_st_column_accessor(&table_name)?;
        for (col_name, alias, pos) in &col_info {
            let name = if *pos == col_id {
                &new_alias
            } else {
                alias.as_ref().unwrap_or(col_name)
            };
            self.insert_st_column_accessor(&table_name, col_name, Some(name))?;
        }

        // Update in-memory schema
        let ((tx_table, ..), (commit_table, ..)) = self.get_or_create_insert_table_mut(table_id)?;
        tx_table.with_mut_schema_and_clone(commit_table, |s| {
            if let Some(col) = s.columns.iter_mut().find(|c| c.col_pos == col_id) {
                col.alias = Some(new_alias);
            }
        });

        self.push_schema_change(PendingSchemaChange::ColumnAlterAccessorName(
            table_id, col_id, old_alias,
        ));

        Ok(())
    }

    /// Change the row type of the table identified by `table_id`.
    ///
    /// In practice, this should not error,
    /// as the update machinery should disallow any incompatible change.
    /// However, for redundancy and internal soundness of the datastore,
    /// the compatibility is also checked here.
    ///
    /// A compatible change is restricted to adding variants to the tail of a sum type
    /// while preserving the [`Layout`](spacetimedb_table::layout::Layout) of the row type.
    /// For timer/scheduler tables, the `id` an `at` columns must not change at all.
    /// All other changes, including reordering of columns, are incompatible.
    pub(crate) fn alter_table_row_type(
        &mut self,
        table_id: TableId,
        mut column_schemas: Vec<ColumnSchema>,
    ) -> Result<()> {
        // Write to the table in the tx state.
        let ((tx_table, ..), (commit_table, ..)) = self.get_or_create_insert_table_mut(table_id)?;

        // Ensure the columns have the right `table_id`.
        // NOTE(centril): This should already be done by the update machinery,
        // but do it redundantly here too, just in case.
        // This is not performance critical, so we don't care that there is overhead.
        column_schemas.iter_mut().for_each(|c| c.table_id = table_id);

        // Try to change the tables into what we want.
        let old_column_schemas = tx_table
            .change_columns_to(column_schemas.clone())
            .map_err(TableError::from)?;
        // SAFETY: `commit_table` should have a schema identical to that of `tx_table`
        // prior to changing it just now.
        unsafe { commit_table.set_layout_and_schema_to(tx_table) };
        // Remember the pending change so we can undo it if a later system-table update fails.
        self.push_schema_change(PendingSchemaChange::TableAlterRowType(table_id, old_column_schemas));

        // Update system tables.
        // We'll simply remove all rows in `st_columns` and then add the new ones.
        // The datastore takes care of not persisting any no-op delete/inserts to the commitlog.
        let table_name = self.find_st_table_row(table_id)?.table_name;
        self.drop_st_column(table_id)?;
        self.drop_st_column_accessor(&table_name)?;
        self.insert_st_column(&table_name, &column_schemas)?;

        Ok(())
    }

    pub(crate) fn alter_event_table_row_type(
        &mut self,
        table_id: TableId,
        column_schemas: Vec<ColumnSchema>,
    ) -> Result<()> {
        // Sanity check: is this actually an event table?
        if self.find_st_event_table_row(table_id).is_err() {
            return Err(TableError::ReschemaNotAnEventTable(table_id).into());
        }

        // Write to the table in the tx state.
        let ((tx_table, ..), (commit_table, ..)) = self.get_or_create_insert_table_mut(table_id)?;

        if tx_table.row_count != 0 || commit_table.row_count != 0 {
            // N.b. the delete table must also be empty, 'cause the committed table is empty.
            return Err(TableError::EventTableNotEmpty(table_id).into());
        }

        let old_column_schemas = tx_table
            .change_columns_of_empty_table_to(column_schemas.clone())
            .map_err(|_| TableError::EventTableNotEmpty(table_id))?;

        commit_table
            .change_columns_of_empty_table_to(column_schemas.clone())
            .map_err(|_| TableError::EventTableNotEmpty(table_id))?;
        // Remember the pending change so we can undo it if a later system-table update fails.
        self.push_schema_change(PendingSchemaChange::ReschemaEventTable(table_id, old_column_schemas));

        // Update system tables.
        // We'll simply remove all rows in `st_columns` and then add the new ones.
        // The datastore takes care of not persisting any no-op delete/inserts to the commitlog.
        let table_name = self.find_st_table_row(table_id)?.table_name;
        self.drop_st_column(table_id)?;
        self.drop_st_column_accessor(&table_name)?;
        self.insert_st_column(&table_name, &column_schemas)?;

        Ok(())
    }

    /// Change the row type of the table identified by `table_id`.
    ///
    /// This is an incompatible change that requires a new table to be created.
    /// The existing rows are copied over to the new table,
    /// with `default_values` appended to each row.
    ///
    /// `column_schemas` must contain all the old columns in same order as before,
    /// followed by the new columns to be added.
    /// All new columns must have a default value in `default_values`.
    ///
    /// After calling this method, Table referred by `table_id` is dropped,
    /// and a new table is created with the same name but a new `table_id`.
    /// The new `table_id` is returned.
    pub(crate) fn add_columns_to_table(
        &mut self,
        table_id: TableId,
        column_schemas: Vec<ColumnSchema>,
        mut default_values: Vec<AlgebraicValue>,
    ) -> Result<TableId> {
        let original_table_schema: TableSchema = (*self.schema_for_table(table_id)?).clone();

        // Only keep the default values of new columns.
        let new_cols = column_schemas
            .len()
            .checked_sub(original_table_schema.columns.len())
            .ok_or_else(|| {
                anyhow::anyhow!("new column schemas must be more than existing ones for table_id: {table_id}")
            })?;
        let older_defaults = default_values.len().checked_sub(new_cols).ok_or_else(|| {
            anyhow::anyhow!("not enough default values provided for new columns for table_id: {table_id}")
        })?;
        default_values.drain(..older_defaults);

        let ((tx_table, ..), _) = self.get_or_create_insert_table_mut(table_id)?;

        tx_table
            .validate_add_columns_schema(&column_schemas, &default_values)
            .map_err(TableError::from)?;

        // Copy all rows as `ProductValue` before dropping the table.
        // This approach isn't ideal, as allocating a large contiguous block of memory
        // can lead to memory overflow errors.
        // Ideally, we should use iterators to avoid this, but that's not sufficient on its own.
        // `CommittedState::merge_apply_inserts` also allocates a similar `Vec` to hold the data.
        // So, if we really find this problematic in practice, this should be fixed in both places.
        let mut table_rows: Vec<ProductValue> = iter(&self.tx_state, &self.committed_state_write_lock, table_id)?
            .map(|r| r.map(|r| r.to_product_value()))
            .collect::<Result<_>>()?;

        log::debug!(
            "ADDING TABLE COLUMN (incompatible layout): {}, table_id: {}",
            original_table_schema.table_name,
            table_id
        );

        // Store sequence values to restore them later with new table.
        // Using a map from name to value as the new sequence ids will be different.
        // and I am not sure if we should rely on the order of sequences in the table schema.
        let mut seq_values: HashMap<_, i128> = HashMap::default();
        for seq in &original_table_schema.sequences {
            let allocated = self
                .iter_by_col_eq(ST_SEQUENCE_ID, StSequenceFields::SequenceId, &seq.sequence_id.into())?
                .last()
                .transpose()?
                .ok_or(SequenceError::NotFound(seq.sequence_id))?
                .read_col(StSequenceFields::Allocated)?;
            seq_values.insert(seq.sequence_name.clone(), allocated);
        }

        // Drop existing table first due to unique constraints on table name in `st_table`
        self.drop_table(table_id)?;

        // Update existing (dropped) table schema with provided columns, reset Ids.
        let mut updated_table_schema = original_table_schema;
        updated_table_schema.columns = column_schemas;
        updated_table_schema.reset();
        let new_table_id = self.create_table_and_update_seq(updated_table_schema, seq_values)?;

        // Populate rows with default values for new columns
        for product_value in table_rows.iter_mut() {
            let mut row_elements = product_value.elements.to_vec();
            row_elements.extend(default_values.iter().cloned());
            product_value.elements = row_elements.into();
        }

        let (new_table, tx_blob_store) = self
            .tx_state
            .get_table_and_blob_store(new_table_id)
            .ok_or(TableError::IdNotFoundState(new_table_id))?;

        for row in table_rows {
            new_table.insert(tx_blob_store, &row)?;
        }

        Ok(new_table_id)
    }

    /// Recreate a table and restore sequence runtime state after a destructive
    /// schema change (for example `add_columns_to_table`).
    ///
    /// `create_table(...)` generates fresh table/sequence IDs and inserts fresh
    /// rows into `st_sequence`. We then restore preserved `allocated`
    /// by sequence name:
    /// - patch the newly created `st_sequence` row so reopen/replay restores the
    ///   same allocation cursor instead of sequence start.
    fn create_table_and_update_seq(
        &mut self,
        table_schema: TableSchema,
        seq_values: HashMap<RawNamespacedIdentifier, i128>,
    ) -> Result<TableId> {
        let table_id = self.create_table(table_schema)?;
        let table_schema = self.schema_for_table(table_id)?;

        for seq in table_schema.sequences.iter() {
            let allocated = *seq_values
                .get(&seq.sequence_name)
                .ok_or(SequenceError::NotFound(seq.sequence_id))?;

            // This updates the new `st_sequence` row created by `create_table(...)`
            // above (old table rows are already dropped).
            self.update_st_sequence_row(seq.sequence_id, |st| st.allocated = allocated)?;
        }

        Ok(table_id)
    }

    /// Copy the sequence state of `from_table` onto `to_table`, which recreates it
    /// (for example in a manual migration).
    ///
    /// Each sequence of `to_table` takes the `allocated` value of the sequence of
    /// `from_table` with the same name, so it keeps handing out values the old table hasn't.
    /// Sequences with no counterpart in `from_table` keep their start value.
    pub fn copy_sequence_allocations(&mut self, from_table: TableId, to_table: TableId) -> Result<()> {
        let from_schema = self.schema_for_table(from_table)?;
        let to_schema = self.schema_for_table(to_table)?;
        for to_seq in to_schema.sequences.iter() {
            let Some(from_seq) = from_schema
                .sequences
                .iter()
                .find(|seq| seq.sequence_name == to_seq.sequence_name)
            else {
                continue;
            };
            let allocated = self
                .iter_by_col_eq(
                    ST_SEQUENCE_ID,
                    StSequenceFields::SequenceId,
                    &from_seq.sequence_id.into(),
                )?
                .last()
                .ok_or(SequenceError::NotFound(from_seq.sequence_id))??
                .read_col(StSequenceFields::Allocated)?;
            self.update_st_sequence_row(to_seq.sequence_id, |st| st.allocated = allocated)?;
        }
        Ok(())
    }

    /// Create an index.
    ///
    /// Requires:
    /// - `index.index_name` must not be used for any other database entity.
    /// - `index.index_id == IndexId::SENTINEL`
    /// - `index.table_id != TableId::SENTINEL`
    /// - `is_unique` must be `true` if and only if a unique constraint will exist on
    ///   `ColSet::from(&index.index_algorithm.columns())` after this transaction is committed.
    ///
    /// Ensures:
    /// - The index metadata is inserted into the system tables (and other data structures reflecting them).
    /// - The returned ID is unique and is not `IndexId::SENTINEL`.
    pub fn create_index(&mut self, mut index_schema: IndexSchema, is_unique: bool) -> Result<IndexId> {
        let table_id = index_schema.table_id;
        if table_id == TableId::SENTINEL {
            return Err(anyhow::anyhow!("`table_id` must not be `TableId::SENTINEL` in `{index_schema:#?}`").into());
        }

        log::trace!(
            "INDEX CREATING: {} for table: {} and algorithm: {:?}",
            index_schema.index_name,
            table_id,
            index_schema.index_algorithm
        );
        if self.table_name(table_id).is_none() {
            return Err(TableError::IdNotFoundState(table_id).into());
        }

        // Insert the index row into `st_indexes` and write back the `IndexId`.
        // NOTE: Because `st_indexes` has a unique index on `index_name`,
        // this will fail if the index already exists.
        let row: StIndexRow = index_schema.clone().into();
        let index_id = self
            .insert_via_serialize_bsatn(ST_INDEX_ID, &row)?
            .1
            .collapse()
            .read_col(StIndexFields::IndexId)?;
        index_schema.index_id = index_id;
        self.insert_st_index_accessor(&index_schema.index_name, index_schema.alias.as_ref())?;

        // Add the index to the transaction's insert table.
        let ((table, blob_store, delete_table), (commit_table, commit_blob_store, idx_map)) =
            self.get_or_create_insert_table_mut(table_id)?;

        // Create and build the indices.
        let map_violation = |violation, index: &TableIndex, table: &Table, bs: &BlobSet| -> Result<DatastoreError> {
            let violation = table
                .get_row_ref(bs, violation)?
                .expect("row came from scanning the table");
            let violation = index.project_row(&violation);
            let schema = table.get_schema();
            let violation = UniqueConstraintViolation::build_with_index_schema(schema, index, &index_schema, violation);
            Ok(IndexError::from(violation).into())
        };
        // Builds the index and ensures that `table`'s row won't cause a unique constraint violation
        // due to the existing rows having the same value for some column(s).
        let build_from_rows = |index: &mut TableIndex, table: &Table, bs: &BlobSet| -> Result<()> {
            let rows = table.scan_rows(bs);
            // SAFETY: (1) `tx_index` / `commit_index` was derived from `table` / `commit_table`
            // which in turn was derived from `commit_table`.
            let violation = unsafe { index.build_from_rows(rows) }?;
            match violation {
                Ok(()) => Ok(()),
                Err(v) => Err(map_violation(v, index, table, bs)?),
            }
        };
        // Build the tx index.
        let mut tx_index = table.new_index(&index_schema.index_algorithm, is_unique)?;
        build_from_rows(&mut tx_index, table, blob_store)?;
        // Build the commit index.
        let mut commit_index = tx_index.clone_structure();
        build_from_rows(&mut commit_index, commit_table, commit_blob_store)?;
        // Make sure the two indices can be merged.
        let is_deleted = |ptr: &RowPointer| delete_table.contains(*ptr);
        if let Err(v) = commit_index.can_merge(&tx_index, is_deleted) {
            return Err(map_violation(v, &commit_index, commit_table, commit_blob_store)?);
        }

        log::trace!(
            "INDEX CREATED: {} for table: {} and algorithm: {:?}",
            index_id,
            table_id,
            index_schema.index_algorithm
        );

        // Associate `index_id -> table_id` for fast lookup.
        idx_map.insert(index_id, table_id);
        // SAFETY: same as (1).
        unsafe { table.add_index(index_id, tx_index) };
        let pointer_map = unsafe { commit_table.add_index(index_id, commit_index) };
        // Update the table's schema.
        table.with_mut_schema_and_clone(commit_table, |s| s.indexes.push(index_schema.clone()));
        // Note the index in pending schema changes.
        self.push_schema_change(PendingSchemaChange::IndexAdded(table_id, index_id, pointer_map));

        Ok(index_id)
    }

    pub fn drop_index(&mut self, index_id: IndexId) -> Result<()> {
        log::trace!("INDEX DROPPING: {index_id}");
        // Find the index in `st_indexes`.
        let st_index_ref = self
            .iter_by_col_eq(ST_INDEX_ID, StIndexFields::IndexId, &index_id.into())?
            .next()
            .transpose()?
            .ok_or_else(|| TableError::IdNotFound(SystemTable::st_index, index_id.into()))?;
        let st_index_ptr = st_index_ref.pointer();
        let st_index_row = StIndexRow::try_from(st_index_ref)?;
        let table_id = st_index_row.table_id;

        // Remove the index from st_indexes.
        self.delete(ST_INDEX_ID, st_index_ptr)?;
        self.drop_st_index_accessor(&st_index_row.index_name)?;

        // Remove the index in the transaction's insert table and the commit table.
        let ((tx_table, tx_bs, _), (commit_table, commit_bs, idx_map)) =
            self.get_or_create_insert_table_mut(table_id)?;
        let tx_index = tx_table.delete_index(tx_bs, index_id, None)?;
        let commit_index = match commit_table.delete_index(commit_bs, index_id, None) {
            Ok(index) => index.expect("there should be a schema in the committed state if we reach here"),
            Err(e) => {
                // The individual table operations are atomic, but the tx_table
                // removal already succeeded. Restore it before returning, since
                // no IndexRemoved rollback entry has been recorded yet.
                if let Some(index) = tx_index {
                    // SAFETY: This is the index just removed from this table.
                    unsafe { tx_table.add_index(index_id, index) };
                }
                return Err(e.into());
            }
        };

        // Remove index from schema.
        let index_schema = commit_table
            .with_mut_schema_and_clone(tx_table, |s| s.remove_index(index_id))
            .expect("there should be an index with `index_id`");

        // Remove the `index_id -> (table_id, col_list)` association.
        idx_map.remove(&index_id);
        // Note the index in pending schema changes.
        self.push_schema_change(PendingSchemaChange::IndexRemoved(
            table_id,
            index_id,
            commit_index,
            index_schema,
        ));

        log::trace!("INDEX DROPPED: {index_id}");
        Ok(())
    }

    pub fn index_id_from_name(&self, index_name: &str) -> Result<Option<IndexId>> {
        let name = &index_name.into();
        let row = self
            .iter_by_col_eq(ST_INDEX_ID, StIndexFields::IndexName, name)?
            .next()
            .transpose()?;
        Ok(row.map(|row| row.read_col(StIndexFields::IndexId).unwrap()))
    }

    /// Looks up a index id by the index's canonical name or its accessor/alias name.
    pub fn index_id_from_name_or_alias(&self, index_name_or_alias: &str) -> Result<Option<IndexId>> {
        if let Some(index_id) = self.index_id_from_name(index_name_or_alias)? {
            return Ok(Some(index_id));
        }
        let Some(row) = self.find_st_index_accessor_row(index_name_or_alias)? else {
            return Ok(None);
        };
        self.index_id_from_name(&row.index_name)
    }

    /// Returns an iterator yielding rows by performing a point index scan
    /// on the index identified by `index_id`.
    pub fn index_scan_point<'a, 'p>(
        &'a self,
        index_id: IndexId,
        point: &'p [u8],
    ) -> Result<(TableId, IndexKey<'p>, IndexScanPoint<'a>)> {
        // Extract the table id, and commit/tx indices.
        let (table_id, commit_index, tx_index) = self
            .get_table_and_index(index_id)
            .ok_or_else(|| IndexError::NotFound(index_id))?;

        // Decode the key.
        let point = commit_index.index().key_from_bsatn(point).map_err(IndexError::Decode)?;

        // Get index seek iterators for the tx and committed state.
        let iter = Self::index_scan_point_inner(&self.tx_state, table_id, tx_index, commit_index, &point);
        Ok((table_id, point, iter))
    }

    /// See [`MutTxId::index_scan_point`].
    fn index_scan_point_inner<'a>(
        tx_state: &'a TxState,
        table_id: TableId,
        tx_index: Option<TableAndIndex<'a>>,
        commit_index: TableAndIndex<'a>,
        point: &IndexKey<'_>,
    ) -> IndexScanPoint<'a> {
        // Get an index seek iterator for the tx and committed state.
        let tx_iter = tx_index.map(|i| i.seek_point(point).err_into());
        let commit_iter = commit_index.seek_point(point).err_into();

        // Combine it all.
        let dt = tx_state.get_delete_table(table_id);
        ScanMutTx::combine(dt, tx_iter, commit_iter)
    }

    /// Returns an iterator yielding rows by performing a range index scan
    /// on the range-scan-compatible index identified by `index_id`.
    ///
    /// The `prefix` is equated to the first `prefix_elems` values of the index key
    /// and then `prefix_elem`th value is bounded to the left bys `rstart`
    /// and to the right by `rend`.
    pub fn index_scan_range<'de, 'a>(
        &'a self,
        index_id: IndexId,
        prefix: &'de [u8],
        prefix_elems: ColId,
        rstart: &'de [u8],
        rend: &'de [u8],
    ) -> Result<(TableId, IndexScanPointOrRange<'de, 'a>)> {
        // Extract the table id, and commit/tx indices.
        let (table_id, commit_index, tx_index) = self
            .get_table_and_index(index_id)
            .ok_or_else(|| IndexError::NotFound(index_id))?;

        // Decode the bounds.
        let bounds = commit_index
            .index()
            .bounds_from_bsatn(prefix, prefix_elems, rstart, rend)
            .map_err(IndexError::Decode)?;

        // Depending on whether this is a point or range bound,
        // we'll either do an index point or range scan.
        let iter = match bounds {
            PointOrRange::Point(point) => {
                let iter = Self::index_scan_point_inner(&self.tx_state, table_id, tx_index, commit_index, &point);
                IndexScanPointOrRange::Point(point, iter)
            }
            PointOrRange::Range(start, end) => {
                let bounds = (start.as_ref(), end.as_ref());
                let iter = Self::index_scan_range_inner(&self.tx_state, table_id, tx_index, commit_index, &bounds)
                    .map_err(|IndexCannotSeekRange| IndexError::IndexCannotSeekRange(index_id))?;
                IndexScanPointOrRange::Range(iter)
            }
            PointOrRange::Unsupported => return Err(IndexError::IndexCannotSeekRange(index_id).into()),
        };
        Ok((table_id, iter))
    }

    /// See [`MutTxId::index_scan_range`].
    #[inline(always)]
    fn index_scan_range_via_algebraic_value<'a>(
        tx_state: &'a TxState,
        table_id: TableId,
        tx_index: Option<TableAndIndex<'a>>,
        commit_index: TableAndIndex<'a>,
        bounds: &impl RangeBounds<AlgebraicValue>,
    ) -> IndexSeekRangeResult<IndexScanRanged<'a>> {
        let index = commit_index.index();
        let start = bounds.start_bound().map(|v| index.key_from_algebraic_value(v));
        let end = bounds.end_bound().map(|v| index.key_from_algebraic_value(v));
        let bounds = &(start, end);
        Self::index_scan_range_inner(tx_state, table_id, tx_index, commit_index, bounds)
    }

    /// See [`MutTxId::index_scan_range`].
    #[inline(always)]
    fn index_scan_range_inner<'a, 'b>(
        tx_state: &'a TxState,
        table_id: TableId,
        tx_index: Option<TableAndIndex<'a>>,
        commit_index: TableAndIndex<'a>,
        bounds: &impl RangeBounds<IndexKey<'b>>,
    ) -> IndexSeekRangeResult<IndexScanRanged<'a>> {
        // Get an index seek iterator for the tx and committed state.
        let tx_iter = tx_index
            .map(|i| i.seek_range(bounds))
            .transpose()
            .map(|iter| iter.map(ErrInto::new));
        let commit_iter = commit_index.seek_range(bounds).map(ErrInto::new);

        // If we don't have a range-capable index, return an error.
        let (tx_iter, commit_iter) = match (tx_iter, commit_iter) {
            (Ok(t), Ok(c)) => (t, c),
            (Err(e), _) | (_, Err(e)) => return Err(e),
        };

        // Merge the tx and committed runs in ascending key order.
        // Both runs are sorted by the index key, so a two-way merge keeps the
        // scan lazy while restoring the global key order a range scan promises.
        let dt = tx_state.get_delete_table(table_id);
        Ok(ScanMutTx::combine_range(dt, tx_iter, commit_iter, commit_index.index()))
    }

    /// Translate `index_id` to the table id, and commit/tx indices.
    fn get_table_and_index(
        &self,
        index_id: IndexId,
    ) -> Option<(TableId, TableAndIndex<'_>, Option<TableAndIndex<'_>>)> {
        // Figure out what table the index belongs to.
        let table_id = self.committed_state_write_lock.get_table_for_index(index_id)?;

        // Find the index for the commit state.
        // If we cannot find it, there's a bug.
        let commit_index = self
            .committed_state_write_lock
            .get_index_by_id_with_table(table_id, index_id)?;

        // Find the index for the tx state, if any.
        let tx_index = self.tx_state.get_index_by_id_with_table(table_id, index_id);

        Some((table_id, commit_index, tx_index))
    }

    pub fn get_next_sequence_value(&mut self, seq_id: SequenceId) -> Result<i128> {
        get_next_sequence_value(&mut self.tx_state, &mut self.committed_state_write_lock, seq_id)
    }
}

/// Either a point or range index scan iterator.
/// Produced by [`MutTxId::index_scan_range`].
pub enum IndexScanPointOrRange<'de, 'a> {
    /// A point scan iterator,
    /// with the key included as it's needed by views (read sets).
    Point(IndexKey<'de>, IndexScanPoint<'a>),
    /// A range scan iterator.
    Range(IndexScanRanged<'a>),
}

const SEQUENCE_SIMULATED_ALLOCATION_CHUNK: u16 = 4096;

/// Should the next sequence allocation skip values?
///
/// We don't want users to depend on sequence values being strictly sequential,
/// as we have in the past and may in the future used optimizations that would cause values to be skipped.
/// To prevent this, [`get_next_sequence_value`] occasionally simulates a skip ahead.
///
/// The supplied `rng` should be the one in the committed state for this purpose,
/// so that tests which rely on auto-inc sequences will be deterministic.
/// See [`CommittedState::sequence_advance_simulate_reallocation_rng`].
fn should_simulate_sequence_reallocation(rng: &mut Xoshiro128PlusPlus) -> bool {
    // Skip an average of once every 4096 values, the same as the chunk size.
    // Chosen completely arbitrarily.
    (rng.next_u32() as u16).is_multiple_of(SEQUENCE_SIMULATED_ALLOCATION_CHUNK)
}

fn get_next_sequence_value(
    tx_state: &mut TxState,
    committed_state: &mut CommittedState,
    seq_id: SequenceId,
) -> Result<i128> {
    // Allocate a new sequence value
    // Read and update the `st_sequence` row to record the new value.
    let old_seq_row_ref = iter_by_col_eq(
        tx_state,
        committed_state,
        ST_SEQUENCE_ID,
        StSequenceFields::SequenceId,
        &seq_id.into(),
    )?
    .last()
    .transpose()?
    .unwrap();
    let old_seq_row_ptr = old_seq_row_ref.pointer();
    let (seq_row, value) = {
        let mut seq_row = StSequenceRow::try_from(old_seq_row_ref)?;

        let value = seq_row.allocated;

        // We don't want users to depend on sequence values being strictly sequential,
        // as we have in the past and may in the future used optimizations that would cause values to be skipped.
        // To prevent this, skip sequence values at a low rate.
        if should_simulate_sequence_reallocation(&mut committed_state.sequence_advance_simulate_reallocation_rng) {
            // Simulate an event where you skip to the next block of 4096 values.
            // Do this by masking off the low 11 bits of the counter,
            // then incrementing the 12th bit,
            // resulting in a value that is strictly larger than the previous value,
            // and which is divisible by 4096.
            let mask = !(SEQUENCE_SIMULATED_ALLOCATION_CHUNK as i128 - 1);
            let lower = seq_row.allocated & mask;
            let higher = lower
                .checked_add(SEQUENCE_SIMULATED_ALLOCATION_CHUNK as i128)
                .ok_or(SequenceError::Overflow(value))?;
            assert!(higher > value);

            seq_row.allocated = higher;
        } else {
            seq_row.allocated = value
                .checked_add(SequenceSchema::INCREMENT)
                .ok_or(SequenceError::Overflow(value))?;
        };

        (seq_row, value)
    };

    delete(tx_state, committed_state, ST_SEQUENCE_ID, old_seq_row_ptr)?;
    // `insert::<GENERATE = false>` rather than `GENERATE = true` because:
    // - We have already checked unique constraints during `create_sequence`.
    // - Similarly, we have already applied autoinc sequences.
    // - We do not want to apply autoinc sequences again,
    //   since the system table sequence `seq_st_table_table_id_primary_key_auto`
    //   has ID 0, and would otherwise trigger autoinc.
    with_sys_table_buf(|buf| {
        to_writer(buf, &seq_row).unwrap();
        insert::<false>(tx_state, committed_state, ST_SEQUENCE_ID, buf)
    })?;

    Ok(value)
}

impl MutTxId {
    /// Create a sequence.
    /// Requires:
    /// - `seq.sequence_id == SequenceId::SENTINEL`
    /// - `seq.table_id != TableId::SENTINEL`
    /// - `seq.sequence_name` must not be used for any other database entity.
    ///
    /// Ensures:
    /// - The sequence metadata is inserted into the system tables (and other data structures reflecting them).
    /// - The returned ID is unique and not `SequenceId::SENTINEL`.
    pub fn create_sequence(&mut self, seq: SequenceSchema) -> Result<SequenceId> {
        if seq.table_id == TableId::SENTINEL {
            return Err(anyhow::anyhow!("`table_id` must not be `TableId::SENTINEL` in `{seq:#?}`").into());
        }

        let table_id = seq.table_id;
        let matching_system_table_schema = system_tables().iter().find(|s| s.table_id == table_id).cloned();

        if seq.sequence_id != SequenceId::SENTINEL && matching_system_table_schema.is_none() {
            return Err(anyhow::anyhow!("`sequence_id` must be `SequenceId::SENTINEL` in `{:#?}`", seq).into());
        }

        let sequence_id = seq.sequence_id;

        log::trace!(
            "SEQUENCE CREATING: {} for table: {} and col: {}",
            seq.sequence_name,
            table_id,
            seq.col_pos
        );

        // Insert the sequence row into st_sequences
        // NOTE: Because st_sequences has a unique index on sequence_name, this will
        // fail if the table already exists.

        // Match `bootstrap_system_tables` when creating built-in system sequences.
        // Check the built-in catalog because the reserved-ID helper also includes
        // the first user-table ID, whose sequences must start at `seq.start`.
        let allocated = if matching_system_table_schema.is_some() {
            seq.start - 1
        } else {
            seq.start
        };

        let mut sequence_row = StSequenceRow {
            sequence_id,
            sequence_name: seq.sequence_name,
            table_id,
            col_pos: seq.col_pos,
            allocated,
            increment: SequenceSchema::INCREMENT,
            start: seq.start,
            min_value: SequenceSchema::MIN_VALUE,
            max_value: SequenceSchema::MAX_VALUE,
        };
        let row = self.insert_via_serialize_bsatn(ST_SEQUENCE_ID, &sequence_row)?;
        let seq_id = row.1.collapse().read_col(StSequenceFields::SequenceId)?;
        sequence_row.sequence_id = seq_id;

        let schema: SequenceSchema = sequence_row.into();
        let ((tx_table, ..), (commit_table, ..)) = self.get_or_create_insert_table_mut(table_id)?;
        // This won't clone-write when creating a table but likely to otherwise.
        tx_table.with_mut_schema_and_clone(commit_table, |s| s.update_sequence(schema.clone()));
        self.push_schema_change(PendingSchemaChange::SequenceAdded(table_id, seq_id));

        log::trace!("SEQUENCE CREATED: id = {seq_id}");

        Ok(seq_id)
    }

    pub fn drop_sequence(&mut self, sequence_id: SequenceId) -> Result<()> {
        // Ensure the sequence exists.
        let st_sequence_ref = self
            .iter_by_col_eq(ST_SEQUENCE_ID, StSequenceFields::SequenceId, &sequence_id.into())?
            .next()
            .transpose()?
            .ok_or_else(|| TableError::IdNotFound(SystemTable::st_sequence, sequence_id.into()))?;
        let table_id = st_sequence_ref.read_col(StSequenceFields::TableId)?;
        let pointer = st_sequence_ref.pointer();

        // Delete from system tables.
        self.delete(ST_SEQUENCE_ID, pointer)?;

        let ((tx_table, ..), (commit_table, ..)) = self.get_or_create_insert_table_mut(table_id)?;
        // This likely will do a clone-write as over time?
        // The schema might have found other referents.
        let schema = commit_table
            .with_mut_schema_and_clone(tx_table, |s| s.remove_sequence(sequence_id))
            .expect("there should be a schema in the committed state if we reach here");
        self.push_schema_change(PendingSchemaChange::SequenceRemoved(table_id, schema));

        Ok(())
    }

    pub fn sequence_id_from_name(&self, seq_name: &str) -> Result<Option<SequenceId>> {
        let name = &<Box<str>>::from(seq_name).into();
        self.iter_by_col_eq(ST_SEQUENCE_ID, StSequenceFields::SequenceName, name)?
            .next()
            .transpose()?
            .map(|row| row.read_col(StSequenceFields::SequenceId))
            .transpose()
            .map_err(Into::into)
    }

    /// Inserts constraint metadata into system tables only.
    ///
    /// This is used during `create_table` where the index is already created
    /// with the correct uniqueness. For adding constraints to existing tables,
    /// use [`Self::create_constraint`] instead.
    ///
    /// Requires:
    /// - `constraint.constraint_name` must not be used for any other database entity.
    /// - `constraint.constraint_id == ConstraintId::SENTINEL`.
    /// - `constraint.table_id != TableId::SENTINEL`.
    /// - The caller is responsible for ensuring that the backing indices on
    ///   `ColSet::from(&constraint.data.unique_columns())` already have the correct
    ///   uniqueness — this method does not touch the in-memory index uniqueness.
    ///   Use [`Self::create_constraint`] if the indices need to be converted.
    ///
    /// Ensures:
    /// - The constraint metadata is inserted into the system tables (and other data structures reflecting them).
    /// - The returned ID is unique and is not `ConstraintId::SENTINEL`.
    /// - The `bool` in the return value is `true` iff a new `st_constraint` row was
    ///   inserted (and therefore a `PendingSchemaChange::ConstraintAdded` was pushed).
    ///   It is `false` if an identical row already existed (idempotent re-insertion);
    ///   in that case the schema and pending-changes list are untouched.
    fn create_st_constraint(&mut self, mut constraint: ConstraintSchema) -> Result<(ConstraintId, bool)> {
        if constraint.table_id == TableId::SENTINEL {
            return Err(anyhow::anyhow!("`table_id` must not be `TableId::SENTINEL` in `{constraint:#?}`").into());
        }

        let table_id = constraint.table_id;

        log::trace!(
            "CONSTRAINT CREATING: {} for table: {} and data: {:?}",
            constraint.constraint_name,
            table_id,
            constraint.data
        );

        // Insert the constraint row into `st_constraint`.
        // NOTE: Because `st_constraint` has a unique index on constraint_name,
        // this will fail if the table already exists.
        let constraint_row = StConstraintRow {
            table_id,
            constraint_id: constraint.constraint_id,
            constraint_name: constraint.constraint_name.clone(),
            constraint_data: constraint.data.clone().into(),
        };

        let constraint_row = self.insert_via_serialize_bsatn(ST_CONSTRAINT_ID, &constraint_row)?;
        let existed = matches!(constraint_row.1, RowRefInsertion::Existed(_));
        let constraint_id = constraint_row.1.collapse().read_col(StConstraintFields::ConstraintId)?;
        if existed {
            log::trace!("CONSTRAINT ALREADY EXISTS: {constraint_id}");
            return Ok((constraint_id, false));
        }

        let ((tx_table, ..), (commit_table, ..)) = self.get_or_create_insert_table_mut(table_id)?;
        constraint.constraint_id = constraint_id;
        // This won't clone-write when creating a table but likely to otherwise.
        tx_table.with_mut_schema_and_clone(commit_table, |s| s.update_constraint(constraint.clone()));
        self.push_schema_change(PendingSchemaChange::ConstraintAdded(
            table_id,
            constraint_id,
            vec![],
            None,
        ));

        log::trace!("CONSTRAINT CREATED: {constraint_id}");
        Ok((constraint_id, true))
    }

    /// Removes constraint metadata from system tables only.
    fn drop_st_constraint(&mut self, constraint_id: ConstraintId) -> Result<(TableId, ConstraintSchema)> {
        // Delete row in `st_constraint`.
        let st_constraint_ref = self
            .iter_by_col_eq(
                ST_CONSTRAINT_ID,
                StConstraintFields::ConstraintId,
                &constraint_id.into(),
            )?
            .next()
            .transpose()?
            .ok_or_else(|| TableError::IdNotFound(SystemTable::st_constraint, constraint_id.into()))?;
        let table_id = st_constraint_ref.read_col(StConstraintFields::TableId)?;
        self.delete(ST_CONSTRAINT_ID, st_constraint_ref.pointer())?;

        let (_, (commit_table, ..)) = self.get_or_create_insert_table_mut(table_id)?;
        let schema = commit_table
            .get_schema()
            .constraints
            .iter()
            .find(|constraint| constraint.constraint_id == constraint_id)
            .cloned()
            .expect("there should be a schema in the committed state if we reach here");

        Ok((table_id, schema))
    }

    /// Creates a constraint, making the corresponding indices unique.
    ///
    /// This inserts constraint metadata AND converts the in-memory indices
    /// from non-unique to unique. If the existing data contains duplicate
    /// values in the constrained columns, an error is returned.
    ///
    /// Pre-validation (before any system-table mutation):
    /// - the constraint must be a unique one (the only kind supported today);
    /// - the target table must already have at least one index on the constrained columns.
    pub fn create_constraint(&mut self, constraint: ConstraintSchema) -> Result<ConstraintId> {
        let table_id = constraint.table_id;

        // (a) Only unique constraints are supported at the moment. Reject anything else
        //     up front, before writing to `st_constraint`.
        let Some(cols) = constraint.data.unique_columns().cloned() else {
            return Err(anyhow::anyhow!(
                "adding non-unique constraints is not supported (constraint on table {table_id})"
            )
            .into());
        };
        let col_list: ColList = cols.into();

        // (b) A unique constraint must be backed by at least one index on the same columns.
        //     Check on the committed table; the tx table's index set is kept in lockstep
        //     with the committed one by the datastore, so agreement is an invariant.
        {
            let (_, (commit_table, _, _)) = self.get_or_create_insert_table_mut(table_id)?;
            if commit_table.get_indexes_by_cols(&col_list).is_empty() {
                return Err(anyhow::anyhow!(
                    "unique constraint on table {table_id} column(s) {col_list:?} \
                     requires at least one backing index on those columns"
                )
                .into());
            }
        }

        // (c) Validation passed — insert metadata into system tables. On any failure
        //     beyond this point, the tx rollback unwinds both the st_constraint row and
        //     the pending schema change.
        let (constraint_id, newly_inserted) = self.create_st_constraint(constraint)?;

        // If the constraint already existed in `st_constraint`, nothing new was pushed
        // to `pending_schema_changes`, and the backing indices are already in the
        // correct state. Return early — in particular, do NOT overwrite
        // `pending_schema_changes.last_mut()`, which would clobber an unrelated change.
        if !newly_inserted {
            return Ok(constraint_id);
        }

        // Re-borrow after the system-table write (self was reborrowed by create_st_constraint).
        let ((tx_table, _, tx_delete_table), (commit_table, commit_blob_store, _)) =
            self.get_or_create_insert_table_mut(table_id)?;

        // Find all indices matching these columns. Pre-validation guarantees non-empty.
        let mut index_ids: Vec<_> = commit_table
            .get_indexes_by_cols(&col_list)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        debug_assert!(
            !index_ids.is_empty(),
            "pre-validation guaranteed at least one backing index",
        );
        // Undo only indexes this constraint changes. Already-unique indexes
        // must remain unique during both immediate undo and transaction rollback.
        index_ids.retain(|id| !commit_table.indexes[id].is_unique());

        // Revert previously-made-unique `commit_table` and `tx_table` indices. Used on
        // both the committed-state duplicate path and the tx-state merge-conflict path
        // so a failing `create_constraint` leaves the tx in the same shape it had before.
        let revert = |commit_table: &mut Table, tx_table: &mut Table, up_to: usize| {
            for &id in &index_ids[..up_to] {
                if let Some(idx) = commit_table.indexes.get_mut(&id) {
                    idx.make_non_unique();
                }
                if let Some(idx) = tx_table.indexes.get_mut(&id) {
                    idx.make_non_unique();
                }
            }
        };

        // Record whether this table had a unique index before.
        let had_unique = commit_table.has_unique_index();

        // Build a human-readable error from an index's duplicate groups. Used on both the
        // committed-state and tx-state `make_unique` failure paths (`source` distinguishes
        // which one fired).
        let dup_err = |idx: &TableIndex, source: &str| {
            let duplicates = idx.iter_duplicates();
            let total = duplicates.len();
            let examples: String = duplicates
                .iter()
                .take(10)
                .map(|(val, count)| format!("  - {val:?} appears {count} times"))
                .collect::<Vec<_>>()
                .join("\n");
            anyhow::anyhow!(
                "Cannot add unique constraint on table {table_id} column(s) {col_list:?} \
                 ({source}):\n{total} duplicate group(s) found.\n{examples}{}",
                if total > 10 { "\n  ... and more" } else { "" }
            )
        };

        // Try to make each matching index unique on both tables. `make_unique` fails fast on
        // the first duplicate; only if it fails do we run `iter_duplicates` to build a
        // human-readable error (showing up to 10 duplicate groups).
        for (i, &index_id) in index_ids.iter().enumerate() {
            let commit_idx = commit_table.indexes.get_mut(&index_id).expect("index must exist");
            if commit_idx.make_unique().is_err() {
                // `make_unique` restored the failing index to non-unique on error.
                let err = dup_err(commit_idx, "committed state");
                revert(commit_table, tx_table, i);
                return Err(err.into());
            }

            // Tx table can have duplicates too (same-tx inserts before the constraint add).
            let tx_idx = tx_table.indexes.get_mut(&index_id).expect("tx index must exist");
            if tx_idx.make_unique().is_err() {
                let err = dup_err(tx_idx, "current transaction");
                // Revert the just-made-unique commit index plus any earlier pair.
                revert(commit_table, tx_table, i + 1);
                return Err(err.into());
            }
        }

        // Check that each pair of unique indices can be merged.
        for &index_id in &index_ids {
            let can_merge_result = {
                let commit_idx = &commit_table.indexes[&index_id];
                let tx_idx = &tx_table.indexes[&index_id];
                let is_deleted = |ptr: &RowPointer| tx_delete_table.contains(*ptr);
                commit_idx.can_merge(tx_idx, is_deleted)
            };
            if let Err(violation) = can_merge_result {
                let cols = commit_table.indexes[&index_id].indexed_columns().clone();
                // Revert before obtaining the `RowRef`, which can fail to fault
                // the row's blobs.
                revert(commit_table, tx_table, index_ids.len());
                let violation = commit_table
                    .get_row_ref(commit_blob_store, violation)?
                    .expect("row came from scanning the table")
                    .project(&cols)
                    .expect("cols should be valid for this table");
                return Err(anyhow::anyhow!("Unique constraint violation during merge: {violation:?}").into());
            }
        }

        // Take the pointer map if this is the first unique index.
        let pointer_map = if !had_unique {
            tx_table.take_pointer_map();
            commit_table.take_pointer_map()
        } else {
            None
        };

        // Update the pending schema change with index info.
        // The last pushed change is our ConstraintAdded from create_st_constraint.
        // Replace it with the enriched version.
        if let Some(last) = self.tx_state.pending_schema_changes.last_mut() {
            *last = PendingSchemaChange::ConstraintAdded(table_id, constraint_id, index_ids, pointer_map);
        }

        Ok(constraint_id)
    }

    /// Drops a constraint, making the corresponding indices non-unique.
    pub fn drop_constraint(&mut self, constraint_id: ConstraintId) -> Result<()> {
        let (table_id, schema) = self.drop_st_constraint(constraint_id)?;

        // If this was a unique constraint, make all matching indices non-unique.
        let unique_cols = schema.data.unique_columns().cloned();
        let made_non_unique_index_ids = if let Some(cols) = unique_cols {
            let col_list: ColList = cols.into();

            let ((tx_table, tx_blob_store, _), (commit_table, commit_blob_store, _)) =
                self.get_or_create_insert_table_mut(table_id)?;

            let index_ids: Vec<_> = commit_table
                .get_indexes_by_cols(&col_list)
                .into_iter()
                .map(|(id, _)| id)
                .collect();

            let revert = |commit_table: &mut Table, tx_table: &mut Table, up_to: usize| {
                for &index_id in &index_ids[..up_to] {
                    commit_table
                        .indexes
                        .get_mut(&index_id)
                        .expect("commit index must exist")
                        .make_unique()
                        .expect("index was unique before dropping the constraint");
                    tx_table
                        .indexes
                        .get_mut(&index_id)
                        .expect("transaction index must exist")
                        .make_unique()
                        .expect("index was unique before dropping the constraint");
                }
                commit_table.take_pointer_map();
                tx_table.take_pointer_map();
            };

            for (i, &index_id) in index_ids.iter().enumerate() {
                if let Err(e) = tx_table.make_index_non_unique(index_id, tx_blob_store) {
                    revert(commit_table, tx_table, i);
                    return Err(e.into());
                }
                if let Err(e) = commit_table.make_index_non_unique(index_id, commit_blob_store) {
                    revert(commit_table, tx_table, i + 1);
                    return Err(e.into());
                }
            }

            index_ids
        } else {
            vec![]
        };

        // We can now safely remove the constraint from the commit table's
        // schema.
        //
        // This likely will do a clone-write as over time the schema might have
        // found other referents. Delay it until all fallible index changes have
        // succeeded so rollback always has a pending change to follow.
        let ((tx_table, ..), (commit_table, ..)) = self.get_or_create_insert_table_mut(table_id)?;
        commit_table
            .with_mut_schema_and_clone(tx_table, |schema| schema.remove_constraint(constraint_id))
            .expect("constraint existed when the drop began");

        self.push_schema_change(PendingSchemaChange::ConstraintRemoved(
            table_id,
            schema,
            made_non_unique_index_ids,
        ));
        // TODO(1.0): we should also re-initialize `table` without a unique constraint.
        // unless some other unique constraint on the same columns exists.
        // NOTE(centril): is this already handled by dropping the corresponding index?
        // Probably not in the case where an index
        // with the same name goes from being unique to not unique.

        Ok(())
    }

    pub fn constraint_id_from_name(&self, constraint_name: &str) -> Result<Option<ConstraintId>> {
        self.iter_by_col_eq(
            ST_CONSTRAINT_ID,
            StConstraintFields::ConstraintName,
            &<Box<str>>::from(constraint_name).into(),
        )?
        .next()
        .transpose()?
        .map(|row| row.read_col(StConstraintFields::ConstraintId))
        .transpose()
        .map_err(Into::into)
    }

    /// Create a row level security policy.
    ///
    /// Requires:
    /// - `row_level_security_schema.table_id != TableId::SENTINEL`
    /// - `row_level_security_schema.sql` must be unique.
    ///
    /// Ensures:
    ///
    /// - The row level security policy metadata is inserted into the system tables (and other data structures reflecting them).
    /// - The returned `sql` is unique.
    pub fn create_row_level_security(&mut self, row_level_security_schema: RowLevelSecuritySchema) -> Result<RawSql> {
        if row_level_security_schema.table_id == TableId::SENTINEL {
            return Err(anyhow::anyhow!(
                "`table_id` must not be `TableId::SENTINEL` in `{row_level_security_schema:#?}`"
            )
            .into());
        }

        log::trace!(
            "ROW LEVEL SECURITY CREATING for table: {}",
            row_level_security_schema.table_id
        );

        // Insert the row into st_row_level_security
        // NOTE: Because st_row_level_security has a unique index on sql, this will
        // fail if already exists.
        let row = StRowLevelSecurityRow {
            table_id: row_level_security_schema.table_id,
            sql: row_level_security_schema.sql,
        };

        let row = self.insert_via_serialize_bsatn(ST_ROW_LEVEL_SECURITY_ID, &row)?;
        let existed = matches!(row.1, RowRefInsertion::Existed(_));
        let row_level_security_sql = row.1.collapse().read_col(StRowLevelSecurityFields::Sql)?;

        // Add the row level security to the transaction's insert table.
        self.get_or_create_insert_table_mut(row_level_security_schema.table_id)?;

        if existed {
            log::trace!("ROW LEVEL SECURITY ALREADY EXISTS: {row_level_security_sql}");
        } else {
            log::trace!("ROW LEVEL SECURITY CREATED: {row_level_security_sql}");
        }

        Ok(row_level_security_sql)
    }

    pub fn row_level_security_for_table_id(&self, table_id: TableId) -> Result<Vec<RowLevelSecuritySchema>> {
        self.iter_by_col_eq(
            ST_ROW_LEVEL_SECURITY_ID,
            StRowLevelSecurityFields::TableId,
            &table_id.into(),
        )?
        .map(|row| row.map(|row| StRowLevelSecurityRow::try_from(row).unwrap().into()))
        .collect()
    }

    pub fn drop_row_level_security(&mut self, sql: RawSql) -> Result<()> {
        let st_rls_ref = self
            .iter_by_col_eq(
                ST_ROW_LEVEL_SECURITY_ID,
                StRowLevelSecurityFields::Sql,
                &sql.clone().into(),
            )?
            .next()
            .transpose()?
            .ok_or(TableError::RawSqlNotFound(SystemTable::st_row_level_security, sql))?;
        let pointer = st_rls_ref.pointer();
        self.delete(ST_ROW_LEVEL_SECURITY_ID, pointer)?;

        Ok(())
    }

    // TODO(perf, deep-integration):
    //   When all of [`Table::read_row`], [`RowRef::new`], [`CommittedState::get`]
    //   and [`TxState::get`] become unsafe,
    //   make this method `unsafe` as well.
    //   Add the following to the docs:
    //
    // # Safety
    //
    // `pointer` must refer to a row within the table at `table_id`
    // which was previously inserted and has not been deleted since.
    //
    // See [`RowRef::new`] for more detailed requirements.
    //
    // Showing that `pointer` was the result of a call to `self.insert`
    // with `table_id`
    // and has not been passed to `self.delete`
    // is sufficient to demonstrate that a call to `self.get` is safe.
    pub fn get(&self, table_id: TableId, row_ptr: RowPointer) -> Result<Option<RowRef<'_>>> {
        if self.table_name(table_id).is_none() {
            return Err(TableError::IdNotFound(SystemTable::st_table, table_id.0).into());
        }
        Ok(match row_ptr.squashed_offset() {
            SquashedOffset::TX_STATE => Some(
                // TODO(perf, deep-integration):
                // See above. Once `TxState::get` is unsafe, justify with:
                //
                // Our invariants satisfy `TxState::get`.
                self.tx_state.get(table_id, row_ptr)?,
            ),
            SquashedOffset::COMMITTED_STATE => {
                if self.tx_state.is_deleted(table_id, row_ptr) {
                    None
                } else {
                    Some(
                        // TODO(perf, deep-integration):
                        // See above. Once `CommittedState::get` is unsafe, justify with:
                        //
                        // Our invariants satisfy `CommittedState::get`.
                        self.committed_state_write_lock.get(table_id, row_ptr)?,
                    )
                }
            }
            _ => unreachable!("Invalid SquashedOffset for row pointer: {:?}", row_ptr),
        })
    }

    /// Commits this transaction in memory, applying its changes to the committed state.
    /// This doesn't handle the persistence layer at all.
    ///
    /// IMPORTANT: This method updates the in-memory state of the database but does not make it durable.
    /// That is, the tx will not be persisted to the commitlog.
    /// Hence you should be careful when calling this method directly.
    /// In most cases you'll want to use `RelationalDB::commit_tx` which makes the tx durable.
    ///
    /// Returns:
    /// - [`TxData`], the set of inserts and deletes performed by this transaction.
    /// - [`TxMetrics`], various measurements of the work performed by this transaction.
    /// - `String`, the name of the reducer which ran during this transaction.
    pub(super) fn commit(self) -> Result<(TxOffset, TxData, TxMetrics, Option<ReducerName>)> {
        let (tx_offset, tx_data, tx_metrics, reducer, _) = self.commit_and_then(|_| {})?;
        let tx_data =
            Arc::try_unwrap(tx_data).unwrap_or_else(|_| panic!("noop commit callback must not retain tx data"));
        Ok((tx_offset, tx_data, tx_metrics, reducer))
    }

    #[allow(clippy::type_complexity)]
    pub(super) fn commit_and_then(
        mut self,
        before_release: impl FnOnce(&Arc<TxData>),
    ) -> Result<(TxOffset, Arc<TxData>, TxMetrics, Option<ReducerName>, u64)> {
        let tx_offset = self.committed_state_write_lock.next_tx_offset;
        let tx_data =
            self.committed_state_write_lock
                .merge(self.tx_state, self.read_sets, self.view_instances, &self.ctx)?;

        // Compute and keep enough info that we can
        // record metrics after the transaction has ended
        // and after the lock has been dropped.
        // Recording metrics when holding the lock is too expensive.
        let tx_metrics = TxMetrics::new(
            &self.ctx,
            self.timer,
            self.lock_wait_time,
            self.metrics,
            true,
            Some(&tx_data),
            &self.committed_state_write_lock,
        );
        let reducer = self.ctx.into_reducer_name();

        // If the transaction didn't consume an offset (i.e. it was empty),
        // report the previous offset.
        //
        // Note that technically the tx could have run against an empty database,
        // in which case we'd wrongly return zero (a non-existent transaction).
        // This doesn't happen in practice, however, as [RelationalDB::set_initialized]
        // creates a transaction.
        let tx_offset = if tx_offset == self.committed_state_write_lock.next_tx_offset {
            tx_offset.saturating_sub(1)
        } else {
            tx_offset
        };

        let tx_data = Arc::new(tx_data);
        // Capture the cached committed memory total while this transaction still owns the write lock.
        // Callers can observe this value after commit without re-entering `committed_state`.
        let datastore_memory_bytes = self.committed_state_write_lock.datastore_memory_bytes();
        before_release(&tx_data);

        Ok((tx_offset, tx_data, tx_metrics, reducer, datastore_memory_bytes))
    }

    /// Commits this transaction, applying its changes to the committed state.
    /// The lock on the committed state is converted into a read lock,
    /// and returned as a new read-only transaction.
    ///
    /// IMPORTANT: This method updates the in-memory state of the database but does not make it durable.
    /// That is, the tx will not be persisted to the commitlog.
    /// Hence you should be careful when calling this method directly.
    /// In most cases you'll want to use `RelationalDB::commit_tx_downgrade` which makes the tx durable.
    ///
    /// Returns:
    /// - [`TxData`], the set of inserts and deletes performed by this transaction.
    /// - [`TxMetrics`], various measurements of the work performed by this transaction.
    /// - [`TxId`], a read-only transaction with a shared lock on the committed state.
    pub(super) fn commit_downgrade(self, workload: Workload) -> Result<(TxData, TxMetrics, TxId)> {
        let (tx_data, tx_metrics, tx, _) = self.commit_downgrade_and_then(workload, |_| {})?;
        let tx_data =
            Arc::try_unwrap(tx_data).unwrap_or_else(|_| panic!("noop commit callback must not retain tx data"));
        Ok((tx_data, tx_metrics, tx))
    }

    pub(super) fn commit_downgrade_and_then(
        mut self,
        workload: Workload,
        before_downgrade: impl FnOnce(&Arc<TxData>),
    ) -> Result<(Arc<TxData>, TxMetrics, TxId, u64)> {
        let tx_data =
            self.committed_state_write_lock
                .merge(self.tx_state, self.read_sets, self.view_instances, &self.ctx)?;

        // Compute and keep enough info that we can
        // record metrics after the transaction has ended
        // and after the lock has been dropped.
        // Recording metrics when holding the lock is too expensive.
        let tx_metrics = TxMetrics::new(
            &self.ctx,
            self.timer,
            self.lock_wait_time,
            self.metrics,
            true,
            Some(&tx_data),
            &self.committed_state_write_lock,
        );

        let tx_data = Arc::new(tx_data);
        let datastore_memory_bytes = self.committed_state_write_lock.datastore_memory_bytes();
        before_downgrade(&tx_data);

        // Update the workload type of the execution context
        self.ctx.workload = workload.workload_type();
        let tx = TxId {
            committed_state_shared_lock: SharedWriteGuard::downgrade(self.committed_state_write_lock),
            lock_wait_time: Duration::ZERO,
            timer: Instant::now(),
            ctx: self.ctx,
            metrics: ExecutionMetrics::default(),
        };
        Ok((tx_data, tx_metrics, tx, datastore_memory_bytes))
    }

    /// Rolls back this transaction, discarding its changes.
    ///
    /// Returns:
    /// - [`TxMetrics`], various measurements of the work performed by this transaction.
    /// - `ReducerName`, the name of the reducer which ran during this transaction.
    pub fn rollback(mut self) -> (TxOffset, TxMetrics, Option<ReducerName>) {
        let offset = self.committed_state_write_lock.rollback(self.tx_state);

        // Compute and keep enough info that we can
        // record metrics after the transaction has ended
        // and after the lock has been dropped.
        // Recording metrics when holding the lock is too expensive.
        let tx_metrics = TxMetrics::new(
            &self.ctx,
            self.timer,
            self.lock_wait_time,
            self.metrics,
            false,
            None,
            &self.committed_state_write_lock,
        );
        let reducer = self.ctx.into_reducer_name();
        (offset, tx_metrics, reducer)
    }

    /// Roll back this transaction, discarding its changes.
    /// The lock on the committed state is converted into a read lock,
    /// and returned as a new read-only transaction.
    ///
    /// Returns:
    /// - [`TxMetrics`], various measurements of the work performed by this transaction.
    /// - [`TxId`], a read-only transaction with a shared lock on the committed state.
    pub fn rollback_downgrade(mut self, workload: Workload) -> (TxMetrics, TxId) {
        self.committed_state_write_lock.rollback(self.tx_state);

        // Compute and keep enough info that we can
        // record metrics after the transaction has ended
        // and after the lock has been dropped.
        // Recording metrics when holding the lock is too expensive.
        let tx_metrics = TxMetrics::new(
            &self.ctx,
            self.timer,
            self.lock_wait_time,
            self.metrics,
            false,
            None,
            &self.committed_state_write_lock,
        );

        // Update the workload type of the execution context
        self.ctx.workload = workload.workload_type();
        let tx = TxId {
            committed_state_shared_lock: SharedWriteGuard::downgrade(self.committed_state_write_lock),
            lock_wait_time: Duration::ZERO,
            timer: Instant::now(),
            ctx: self.ctx,
            metrics: ExecutionMetrics::default(),
        };

        (tx_metrics, tx)
    }
}

/// Either a row just inserted to a table or a row that already existed in some table.
pub enum RowRefInsertion<'a> {
    /// The row was just inserted.
    Inserted(RowRef<'a>),
    /// The row already existed.
    Existed(RowRef<'a>),
}

impl<'a> RowRefInsertion<'a> {
    /// Returns a row,
    /// collapsing the distinction between inserted and existing rows.
    pub(super) fn collapse(self) -> RowRef<'a> {
        let (Self::Inserted(row) | Self::Existed(row)) = self;
        row
    }
}

/// The iterator returned by [`MutTxId::index_scan_range`].
pub type IndexScanRanged<'a> = ScanMutTx<'a, ErrInto<IndexScanRangeIter<'a>, DatastoreError>>;

/// The iterator returned by [`MutTxId::index_scan_point`].
pub type IndexScanPoint<'a> = ScanMutTx<'a, ErrInto<IndexScanPointIter<'a>, DatastoreError>>;

/// The iterator returned by e.g., [`MutTxId::index_scan_range`]
/// and [`MutTxId::index_scan_point`].
///
/// This layer only handles the transactionality aspects of [`MutTxId`].
/// The specifics of a point vs. range scan or a non-index scan
/// are dealt with by `I`.
pub struct ScanMutTx<'a, I> {
    inner: ScanMutTxInner<'a, I>,
}

enum ScanMutTxInner<'a, I> {
    CommitOnly(I),
    CommitOnlyWithDeletes(FilterDeleted<'a, I>),
    Both(iter::Chain<I, I>),
    BothWithDeletes(iter::Chain<I, FilterDeleted<'a, I>>),
    BothMerged(MergeRangeByKey<'a, I, I>),
    BothMergedWithDeletes(MergeRangeByKey<'a, I, FilterDeleted<'a, I>>),
}

pub(super) struct FilterDeleted<'a, I> {
    pub(super) iter: I,
    pub(super) deletes: &'a DeleteTable,
}

impl<'a, I: Iterator<Item = Result<RowRef<'a>>>> ScanMutTx<'a, I> {
    /// Combine together a `tx_iter`, with its potential `delete_table`,
    /// with a `commit_iter`, creating a single iterator.
    fn combine(delete_table: Option<&'a DeleteTable>, tx_iter: Option<I>, commit_iter: I) -> Self {
        // Chain together the indexed rows in the tx and committed state,
        // but don't yield rows deleted in the tx state.
        use itertools::Either::*;
        use ScanMutTxInner::*;
        let commit_iter = match delete_table {
            None => Left(commit_iter),
            Some(deletes) => Right(FilterDeleted {
                iter: commit_iter,
                deletes,
            }),
        };
        // This is effectively just `tx_iter.into_iter().flatten().chain(commit_iter)`,
        // but with all the branching and `Option`s flattened to just one layer.
        let iter = match (tx_iter, commit_iter) {
            (None, Left(commit_iter)) => CommitOnly(commit_iter),
            (None, Right(commit_iter)) => CommitOnlyWithDeletes(commit_iter),
            (Some(tx_iter), Left(commit_iter)) => Both(tx_iter.chain(commit_iter)),
            (Some(tx_iter), Right(commit_iter)) => BothWithDeletes(tx_iter.chain(commit_iter)),
        };
        ScanMutTx { inner: iter }
    }

    /// Like [`ScanMutTx::combine`], but for range scans: the tx and committed
    /// runs are each sorted by the index key, so they are merged in ascending
    /// key order rather than concatenated. `index` projects the key of a row
    /// from either run (both index the same columns of the same row type).
    ///
    /// Point scans keep using [`ScanMutTx::combine`]: every row shares one key,
    /// so concatenation is already in key order and no merge is needed.
    fn combine_range(
        delete_table: Option<&'a DeleteTable>,
        tx_iter: Option<I>,
        commit_iter: I,
        index: &'a TableIndex,
    ) -> Self {
        use itertools::Either::*;
        use ScanMutTxInner::*;
        let commit_iter = match delete_table {
            None => Left(commit_iter),
            Some(deletes) => Right(FilterDeleted {
                iter: commit_iter,
                deletes,
            }),
        };
        let iter = match (tx_iter, commit_iter) {
            (None, Left(commit_iter)) => CommitOnly(commit_iter),
            (None, Right(commit_iter)) => CommitOnlyWithDeletes(commit_iter),
            (Some(tx_iter), Left(commit_iter)) => BothMerged(MergeRangeByKey::new(index, tx_iter, commit_iter)),
            (Some(tx_iter), Right(commit_iter)) => {
                BothMergedWithDeletes(MergeRangeByKey::new(index, tx_iter, commit_iter))
            }
        };
        ScanMutTx { inner: iter }
    }
}

impl<'a, I: Iterator<Item = Result<RowRef<'a>>>> Iterator for ScanMutTx<'a, I> {
    type Item = Result<RowRef<'a>>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        use ScanMutTxInner::*;
        match &mut self.inner {
            CommitOnly(it) => it.next(),
            CommitOnlyWithDeletes(it) => it.next(),
            Both(it) => it.next(),
            BothWithDeletes(it) => it.next(),
            BothMerged(it) => it.next(),
            BothMergedWithDeletes(it) => it.next(),
        }
    }
}

impl<'a, I: Iterator<Item = Result<RowRef<'a>>>> Iterator for FilterDeleted<'a, I> {
    type Item = Result<RowRef<'a>>;
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        for row in &mut self.iter {
            match row {
                Err(e) => return Some(Err(e)),
                Ok(row) => {
                    if !self.deletes.contains(row.pointer()) {
                        return Some(Ok(row));
                    }
                }
            }
        }
        None
    }
}

/// A lazy two-way merge of the two key-sorted runs of a range scan: the
/// transaction-state run (`tx`) and the committed-state run (`commit`, with
/// deletes already filtered out). Rows are yielded in ascending index-key
/// order.
///
/// Both runs are already sorted by the index key, so the merge only compares
/// the two current heads; it buffers no rows and stays lazy. Each head's key is
/// projected once, when the head is first read, and cached alongside the row so
/// a stationary head is not re-projected on every comparison.
struct MergeRangeByKey<'a, A, B> {
    /// Projects the index key from a row of either run. Both runs index the
    /// same columns of the same row type, so one index serves both.
    index: &'a TableIndex,
    tx_iter: A,
    commit_iter: B,
    /// The current head of each run, paired with its projected index key.
    tx_head: Option<(RowRef<'a>, AlgebraicValue)>,
    commit_head: Option<(RowRef<'a>, AlgebraicValue)>,
}

impl<'a, A: Iterator<Item = RowRef<'a>>, B: Iterator<Item = RowRef<'a>>> MergeRangeByKey<'a, A, B> {
    fn new(index: &'a TableIndex, mut tx_iter: A, mut commit_iter: B) -> Self {
        let tx_head = tx_iter.next().map(|row| (row, index.project_row(row)));
        let commit_head = commit_iter.next().map(|row| (row, index.project_row(row)));
        Self {
            index,
            tx_iter,
            commit_iter,
            tx_head,
            commit_head,
        }
    }
}

impl<'a, A: Iterator<Item = RowRef<'a>>, B: Iterator<Item = RowRef<'a>>> Iterator for MergeRangeByKey<'a, A, B> {
    type Item = RowRef<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        // Yield the head with the smaller key. On a tie, prefer the tx run so a
        // transaction's own rows keep precedence over committed rows, matching
        // the concatenation order this merge replaces.
        let take_tx = match (&self.tx_head, &self.commit_head) {
            (Some((_, tx_key)), Some((_, commit_key))) => tx_key <= commit_key,
            (Some(_), None) => true,
            (None, _) => false,
        };
        if take_tx {
            let (row, _) = self.tx_head.take()?;
            self.tx_head = self.tx_iter.next().map(|row| (row, self.index.project_row(row)));
            Some(row)
        } else {
            let (row, _) = self.commit_head.take()?;
            self.commit_head = self.commit_iter.next().map(|row| (row, self.index.project_row(row)));
            Some(row)
        }
    }
}

impl MutTxId {
    /// Returns the hash value for an anonymous view's empty arguments.
    pub fn anonymous_view_arg_hash() -> AlgebraicValue {
        empty_view_arg_hash_value()
    }

    /// Returns the hash value for a sender-scoped view's arguments.
    pub fn view_arg_hash(sender: Identity) -> AlgebraicValue {
        sender_view_arg_hash_value(sender)
    }

    fn get_view_instance(&self, call: &ViewCallInfo) -> Option<EffectiveViewInstance<'_>> {
        self.view_instances.get(&self.committed_state_write_lock, call)
    }

    fn effective_view_instances(&self) -> impl Iterator<Item = (&ViewCallInfo, EffectiveViewInstance<'_>)> + '_ {
        let committed = self
            .committed_state_write_lock
            .view_instances()
            .filter_map(|(call, base)| {
                EffectiveViewInstance::resolve(Some(base), self.view_instances.changes.get(call))
                    .map(|state| (call, state))
            });

        // The committed iterator above already applies tx-local overrides and
        // removals for committed calls. This second half yields only tx-local
        // inserts whose calls do not exist in committed state.
        let tx_only = self.view_instances.changes.iter().filter_map(|(call, change)| {
            if self.committed_state_write_lock.view_instance(call).is_some() {
                return None;
            }
            EffectiveViewInstance::resolve(None, Some(change)).map(|state| (call, state))
        });

        committed.chain(tx_only)
    }

    fn effective_view_instances_for_view(
        &self,
        view_id: ViewId,
    ) -> impl Iterator<Item = (&ViewCallInfo, EffectiveViewInstance<'_>)> + '_ {
        self.effective_view_instances()
            // FIXME: use a better data structure to store view instances in `CommittedState` and `MutTxId`,
            // so that this can behave like an index scan rather than a full scan and filter.
            .filter(move |(call, _)| call.view_id == view_id)
    }

    /// Is this view argument currently materialized?
    pub fn is_view_materialized(&self, call: &ViewCallInfo) -> Result<bool> {
        Ok(self.get_view_instance(call).is_some())
    }

    /// Returns the stored arguments needed to execute this materialized view argument.
    pub fn view_instance_args(&self, call: &ViewCallInfo) -> Option<ViewInstanceArgs> {
        self.get_view_instance(call).map(|state| state.args().clone())
    }

    /// Returns all materialized view instances for `view_id`, with the key each is stored under.
    pub fn materialized_view_instances_for_view(&self, view_id: ViewId) -> Vec<(ViewCallInfo, ViewInstanceArgs)> {
        self.effective_view_instances_for_view(view_id)
            .map(|(call, state)| (call.clone(), state.args().clone()))
            .collect()
    }

    /// Returns active subscribers for a materialized view.
    #[cfg(any(test, feature = "test"))]
    pub fn active_subscribers_for_view(&self, view_id: ViewId) -> Vec<(Identity, u64)> {
        let mut subscribers = Vec::new();
        for (_, state) in self.effective_view_instances_for_view(view_id) {
            // Existing identities may have an overridden count, including zero.
            for identity in state.base.active_subscribers.keys() {
                let count = state.subscriber_count(identity);
                if count > 0 {
                    subscribers.push((*identity, count));
                }
            }
            // Include new identities without repeating overridden base identities.
            if let Some(delta) = state.delta {
                for (identity, count) in &delta.subscriber_counts {
                    if *count > 0 && !state.base.active_subscribers.contains_key(identity) {
                        subscribers.push((*identity, *count));
                    }
                }
            }
        }
        subscribers
    }

    /// Updates the `last_used` timestamp for a materialized view argument.
    ///
    /// This is invoked when calling a view, but not subscribing to it.
    /// Such is the case for the sql http api.
    pub fn update_view_timestamp(&mut self, call: ViewCallInfo, args: ViewInstanceArgs) -> Result<()> {
        self.update_view_timestamp_at(call, args, now_timestamp())
    }

    /// Updates the `last_used` timestamp for a materialized view argument to an explicit value.
    pub fn update_view_timestamp_at(
        &mut self,
        call: ViewCallInfo,
        args: ViewInstanceArgs,
        last_used: Timestamp,
    ) -> Result<()> {
        let change =
            self.view_instances
                .get_or_create_change_mut(&self.committed_state_write_lock, call, args, last_used);
        change.set_last_used(last_used);
        Ok(())
    }

    /// Increment this subscriber's refcount for a materialized view argument.
    pub fn subscribe_view(&mut self, call: ViewCallInfo, args: ViewInstanceArgs, subscriber: Identity) -> Result<()> {
        let count = self
            .get_view_instance(&call)
            .map_or(0, |state| state.subscriber_count(&subscriber));
        let last_used = now_timestamp();
        let change =
            self.view_instances
                .get_or_create_change_mut(&self.committed_state_write_lock, call, args, last_used);
        change.set_subscriber_count(subscriber, count + 1);
        change.set_last_used(last_used);
        Ok(())
    }

    /// Decrement this subscriber's refcount for a materialized view argument.
    pub fn unsubscribe_view(&mut self, call: ViewCallInfo, subscriber: Identity) -> Result<()> {
        let Some(count) = self
            .get_view_instance(&call)
            .map(|state| state.subscriber_count(&subscriber))
        else {
            return Ok(());
        };
        if count == 0 {
            return Ok(());
        }

        let Some(change) = self
            .view_instances
            .get_change_mut(&self.committed_state_write_lock, call)
        else {
            return Ok(());
        };
        let last_used = now_timestamp();
        change.set_subscriber_count(subscriber, count.saturating_sub(1));
        change.set_last_used(last_used);
        Ok(())
    }

    /// Decrement this subscriber's refcount for all of their subscribed view arguments.
    pub fn unsubscribe_views(&mut self, subscriber: Identity) -> Result<()> {
        let calls = self
            .view_instances
            .active_view_calls_for_subscriber(&self.committed_state_write_lock, subscriber);

        for call in calls {
            self.unsubscribe_view(call, subscriber)?;
        }

        Ok(())
    }

    /// Clean up materialized view arguments that have no subscribers and haven’t been used recently.
    ///
    /// Expired views are cleared in batches. Each loop iteration selects up to
    /// `batch_size` expired view calls and deletes their materialized rows.
    ///
    /// `max_duration` is checked between batches, so cleanup always finishes at
    /// least one batch once it starts, even if that batch takes longer than
    /// `max_duration`.
    ///
    /// Returns the number of calls cleaned and whether more expired work is
    /// likely pending.
    pub fn clear_expired_views(
        &mut self,
        expiration_duration: Duration,
        max_duration: Duration,
        batch_size: usize,
    ) -> Result<ViewCleanupResult> {
        let start = Instant::now();
        let expiration_threshold = now_timestamp() - expiration_duration;
        let is_expired =
            |state: &EffectiveViewInstance<'_>| !state.has_subscribers() && state.last_used() < expiration_threshold;
        let mut cleaned = 0;
        let batch_size = batch_size.max(1);

        loop {
            let mut unexpired_visited_building_batch = 0;
            let filter_and_count_view_instance = |(call, state): (&ViewCallInfo, EffectiveViewInstance<'_>)| {
                if is_expired(&state) {
                    Some(call.clone())
                } else {
                    unexpired_visited_building_batch += 1;
                    None
                }
            };
            // FIXME: Use a better datastructure for `view_instances` in `CommittedState` and `MutTxId`
            // to avoid having to traverse live or recently-expired views to delete stale ones.

            let mut batch = self
                .effective_view_instances()
                .filter_map(filter_and_count_view_instance)
                .take(batch_size + 1)
                .collect::<Vec<_>>();

            log::info!(
                "[{}]: Traversed {} unexpired views to collect and delete a batch of {} expired views",
                self.ctx.database_identity,
                unexpired_visited_building_batch,
                batch.len()
            );

            let backlog = batch.len() > batch_size;
            batch.truncate(batch_size);

            for call in batch {
                let StViewRow { table_id, .. } = self.lookup_st_view(call.view_id)?;
                let table_id = table_id.expect("views have backing table");
                let rows_to_delete = self
                    .iter_by_col_eq(table_id, VIEW_ARG_HASH_COL, &call.arg_hash)?
                    .map(|res| res.map(|row| row.pointer()))
                    .collect::<Result<Vec<_>>>()?;

                for row_ptr in rows_to_delete {
                    self.delete(table_id, row_ptr)?;
                }

                self.drop_view_call_from_committed_read_set(call.clone());
                self.view_instances.remove(call);
                cleaned += 1;
            }

            if start.elapsed() >= max_duration || !backlog {
                return Ok(ViewCleanupResult { cleaned, backlog });
            }
        }
    }

    /// Clear all rows from all view tables without dropping them.
    pub fn clear_all_views(&mut self) -> Result<()> {
        for table_id in self
            .iter(ST_VIEW_ID)?
            .map(|row| StViewRow::try_from(row?))
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .filter_map(|row| row.table_id)
        {
            self.clear_table(table_id)?;
        }
        Ok(())
    }

    /// Lookup a row in `st_view` by its primary key
    fn st_view_row(&self, view_id: ViewId) -> Result<Option<StViewRow>> {
        self.iter_by_col_eq(ST_VIEW_ID, col_list![StViewFields::ViewId], &view_id.into())?
            .next()
            .transpose()?
            .map(StViewRow::try_from)
            .transpose()
    }

    /// Get the [`TableId`] for this view's backing table by probing `st_view`.
    /// Note, all views with at least one subscriber are materialized.
    pub fn get_table_id_for_view(&self, view_id: ViewId) -> Result<Option<(TableId, bool)>> {
        Ok(self
            .st_view_row(view_id)?
            .and_then(|row| row.table_id.map(|id| (id, row.is_anonymous))))
    }

    pub fn insert_st_client(
        &mut self,
        identity: Identity,
        connection_id: ConnectionId,
        jwt_payload: Option<&str>,
    ) -> Result<()> {
        let row = &StClientRow {
            identity: identity.into(),
            connection_id: connection_id.into(),
        };
        self.insert_via_serialize_bsatn(ST_CLIENT_ID, row)
            .map(|_| ())
            .inspect_err(|e| {
                log::error!(
                    "[{identity}]: insert_st_client: failed to insert client ({identity}, {connection_id}), error: {e}"
                );
            })?;
        if let Some(jwt_payload) = jwt_payload {
            self.insert_st_client_credentials(connection_id, jwt_payload)?;
        }
        Ok(())
    }

    fn insert_st_client_credentials(&mut self, connection_id: ConnectionId, jwt_payload: &str) -> Result<()> {
        let row = &StConnectionCredentialsRow {
            connection_id: connection_id.into(),
            jwt_payload: jwt_payload.to_owned(),
        };
        self.insert_via_serialize_bsatn(ST_CONNECTION_CREDENTIALS_ID, row)
            .map(|_| ())
            .inspect_err(|e| {
                log::error!("[{connection_id}]: insert_st_client_credentials: failed to insert client credentials for connection id ({connection_id}), error: {e}");
            })
    }

    fn delete_st_client_credentials(&mut self, database_identity: Identity, connection_id: ConnectionId) -> Result<()> {
        if let Err(e) = self.delete_col_eq(
            ST_CONNECTION_CREDENTIALS_ID,
            StConnectionCredentialsFields::ConnectionId.col_id(),
            &ConnectionIdViaU128::from(connection_id).into(),
        ) {
            // This is possible on restart if the database was previously running a version
            // before this system table was added.
            log::warn!(
                "[{database_identity}]: delete_st_client_credentials: attempting to delete credentials for missing connection id ({connection_id}), error: {e}"
            );
        }
        Ok(())
    }

    pub fn delete_st_client(
        &mut self,
        identity: Identity,
        connection_id: ConnectionId,
        database_identity: Identity,
    ) -> Result<()> {
        let row = &StClientRow {
            identity: identity.into(),
            connection_id: connection_id.into(),
        };
        match self
            .iter_by_col_eq(
                ST_CLIENT_ID,
                // TODO(perf, minor, centril): consider a `const_col_list([x, ..])`
                // so we know this is not computed at runtime.
                col_list![StClientFields::Identity, StClientFields::ConnectionId],
                &AlgebraicValue::product(row),
            )?
            .next()
            .transpose()?
            .map(|row| row.pointer())
        {
            Some(ptr) => self.delete(ST_CLIENT_ID, ptr).map(drop)?,
            _ => {
                log::info!(
                    "[{database_identity}]: delete_st_client: attempting to delete client ({identity}, {connection_id}), but no st_client row for that client is resident"
                );
            }
        }
        self.delete_st_client_credentials(database_identity, connection_id)
    }

    /// Look up a client row by identity and connection ID in the `st_clients` system table.
    pub fn st_client_row(&self, identity: Identity, connection_id: ConnectionId) -> Option<RowPointer> {
        let row = StClientRow {
            identity: identity.into(),
            connection_id: connection_id.into(),
        };

        self.iter_by_col_eq(
            ST_CLIENT_ID,
            col_list![StClientFields::Identity, StClientFields::ConnectionId],
            &AlgebraicValue::product(row),
        )
        .expect("failed to read from st_client system table")
        .next()
        .and_then(Result::ok)
        .map(|row| row.pointer())
    }

    /// The offset this transaction will have if it commits and consumes one.
    ///
    /// No other transaction can commit while this one holds the write lock, so the offset can't change.
    pub fn next_tx_offset(&self) -> u64 {
        self.committed_state_write_lock.next_tx_offset
    }

    /// The `st_file_storage` totals as of this transaction: zeros if there's no row yet.
    pub fn file_storage(&self) -> Result<crate::system_tables::StFileStorageRow> {
        Ok(self.file_storage_row()?.map(|(_, row)| row).unwrap_or_default())
    }

    /// Replaces the `st_file_storage` totals with `update` applied to them.
    ///
    /// Every change to `st_file` must come with one of these in the same transaction.
    pub fn update_file_storage(
        &mut self,
        update: impl FnOnce(crate::system_tables::StFileStorageRow) -> crate::system_tables::StFileStorageRow,
    ) -> Result<()> {
        use crate::system_tables::ST_FILE_STORAGE_ID;

        let (pointer, current) = match self.file_storage_row()? {
            Some((pointer, row)) => (Some(pointer), row),
            None => (None, Default::default()),
        };
        let updated = update(current);
        if updated == current {
            return Ok(());
        }
        if let Some(pointer) = pointer {
            let deleted = self.delete(ST_FILE_STORAGE_ID, pointer)?;
            assert!(deleted, "the `st_file_storage` row just read must exist");
        }
        self.insert_via_serialize_bsatn(ST_FILE_STORAGE_ID, &updated)?;
        Ok(())
    }

    fn file_storage_row(&self) -> Result<Option<(RowPointer, crate::system_tables::StFileStorageRow)>> {
        use crate::system_tables::{StFileStorageRow, ST_FILE_STORAGE_ID};

        let mut rows = self.iter(ST_FILE_STORAGE_ID)?;
        let Some(row) = rows.next().transpose()? else {
            return Ok(None);
        };
        let pointer = row.pointer();
        let totals = StFileStorageRow::try_from(row)?;
        assert!(rows.next().is_none(), "`st_file_storage` holds a single row");
        Ok(Some((pointer, totals)))
    }

    pub fn insert_via_serialize_bsatn<'a, T: Serialize>(
        &'a mut self,
        table_id: TableId,
        row: &T,
    ) -> Result<(ColList, RowRefInsertion<'a>, InsertFlags)> {
        thread_local! {
            static BUF: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
        }
        BUF.with_borrow_mut(|buf| {
            buf.clear();
            to_writer(buf, row).unwrap();
            self.insert::<true>(table_id, buf)
        })
    }

    fn st_inbound_stream_row(&self, sender: Identity, stream_id: u64) -> Result<Option<StInboundStreamRow>> {
        let key = AlgebraicValue::Product(product![IdentityViaU256(sender), stream_id]);
        self.iter_by_col_eq(
            ST_INBOUND_STREAM_ID,
            col_list![StInboundStreamFields::SenderIdentity, StInboundStreamFields::StreamId],
            &key,
        )?
        .map(|row| StInboundStreamRow::try_from(row?))
        .next()
        .transpose()
    }

    /// Return the highest contiguous inbound sequence already applied for a stream.
    pub fn inbound_idc_applied_prefix(&self, sender: Identity, stream_id: u64) -> Result<u64> {
        Ok(self
            .st_inbound_stream_row(sender, stream_id)?
            .map_or(0, |row| row.applied_prefix))
    }

    /// Look up a retained inbound result for replaying a duplicate delivery.
    pub fn inbound_idc_outcome(&self, sender: Identity, stream_id: u64, seq: u64) -> Result<Option<StInboundMsgRow>> {
        let key = AlgebraicValue::Product(product![IdentityViaU256(sender), stream_id, seq]);
        self.iter_by_col_eq(
            ST_INBOUND_MSG_ID,
            col_list![
                StInboundMsgFields::SenderIdentity,
                StInboundMsgFields::StreamId,
                StInboundMsgFields::Seq
            ],
            &key,
        )?
        .map(|row| StInboundMsgRow::try_from(row?))
        .next()
        .transpose()
    }

    /// Store the result of applying an inbound IDC message.
    ///
    /// The applied prefix is kept separately from retained message results so old
    /// results can be trimmed after ack without allowing old messages to run again.
    /// Outcomes are immutable: retries must replay the first durable decision.
    pub fn record_inbound_idc_outcome(
        &mut self,
        sender: Identity,
        stream_id: u64,
        seq: u64,
        result_status: StInboundMsgResultStatus,
        result_payload: Bytes,
    ) -> Result<()> {
        if let Some(row) = self.st_inbound_stream_row(sender, stream_id)? {
            self.delete_by_row_value(ST_INBOUND_STREAM_ID, &row.clone().into())?;
        }
        self.insert_via_serialize_bsatn(
            ST_INBOUND_STREAM_ID,
            &StInboundStreamRow {
                sender_identity: IdentityViaU256(sender),
                stream_id,
                applied_prefix: seq,
            },
        )?;

        let (_, inserted, _) = self.insert_via_serialize_bsatn(
            ST_INBOUND_MSG_ID,
            &StInboundMsgRow {
                sender_identity: IdentityViaU256(sender),
                stream_id,
                seq,
                result_status,
                result_payload,
            },
        )?;
        if matches!(inserted, RowRefInsertion::Existed(_)) {
            return Err(
                anyhow!("IDC outcome already exists for sender {sender}, stream {stream_id}, seq {seq}").into(),
            );
        }
        Ok(())
    }

    /// Delete retained inbound results the sender has acknowledged.
    pub fn trim_inbound_idc_outcomes(&mut self, sender: Identity, stream_id: u64, ack_prefix: u64) -> Result<()> {
        let start = AlgebraicValue::Product(product![IdentityViaU256(sender), stream_id, 0u64]);
        let end = AlgebraicValue::Product(product![IdentityViaU256(sender), stream_id, ack_prefix]);
        // Bound all three index columns so repeated acknowledgments do not scan
        // newer outcomes or copy their payloads.
        let rows = self
            .iter_by_col_range(
                ST_INBOUND_MSG_ID,
                col_list![
                    StInboundMsgFields::SenderIdentity,
                    StInboundMsgFields::StreamId,
                    StInboundMsgFields::Seq
                ],
                start..=end,
            )?
            .map(|row| Ok(row?.pointer()))
            .collect::<Result<Vec<_>>>()?;
        for row in rows {
            self.delete(ST_INBOUND_MSG_ID, row)?;
        }
        Ok(())
    }

    /// Read the stable IDC message id from the user-visible outbox row.
    fn outbox_message_id(outbox_table_id: TableId, schema: &TableSchema, row_ref: &RowRef<'_>) -> Result<u64> {
        let msg_col = schema
            .primary_key
            .ok_or_else(|| anyhow::anyhow!("outbox table {outbox_table_id:?} must have a primary key"))?;
        Ok(row_ref.read_col::<u64>(msg_col)?)
    }

    /// Read the receiver database identity from the user-visible outbox row.
    fn outbox_target_identity(
        outbox_table_id: TableId,
        schema: &TableSchema,
        row_ref: &RowRef<'_>,
    ) -> Result<IdentityViaU256> {
        let target_col = schema
            .outbox
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("table {outbox_table_id:?} is not an outbox table"))?
            .target_column;
        let AlgebraicValue::Product(identity) = row_ref.read_col::<AlgebraicValue>(target_col)? else {
            return Err(anyhow::anyhow!("outbox target column must be an Identity").into());
        };
        let Some(value) = identity.elements[0].as_u256() else {
            return Err(anyhow::anyhow!("outbox target column must be an Identity").into());
        };
        Ok(IdentityViaU256(Identity::from_u256(**value)))
    }

    /// Read the message id and receiver identity from the user-visible outbox row.
    fn read_outbox_msg_id_and_target_identity(
        &self,
        outbox_table_id: TableId,
        row_ptr: RowPointer,
    ) -> Result<(u64, IdentityViaU256)> {
        let schema = self.schema_for_table(outbox_table_id)?;
        let row_ref = self
            .get(outbox_table_id, row_ptr)?
            .ok_or_else(|| TableError::IdNotFound(SystemTable::st_table, outbox_table_id.0))?;
        let msg_id = Self::outbox_message_id(outbox_table_id, &schema, &row_ref)?;
        let target_identity = Self::outbox_target_identity(outbox_table_id, &schema, &row_ref)?;
        Ok((msg_id, target_identity))
    }

    /// Find the stream row for this outbox table and receiver.
    fn st_outbound_stream_row(
        &self,
        outbox_table_id: TableId,
        target_identity: IdentityViaU256,
    ) -> Result<Option<StOutboundStreamRow>> {
        let stream_key = AlgebraicValue::Product(product![outbox_table_id, target_identity]);
        self.iter_by_col_eq(
            ST_OUTBOUND_STREAM_ID,
            col_list![
                StOutboundStreamFields::OutboxTableId,
                StOutboundStreamFields::TargetIdentity
            ],
            &stream_key,
        )?
        .next()
        .transpose()?
        .map(StOutboundStreamRow::try_from)
        .transpose()
    }

    /// Find the pending delivery for this outbox row.
    fn st_outbound_msg(&self, stream_id: u64, msg_id: u64) -> Result<Option<StOutboundMsgRow>> {
        let msg_key = AlgebraicValue::Product(product![stream_id, msg_id]);
        self.iter_by_col_eq(
            ST_OUTBOUND_MSG_ID,
            col_list![StOutboundMsgFields::StreamId, StOutboundMsgFields::MsgId],
            &msg_key,
        )?
        .map(|row| StOutboundMsgRow::try_from(row?))
        .next()
        .transpose()
    }

    /// Reserve the next sequence number for this outbox table and receiver.
    ///
    /// `stream` is the existing stream row for this `(outbox_table_id, target_identity)`.
    /// Pass `None` when reserving the first sequence number for a new stream.
    ///
    /// Creates the stream row for the first message.
    fn advance_st_outbound_stream(
        &mut self,
        outbox_table_id: TableId,
        target_identity: IdentityViaU256,
        stream: Option<StOutboundStreamRow>,
    ) -> Result<(u64, u64)> {
        let (stream_id, seq, ack_prefix) = if let Some(row) = stream {
            self.delete_by_row_value(ST_OUTBOUND_STREAM_ID, &row.clone().into())?;
            (row.stream_id, row.next_seq, row.ack_prefix)
        } else {
            // `stream_id = 0` asks the auto-inc column to allocate the durable stream id.
            (0, INITIAL_OUTBOUND_STREAM_NEXT_SEQ, INITIAL_OUTBOUND_STREAM_ACK_PREFIX)
        };

        let inserted = self.insert_via_serialize_bsatn(
            ST_OUTBOUND_STREAM_ID,
            &StOutboundStreamRow {
                stream_id,
                outbox_table_id,
                target_identity,
                next_seq: seq + 1,
                ack_prefix,
            },
        )?;
        let stream_id = inserted.1.collapse().read_col(StOutboundStreamFields::StreamId)?;
        Ok((stream_id, seq))
    }

    /// Retain the queued message until the IDC actor sends it and observes the result.
    fn insert_st_outbound_msg(&mut self, stream_id: u64, msg_id: u64, seq: u64) -> Result<StOutboundMsgRow> {
        let row = StOutboundMsgRow {
            stream_id,
            msg_id,
            seq,
            retry_count: 0,
            last_transport_error: None,
            result_status: None,
            result_payload: None,
        };
        self.insert_via_serialize_bsatn(ST_OUTBOUND_MSG_ID, &row)?;
        Ok(row)
    }

    pub fn record_outbound_idc_transport_error(&mut self, stream_id: u64, seq: u64, reason: String) -> Result<()> {
        let Some(row) = self.outbound_msg_by_stream_seq(stream_id, seq)? else {
            return Ok(());
        };
        let ptr = row.pointer();
        let mut current = StOutboundMsgRow::try_from(row)?;
        self.delete(ST_OUTBOUND_MSG_ID, ptr)?;
        current.retry_count = current.retry_count.saturating_add(1);
        current.last_transport_error = Some(reason);
        self.insert_via_serialize_bsatn(ST_OUTBOUND_MSG_ID, &current)?;
        Ok(())
    }

    pub fn record_outbound_idc_result(
        &mut self,
        stream_id: u64,
        seq: u64,
        result_status: StInboundMsgResultStatus,
        result_payload: Bytes,
    ) -> Result<()> {
        let Some(row) = self.outbound_msg_by_stream_seq(stream_id, seq)? else {
            return Ok(());
        };
        let ptr = row.pointer();
        let mut current = StOutboundMsgRow::try_from(row)?;
        self.delete(ST_OUTBOUND_MSG_ID, ptr)?;
        current.last_transport_error = None;
        current.result_status = Some(result_status);
        current.result_payload = Some(result_payload);
        self.insert_via_serialize_bsatn(ST_OUTBOUND_MSG_ID, &current)?;
        Ok(())
    }

    /// Retire the next consecutive message. Repeated acknowledgments are a no-op.
    pub fn ack_outbound_idc_msg(&mut self, stream_id: u64, seq: u64) -> Result<()> {
        let Some(row) = self.outbound_msg_by_stream_seq(stream_id, seq)? else {
            return Ok(());
        };
        let ptr = row.pointer();
        let mut stream = self
            .st_outbound_stream_by_id(stream_id)?
            .ok_or_else(|| anyhow!("pending IDC message has no outbound stream {stream_id}"))?;
        if stream.ack_prefix.checked_add(1) != Some(seq) {
            return Err(anyhow!(
                "IDC stream {stream_id} cannot acknowledge sequence {seq} after acknowledgment {}",
                stream.ack_prefix
            )
            .into());
        }

        self.delete(ST_OUTBOUND_MSG_ID, ptr)?;
        self.delete_by_row_value(ST_OUTBOUND_STREAM_ID, &stream.clone().into())?;
        stream.ack_prefix = seq;
        self.insert_via_serialize_bsatn(ST_OUTBOUND_STREAM_ID, &stream)?;
        Ok(())
    }

    /// Record the runtime state for a newly-inserted outbox row.
    ///
    /// Module code writes only the user outbox table. This mirrors that insert into
    /// system tables so the host IDC actor can send messages outside the reducer tx.
    /// Returns the pending message for notifying the actor without another index lookup.
    #[cold]
    #[inline(never)]
    pub fn record_outbox_insert(&mut self, outbox_table_id: TableId, row_ptr: RowPointer) -> Result<StOutboundMsgRow> {
        let (msg_id, target_identity) = self.read_outbox_msg_id_and_target_identity(outbox_table_id, row_ptr)?;
        let stream = self.st_outbound_stream_row(outbox_table_id, target_identity)?;

        // Check before advancing the stream so idempotent calls do not burn sequence numbers
        // or duplicate sends.
        if let Some(stream) = &stream
            && let Some(row) = self.st_outbound_msg(stream.stream_id, msg_id)?
        {
            return Ok(row);
        }
        let (stream_id, seq) = self.advance_st_outbound_stream(outbox_table_id, target_identity, stream)?;
        self.insert_st_outbound_msg(stream_id, msg_id, seq)
    }

    /// Insert a row, encoded in BSATN, into a table.
    ///
    /// Zero placeholders, i.e., sequence triggers,
    /// in auto-inc columns in the new row will be replaced with generated values
    /// if and only if `GENERATE` is true.
    /// This method is called with `GENERATE` false when updating the `st_sequence` system table.
    ///
    /// Requires:
    /// - `table_id` must refer to a valid table for the database at `database_identity`.
    /// - `row` must be a valid row for the table at `table_id`.
    ///
    /// Returns:
    /// - a list of columns which have been replaced with generated values.
    /// - a ref to the inserted row.
    /// - any insert flags.
    pub(super) fn insert<const GENERATE: bool>(
        &mut self,
        table_id: TableId,
        row: &[u8],
    ) -> Result<(ColList, RowRefInsertion<'_>, InsertFlags)> {
        insert::<GENERATE>(&mut self.tx_state, &mut self.committed_state_write_lock, table_id, row)
    }
}

/// Insert a row, encoded in BSATN, into a table.
///
/// Zero placeholders, i.e., sequence triggers,
/// in auto-inc columns in the new row will be replaced with generated values
/// if and only if `GENERATE` is true.
/// This method is called with `GENERATE` false when updating the `st_sequence` system table.
///
/// Requires:
/// - `table_id` must refer to a valid table for the database at `database_identity`.
/// - `row` must be a valid row for the table at `table_id`.
///
/// Returns:
/// - list of columns which have been replaced with generated values.
/// - a pointer to the inserted row.
/// - the number of bytes added to the tx blob store.
/// - The "tx table for insertion" for further processing.
/// - The "commit table for insertion" for further processing.
fn insert_physically_maybe_generate<'a, const GENERATE: bool>(
    tx_state: &'a mut TxState,
    committed_state: &'a mut CommittedState,
    table_id: TableId,
    row: &[u8],
) -> Result<(
    PinnedRow,
    ColList,
    BlobNumBytes,
    TxTableForInsertion<'a>,
    CommitTableForInsertion<'a>,
)> {
    // Get the insert table, so we can write the row into it.
    let (tx_table, tx_blob_store, _) = {
        let (commit_table, ..) = committed_state.get_table_and_blob_store(table_id)?;
        tx_state.get_table_and_blob_store_or_create_from(table_id, commit_table)
    };

    // 1. Insert the physical row.
    let (tx_row_ref, blob_bytes) = tx_table.insert_physically_bsatn(tx_blob_store, row)?;
    let tx_pinned_row = tx_row_ref.into_pinned_row();
    // 2. Optionally: Detect, generate, write sequence values.
    let (tx_parts, gen_cols) = if GENERATE {
        // When `GENERATE` is enabled, we're instructed to deal with sequence value generation.
        // Collect all the columns with sequences that need generation.
        let (cols_to_gen, seqs_to_use) = unsafe { tx_table.sequence_triggers_for(tx_pinned_row.clone()) };

        // Generate a value for every column in the row that needs it.
        let mut seq_vals: SmallVec<[i128; 1]> = <_>::default();
        for sequence_id in seqs_to_use {
            seq_vals.push(get_next_sequence_value(tx_state, committed_state, sequence_id)?);
        }

        // Write the generated values to the physical row at `tx_row_ptr`.
        // We assume here that column with a sequence is of a sequence-compatible type.
        // SAFETY: After `get_table_and_blob_store_or_create_from` there's a insert and delete table.
        let (tx_table, tx_blob_store, delete_table) = unsafe { tx_state.assume_present_get_mut_table(table_id) };
        for (col_id, seq_val) in cols_to_gen.iter().zip(seq_vals) {
            // SAFETY:
            // - `self.is_row_present(row)` holds as we haven't deleted the row.
            // - `col_id` is a valid column, and has a sequence, so it must have a primitive type.
            unsafe { tx_table.write_gen_val_to_col(col_id, &tx_pinned_row, seq_val) };
        }

        ((tx_table, tx_blob_store, delete_table), cols_to_gen)
    } else {
        // When `GENERATE` is not enabled, avoid sequence generation.
        // This branch is hit when inside sequence generation itself, to avoid infinite recursion.
        // SAFETY: After `get_table_and_blob_store_or_create_from` there's a insert and delete table.
        let tx_parts = unsafe { tx_state.assume_present_get_mut_table(table_id) };
        (tx_parts, ColList::empty())
    };

    let commit_parts = committed_state.get_table_and_blob_store(table_id)?;
    Ok((tx_pinned_row, gen_cols, blob_bytes, tx_parts, commit_parts))
}

/// Insert a row, encoded in BSATN, into a table.
///
/// Zero placeholders, i.e., sequence triggers,
/// in auto-inc columns in the new row will be replaced with generated values
/// if and only if `GENERATE` is true.
/// This method is called with `GENERATE` false when updating the `st_sequence` system table.
///
/// Requires:
/// - `table_id` must refer to a valid table for the database at `database_identity`.
/// - `row` must be a valid row for the table at `table_id`.
///
/// Returns:
/// - a list of columns which have been replaced with generated values.
/// - a ref to the inserted row.
/// - any insert flags.
pub(super) fn insert<'a, const GENERATE: bool>(
    tx_state: &'a mut TxState,
    committed_state: &'a mut CommittedState,
    table_id: TableId,
    row: &[u8],
) -> Result<(ColList, RowRefInsertion<'a>, InsertFlags)> {
    let (
        tx_pinned_row,
        gen_cols,
        blob_bytes,
        (tx_table, tx_blob_store, delete_table),
        (commit_table, commit_blob_store, _),
    ) = insert_physically_maybe_generate::<GENERATE>(tx_state, committed_state, table_id, row)?;

    let insert_flags = InsertFlags {
        is_scheduler_table: tx_table.is_scheduler(),
        is_outbox_table: tx_table.is_outbox(),
    };
    let ok = |row_ref| Ok((gen_cols, row_ref, insert_flags));

    // `CHECK_SAME_ROW = true`, as there might be an identical row already in the tx state.
    // Keep the original page/blob pins for subsequent checks, cleanup, and the
    // returned RowRef. Confirmation consumes a clone, which shares those pins.
    // SAFETY: Physical insertion created this row in tx_table. Sequence generation
    // only changed column values; no operation has deleted the row.
    let res = unsafe { tx_table.confirm_insertion::<true>(tx_blob_store, tx_pinned_row.clone(), blob_bytes) };

    match res {
        Ok((tx_row_hash, _)) => {
            // The `tx_row_ref` was not previously present in insert tables,
            // but may still be a set-semantic conflict
            // or may violate a unique constraint with a row in the committed state.
            // We'll check the set-semantic aspect in (1) and the constraint in (2).

            // (1) Rule out a set-semantic conflict with the committed state.
            // SAFETY:
            // - `commit_table` and `tx_table` use the same schema
            //   because `tx_table` is derived from `commit_table`.
            // - Confirmation kept the row held by tx_pinned_row live.
            let existing_row = {
                // Reuse the new row's existing pins only for this lookup, so
                // the temporary table borrow ends before cleanup or mutation.
                let row = unsafe { tx_table.get_row_ref_from_pinned_unchecked(tx_pinned_row.clone()) };
                unsafe { Table::find_same_row(commit_table, &row, tx_row_hash) }
            };
            let commit_ptr = match existing_row {
                Ok((_, commit_ptr)) => commit_ptr,
                Err(error) => {
                    // Lookup can fault after confirmation has indexed and counted
                    // the new row. Restore tx state before propagating the error.
                    // SAFETY: Lookup did not delete this row; tx_pinned_row
                    // still retains its page and blob pins, so cleanup cannot fault.
                    unsafe { tx_table.delete_unchecked(tx_blob_store, tx_pinned_row) };
                    return Err(error.into());
                }
            };
            if let Some(commit_ptr) = commit_ptr {
                // (insert_undelete)
                // -----------------------------------------------------
                // If `row` was already present in the committed state,
                // either this is a set-semantic duplicate,
                // or the row is marked as deleted, so we will undelete it
                // and leave it in the committed state.
                // Either way, it should not appear in the insert tables,
                // so roll back the insertion.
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
                // SAFETY: This confirmed row is still live in tx_table, and
                // tx_pinned_row retains its page and blob pins.
                unsafe { tx_table.delete_unchecked(tx_blob_store, tx_pinned_row) };

                // Loading the existing row can fault on its blobs. Finish this
                // before undeleting it, so an error preserves any prior deletion.
                // SAFETY: `find_same_row` found a live row in `commit_table`.
                let row_ref = unsafe { commit_table.get_row_ref_unchecked(commit_blob_store, commit_ptr) }?;

                // It's possible that `row` appears in the committed state,
                // but is marked as deleted.
                // In this case, undelete it, so it remains in the committed state.
                delete_table.remove(commit_ptr);

                return ok(RowRefInsertion::Existed(row_ref));
            }

            // Pacify the borrow checker.
            // SAFETY: `tx_pinned_row` is still correct for `tx_table` per (PC.INS.1).
            // as there haven't been any interleaving `&mut` calls that could invalidate the pointer.
            let tx_row_ref = unsafe { tx_table.get_row_ref_from_pinned_unchecked(tx_pinned_row.clone()) };

            // (2) The `tx_row_ref` did not violate a unique constraint *within* the `tx_table`,
            // but it could do so wrt., `commit_table`,
            // assuming the conflicting row hasn't been deleted since.
            // Ensure that it doesn't, or roll back the insertion.
            let is_deleted = |commit_ptr| delete_table.contains(commit_ptr);
            // SAFETY: `commit_table.row_layout() == tx_row_ref.row_layout()` holds
            // as the `tx_table` is derived from `commit_table`.
            let res = unsafe { commit_table.check_unique_constraints(&tx_row_ref, |ixs| ixs, is_deleted) };
            drop(tx_row_ref);
            if let Err(e) = res {
                // There was a constraint violation, so undo the insertion.
                // SAFETY: Constraint checking did not delete the confirmed row;
                // its page and blob pins remain held by tx_pinned_row.
                unsafe { tx_table.delete_unchecked(tx_blob_store, tx_pinned_row) };
                return Err(IndexError::from(e).into());
            }

            // SAFETY: `tx_pinned_row` is still correct for `tx_table` per (PC.INS.1).
            // as there haven't been any interleaving `&mut` calls that could invalidate the pointer.
            let row_ref = unsafe { tx_table.get_row_ref_from_pinned_unchecked(tx_pinned_row) };
            ok(RowRefInsertion::Inserted(row_ref))
        }
        // `row` previously present in insert tables; do nothing but return `ptr`.
        Err(InsertError::Duplicate(DuplicateError(ptr))) => {
            // SAFETY: `tx_table` told us that `ptr` refers to a valid row in it.
            let row_ref = unsafe { tx_table.get_row_ref_unchecked(tx_blob_store, ptr) }?;
            ok(RowRefInsertion::Existed(row_ref))
        }
        // Unwrap these error into `TableError::{IndexError, Bflatn}`:
        Err(InsertError::IndexError(e)) => Err(IndexError::from(e).into()),
        Err(InsertError::Bflatn(e)) => Err(TableError::Bflatn(e).into()),
        Err(InsertError::Table(e)) => Err(e.into()),
    }
}

impl MutTxId {
    /// Update a row, encoded in BSATN, into a table.
    ///
    /// Zero placeholders, i.e., sequence triggers,
    /// in auto-inc columns in the new row will be replaced with generated values.
    ///
    /// The old row is found by projecting `row` to the columns of `index_id`.
    ///
    /// Requires:
    /// - `table_id` must refer to a valid table for the database at `database_identity`.
    /// - `index_id` must refer to a valid index in the table.
    /// - `row` must be a valid row for the table at `table_id`.
    ///
    /// Returns:
    /// - a list of columns which have been replaced with generated values.
    /// - a ref to the new row.
    /// - any update flags.
    pub(crate) fn update(
        &mut self,
        table_id: TableId,
        index_id: IndexId,
        row: &[u8],
    ) -> Result<(ColList, RowRefInsertion<'_>, UpdateFlags)> {
        // Insert the physical row into the tx insert table
        // and possibly generate sequence values.
        //
        // As we are provided the `row` encoded in BSATN,
        // and since we don't have a convenient way to BSATN to a set of columns,
        // we cannot really do an in-place update in the row-was-in-tx-state case.
        // So we will begin instead by inserting the row physically to the tx state and project that.
        let (
            tx_pinned_row,
            cols_to_gen,
            blob_bytes,
            (tx_table, tx_blob_store, del_table),
            (commit_table, commit_blob_store, _),
        ) = insert_physically_maybe_generate::<true>(
            &mut self.tx_state,
            &mut self.committed_state_write_lock,
            table_id,
            row,
        )?;

        let update_flags = UpdateFlags {
            is_scheduler_table: tx_table.is_scheduler(),
            is_outbox_table: tx_table.is_outbox(),
        };
        let ok = |row_ref| Ok((cols_to_gen, row_ref, update_flags));

        let err = 'error: {
            // This macros can be thought of as a `throw $e` within `'error`.
            // TODO(centril): Get rid of this once we have stable `try` blocks or polonius.
            macro_rules! throw {
                ($e:expr) => {
                    break 'error $e.into()
                };
            }

            // Check that the index exists and is unique.
            // It's sufficient to check the committed state.
            let Some(commit_index) = commit_table.get_index_by_id(index_id) else {
                throw!(IndexError::NotFound(index_id));
            };
            if !commit_index.is_unique() {
                throw!(IndexError::NotUnique(index_id));
            }

            // SAFETY: `tx_table.is_row_present(tx_row_ptr)` holds as we just inserted it.
            let tx_row_ref = unsafe { tx_table.get_row_ref_from_pinned_unchecked(tx_pinned_row.clone()) };

            // Derive the key of `tx_row_ref` for `commit_index`.
            // SAFETY: `tx_row_ref`'s table is derived from `commit_index`'s table,
            // so the row layouts match and thus,
            // `commit_index`'s key type is the same as the type of `row_ref`
            // projected to `commit_index.indexed_columns`.
            let index_key = commit_index.project_row(&tx_row_ref);

            // Try to find the old row first in the committed state using the `index_key`.
            let mut old_commit_del_ptr = None;
            let commit_old_ptr = commit_index
                .seek_point(&commit_index.key_from_algebraic_value(&index_key))
                .next()
                .filter(|&ptr| {
                    // Was committed row previously deleted in this TX?
                    let deleted = del_table.contains(ptr);
                    // If so, remember it in case it was identical to the new row.
                    old_commit_del_ptr = deleted.then_some(ptr);
                    !deleted
                });

            // Ensure that the new row does not violate other commit table unique constraints.
            let is_deleted = |commit_ptr| {
                commit_old_ptr.is_some_and(|old_ptr| old_ptr == commit_ptr) || del_table.contains(commit_ptr)
            };
            // SAFETY: `commit_table.row_layout() == new_row.row_layout()` holds
            // as the `tx_table` is derived from `commit_table`.
            if let Err(e) = unsafe {
                commit_table.check_unique_constraints(
                    &tx_row_ref,
                    // Don't check this index since we'll do a 1-1 old/new replacement.
                    |ixs| ixs.filter(|&(&id, _)| id != index_id),
                    is_deleted,
                )
            } {
                drop(tx_row_ref);
                throw!(IndexError::from(e));
            }

            let missing_index_key = commit_index.project_row(&tx_row_ref);
            drop(tx_row_ref);
            let tx_row_ptr = if let Some(old_ptr) = commit_old_ptr {
                // Row was found in the committed state!
                //
                // If the new row is the same as the old,
                // skip the update altogether to match the semantics of `Self::insert`.
                //
                // A comparison fault must reach the unconfirmed-row cleanup below.
                // SAFETY:
                // 1. `tx_table` is derived from `commit_table` so they have the same layouts.
                // 2. `old_ptr` was found in an index of `commit_table`, so we know it is valid.
                // 3. we just inserted `tx_row_ptr` into `tx_table`, so we know it is valid.
                let same_row =
                    match unsafe { Table::eq_row_in_page(commit_table, old_ptr, tx_table, tx_pinned_row.pointer()) } {
                        Ok(same_row) => same_row,
                        Err(error) => throw!(error),
                    };
                if same_row {
                    // SAFETY: `tx_table.is_row_present(tx_row_ptr)` holds, as noted in 3.
                    unsafe { tx_table.delete_internal_skip_pointer_map(tx_blob_store, tx_pinned_row) };
                    // SAFETY: `commit_table.is_row_present(old_ptr)` holds, as noted in 2.
                    let row_ref = unsafe { commit_table.get_row_ref_unchecked(commit_blob_store, old_ptr) }?;
                    return ok(RowRefInsertion::Existed(row_ref));
                }

                // Check constraints and confirm the insertion of the new row.
                //
                // `CHECK_SAME_ROW = false`,
                // as we know there's a row (`old_ptr`) in the committed state with,
                // for columns `C`, a unique value X.
                // For `row` to be identical to another row in the tx state,
                // it must have the value `X` for `C`,
                // but it cannot, as the committed state already has `X` for `C`.
                // So we don't need to check the tx state for a duplicate row.
                //
                // Confirmation consumes the clone; retain the original page/blob
                // pins to return the replacement after changing the deletion marker.
                // SAFETY: The replacement is still live in tx_table. Sequence
                // generation and the checks above have not deleted it.
                // On error, confirmation removes the replacement; return directly
                // without running the unconfirmed-row cleanup below.
                let (_, tx_row_ptr) =
                    unsafe { tx_table.confirm_insertion::<false>(tx_blob_store, tx_pinned_row.clone(), blob_bytes) }?;

                // Delete the old row.
                del_table.insert(old_ptr);
                tx_row_ptr
            } else if let Some(old_ptr) = tx_table
                .get_index_by_id(index_id)
                .and_then(|index| index.seek_point(&index.key_from_algebraic_value(&index_key)).next())
            {
                // Row was found in the tx state!

                // SAFETY: `tx_table.is_row_present(tx_row_ptr)` and `tx_table.is_row_present(old_ptr)` both hold
                // as we've deleted neither.
                // In particular, the `write_gen_val_to_col` call does not remove the row.
                let old_pin = unsafe { tx_table.pin_row_unchecked(tx_blob_store, old_ptr) }.map_err(|e| {
                    // Acquiring the old row failed before any index changes.
                    // Remove the unconfirmed replacement, without touching indices
                    // or statistics.
                    //
                    // SAFETY: Physical insertion succeeded, and the new row still pins its
                    // page.
                    unsafe { tx_table.delete_internal_skip_pointer_map(tx_blob_store, tx_pinned_row.clone()) };

                    DatastoreError::from(e)
                })?;

                // Check constraints and confirm the update of the new row.
                // This ensures that the old row is removed from the indices
                // before attempting to insert the new row into the indices.
                //
                // Keep the replacement's page/blob pins for cleanup or its returned
                // RowRef. Confirmation consumes a clone; no row data is copied.
                // SAFETY: The replacement was physically inserted into tx_table,
                // and old_pin was acquired from a live row in that same table above.
                // Neither row has been deleted since its pin was acquired.
                let tx_row_ptr =
                    unsafe { tx_table.confirm_update(tx_blob_store, tx_pinned_row.clone(), old_pin, blob_bytes) }?;

                if let Some(old_commit_del_ptr) = old_commit_del_ptr {
                    // If we have an identical deleted row in the committed state,
                    // we need to undelete it, just like in `Self::insert`.
                    // The same note (`insert_undelete`) there re. MVCC applies here as well.
                    // Compare after confirmation has released the old tx row's pins
                    // to avoid requiring all three rows' data to be resident at once.
                    //
                    // SAFETY:
                    // 1. `tx_table` is derived from `commit_table` so they have the same layouts.
                    // 2. `old_commit_del_ptr` was found in an index of `commit_table`.
                    // 3. we just inserted `tx_row_ptr` into `tx_table`, so we know it is valid.
                    if unsafe { Table::eq_row_in_page(commit_table, old_commit_del_ptr, tx_table, tx_row_ptr) }? {
                        // It is important that we `confirm_update` first,
                        // as we must ensure that undeleting the row causes no tx state conflict.
                        // SAFETY: The confirmed replacement is still live in
                        // tx_table, and tx_pinned_row retains all its pins.
                        unsafe { tx_table.delete_unchecked(tx_blob_store, tx_pinned_row) };

                        // Undelete.
                        del_table.remove(old_commit_del_ptr);

                        // Return the undeleted committed state row.
                        // SAFETY: `commit_table.is_row_present(old_commit_del_ptr)` holds.
                        let row_ref =
                            unsafe { commit_table.get_row_ref_unchecked(commit_blob_store, old_commit_del_ptr) }?;
                        return ok(RowRefInsertion::Existed(row_ref));
                    }
                }

                tx_row_ptr
            } else {
                throw!(IndexError::KeyNotFound(index_id, missing_index_key));
            };

            assert_eq!(tx_row_ptr, tx_pinned_row.pointer());
            // SAFETY: Both confirmation paths kept this replacement live in
            // tx_table. Its retained page/blob pins let us return the row without
            // another storage lookup after the update.
            let row_ref = unsafe { tx_table.get_row_ref_from_pinned_unchecked(tx_pinned_row) };
            return ok(RowRefInsertion::Inserted(row_ref));
        };

        // When we reach here, we had an error and we need to revert the insertion of `tx_row_ref`.
        // SAFETY: `tx_table.is_row_present(tx_row_ptr)` holds,
        // as we still haven't deleted the row physically.
        unsafe { tx_table.delete_internal_skip_pointer_map(tx_blob_store, tx_pinned_row) };
        Err(err)
    }

    pub(super) fn delete(&mut self, table_id: TableId, row_pointer: RowPointer) -> Result<bool> {
        delete(
            &mut self.tx_state,
            &self.committed_state_write_lock,
            table_id,
            row_pointer,
        )
    }

    // Clears the table for `table_id`, removing all rows.
    pub fn clear_table(&mut self, table_id: TableId) -> Result<u64> {
        // Get the commit table.
        let (commit_table, ..) = self.committed_state_write_lock.get_table_and_blob_store(table_id)?;
        // Collect pointers before clearing tx rows, so a committed-page fault
        // cannot leave a partial clear. Marking deletes does not need blob data.
        let committed_ptrs = commit_table.scan_all_row_ptrs()?;

        // Get the insert table and delete all rows from it.s
        let (tx_table, tx_blob_store, delete_table) = self
            .tx_state
            .get_table_and_blob_store_or_create_from(table_id, commit_table);
        let mut rows_removed = tx_table.clear(tx_blob_store)?;

        // Mark every row in the committed state as deleted.
        for ptr in committed_ptrs {
            rows_removed += u64::from(delete_table.insert(ptr));
        }

        Ok(rows_removed)
    }
}

pub(super) fn delete(
    tx_state: &mut TxState,
    committed_state: &CommittedState,
    table_id: TableId,
    row_pointer: RowPointer,
) -> Result<bool> {
    match row_pointer.squashed_offset() {
        // For newly-inserted rows,
        // just delete them from the insert tables
        // - there's no reason to have them in both the insert and delete tables.
        SquashedOffset::TX_STATE => {
            let (table, blob_store) = tx_state
                .get_table_and_blob_store(table_id)
                .ok_or(TableError::IdNotFoundState(table_id))?;
            Ok(table.delete(blob_store, row_pointer, |_| ())?.is_some())
        }
        SquashedOffset::COMMITTED_STATE => {
            let commit_table = committed_state
                .get_table(table_id)
                .expect("there's a row in committed state so there should be a committed table");
            // NOTE: We trust the `row_pointer` refers to an extant row.
            // It could have been deleted already in this transaction,
            // in which case we don't want to return that we deleted it.
            let deleted = tx_state
                .get_delete_table_mut(table_id, commit_table)
                .insert(row_pointer);
            Ok(deleted)
        }
        _ => unreachable!("Invalid SquashedOffset for RowPointer: {:?}", row_pointer),
    }
}

impl MutTxId {
    pub(super) fn delete_by_row_value(&mut self, table_id: TableId, rel: &ProductValue) -> Result<bool> {
        // Get commit table and page pool.
        let (commit_table, ..) = self.committed_state_write_lock.get_table_and_blob_store(table_id)?;

        // Temporarily insert the row into the tx insert table.
        let (tx_table, tx_blob_store, _) = self
            .tx_state
            .get_table_and_blob_store_or_create_from(table_id, commit_table);

        let to_delete = tx_table.with_temporary_row(tx_blob_store, rel, |tx_table, needle| {
            // First, check if a matching row exists in the `commit_table`.
            // If it does, no need to check the `tx_table`.
            //
            // We start with `commit_table` as, in most cases,
            // we'll likely have a transaction that deletes a committed row
            // rather than deleting a row that was inserted in the same transaction.
            //
            // SAFETY:
            // - `commit_table` and `tx_table` use the same schema.
            // - `needle` retains the temporary row's page and blob pins.
            let (hash, to_delete) = unsafe { Table::find_same_row(commit_table, &needle, None) }?;
            if to_delete.is_some() {
                Ok(to_delete)
            } else {
                // SAFETY: as above
                let (_, to_delete) = unsafe { Table::find_same_row(tx_table, &needle, hash) }?;
                Ok(to_delete)
            }
        })?;

        // Delete the found row either by marking (commit table)
        // or by deleting directly (tx table).
        to_delete
            .map(|to_delete| self.delete(table_id, to_delete))
            .unwrap_or(Ok(false))
    }
}

impl StateView for MutTxId {
    type Iter<'a> = IterMutTx<'a>;
    type IterByColRange<'a, R: RangeBounds<AlgebraicValue>> = IterByColRangeMutTx<'a, R>;
    type IterByColEq<'a, 'r>
        = IterByColEqMutTx<'a, 'r>
    where
        Self: 'a;

    fn get_schema(&self, table_id: TableId) -> Option<&Arc<TableSchema>> {
        // TODO(bikeshedding, docs): should this also check if the schema is in the system tables,
        // but the table hasn't been constructed yet?
        // If not, document why.

        // No need to check the tx state.
        // If the table is not in the committed state, it doesn't exist.
        self.committed_state_write_lock.get_schema(table_id)
    }

    fn table_row_count(&self, table_id: TableId) -> Option<u64> {
        table_row_count(&self.tx_state, &self.committed_state_write_lock, table_id)
    }

    fn iter(&self, table_id: TableId) -> Result<Self::Iter<'_>> {
        iter(&self.tx_state, &self.committed_state_write_lock, table_id)
    }

    fn iter_by_col_range<R: RangeBounds<AlgebraicValue>>(
        &self,
        table_id: TableId,
        cols: ColList,
        range: R,
    ) -> Result<Self::IterByColRange<'_, R>> {
        iter_by_col_range(&self.tx_state, &self.committed_state_write_lock, table_id, cols, range)
    }

    fn iter_by_col_eq<'r>(
        &self,
        table_id: TableId,
        cols: impl Into<ColList>,
        value: &'r AlgebraicValue,
    ) -> Result<Self::IterByColEq<'_, 'r>> {
        iter_by_col_eq(&self.tx_state, &self.committed_state_write_lock, table_id, cols, value)
    }
}

fn table_row_count(tx_state: &TxState, committed_state: &CommittedState, table_id: TableId) -> Option<u64> {
    let commit_count = committed_state.table_row_count(table_id);
    let (tx_ins_count, tx_del_count) = tx_state.table_row_count(table_id);
    let commit_count = commit_count.map(|cc| cc - tx_del_count);
    // Keep track of whether `table_id` exists.
    match (commit_count, tx_ins_count) {
        (Some(cc), Some(ic)) => Some(cc + ic),
        (Some(c), None) | (None, Some(c)) => Some(c),
        (None, None) => None,
    }
}

fn iter<'a>(tx_state: &'a TxState, committed_state: &'a CommittedState, table_id: TableId) -> Result<IterMutTx<'a>> {
    IterMutTx::new(table_id, tx_state, committed_state)
}

fn iter_by_col_range<'a, R: RangeBounds<AlgebraicValue>>(
    tx_state: &'a TxState,
    committed_state: &'a CommittedState,
    table_id: TableId,
    cols: ColList,
    range: R,
) -> Result<IterByColRangeMutTx<'a, R>> {
    // If there's an index that is compatible with a range scan, use that.
    // It's sufficient to check that the committed state has an index
    // as index schema changes are applied immediately.
    if let Some(commit_index) = committed_state.get_index_by_cols(table_id, &cols) {
        let tx_index = tx_state.get_index_by_cols(table_id, &cols);
        if let Ok(iter) =
            MutTxId::index_scan_range_via_algebraic_value(tx_state, table_id, tx_index, commit_index, &range)
        {
            return Ok(ScanOrIndex::Index(iter));
        }
    }

    // No index found or it wasn't compatible with a range scan,
    // so do a full scan and filter.
    unindexed_iter_by_col_range_warn(tx_state, committed_state, table_id, &cols);
    let iter = iter(tx_state, committed_state, table_id)?;
    Ok(ScanOrIndex::scan_range(cols, range, iter))
}

#[cfg(not(feature = "unindexed_iter_by_col_range_warn"))]
fn unindexed_iter_by_col_range_warn(_: &TxState, _: &CommittedState, _: TableId, _: &ColList) {}

#[cfg(feature = "unindexed_iter_by_col_range_warn")]
fn unindexed_iter_by_col_range_warn(
    tx_state: &TxState,
    committed_state: &CommittedState,
    table_id: TableId,
    cols: &ColList,
) {
    match table_row_count(tx_state, committed_state, table_id) {
        // TODO(ux): log these warnings to the module logs rather than host logs.
        None => log::debug!("iter_by_col_range on unindexed column, but couldn't fetch table `{table_id}`s row count",),
        Some(num_rows) => too_many_rows_for_scan_do(committed_state, num_rows, table_id, cols, |name, cols| {
            log::info!("iter_by_col_range without index: table {name} has {num_rows} rows; scanning columns {cols:?}",);
        }),
    }
}

fn iter_by_col_eq<'a, 'r>(
    tx_state: &'a TxState,
    committed_state: &'a CommittedState,
    table_id: TableId,
    cols: impl Into<ColList>,
    val: &'r AlgebraicValue,
) -> Result<IterByColEqMutTx<'a, 'r>> {
    // If there's an index, use that.
    // It's sufficient to check that the committed state has an index
    // as index schema changes are applied immediately.
    let cols = cols.into();
    if let Some(commit_index) = committed_state.get_index_by_cols(table_id, &cols) {
        let tx_index = tx_state.get_index_by_cols(table_id, &cols);
        let key = commit_index.index().key_from_algebraic_value(val);
        let iter = MutTxId::index_scan_point_inner(tx_state, table_id, tx_index, commit_index, &key);
        Ok(ScanOrIndex::Index(iter))
    } else {
        unindexed_iter_by_col_eq_warn(tx_state, committed_state, table_id, &cols);
        let iter = iter(tx_state, committed_state, table_id)?;
        Ok(ScanOrIndex::scan_eq(cols, val, iter))
    }
}

#[cfg(not(feature = "unindexed_iter_by_col_range_warn"))]
fn unindexed_iter_by_col_eq_warn(_: &TxState, _: &CommittedState, _: TableId, _: &ColList) {}

#[cfg(feature = "unindexed_iter_by_col_range_warn")]
fn unindexed_iter_by_col_eq_warn(
    tx_state: &TxState,
    committed_state: &CommittedState,
    table_id: TableId,
    cols: &ColList,
) {
    match table_row_count(tx_state, committed_state, table_id) {
        // TODO(ux): log these warnings to the module logs rather than host logs.
        None => log::debug!("iter_by_col_eq on unindexed column, but couldn't fetch table `{table_id}`s row count",),
        Some(num_rows) => too_many_rows_for_scan_do(committed_state, num_rows, table_id, cols, |name, cols| {
            log::info!("iter_by_col_eq without index: table {name} has {num_rows} rows; scanning columns {cols:?}",);
        }),
    }
}

#[cfg(feature = "unindexed_iter_by_col_range_warn")]
fn too_many_rows_for_scan_do(
    committed_state: &CommittedState,
    num_rows: u64,
    table_id: TableId,
    cols: &ColList,
    logic: impl FnOnce(&str, &[&str]),
) {
    const TOO_MANY_ROWS_FOR_SCAN: u64 = 1000;
    if num_rows >= TOO_MANY_ROWS_FOR_SCAN {
        let schema: &Arc<TableSchema> = committed_state.get_schema(table_id).unwrap();
        let table_name = &schema.table_name;
        let col_names = cols
            .iter()
            .map(|col_id| {
                schema
                    .columns()
                    .get(col_id.idx())
                    .map(|col| &col.col_name[..])
                    .unwrap_or("[unknown column]")
            })
            .collect::<Vec<_>>();
        logic(table_name, &col_names);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::locking_tx_datastore::datastore::{
        tests::{begin_mut_tx, commit},
        Locking,
    };
    use crate::traits::MutTx as _;
    use spacetimedb_lib::error::ResultTest;
    use spacetimedb_table::tiered::TieredStorageConfig;

    const ALICE: Identity = Identity::from_byte_array([1; 32]);
    const BOB: Identity = Identity::from_byte_array([2; 32]);
    const CAROL: Identity = Identity::from_byte_array([3; 32]);

    // These tests exercise lifecycle bookkeeping, which does not require a view schema.
    fn anonymous_args() -> ViewInstanceArgs {
        ViewInstanceArgs::Anonymous {
            args: ProductValue::default(),
        }
    }

    fn sender_args(sender: Identity) -> ViewInstanceArgs {
        ViewInstanceArgs::Sender {
            sender,
            args: ProductValue::default(),
        }
    }

    fn committed_subscribers(subscribers: &[(Identity, u64)]) -> ResultTest<(Locking, ViewCallInfo)> {
        let datastore = Locking::bootstrap(Identity::ZERO, TieredStorageConfig::new_for_test())?;
        let call = ViewCallInfo::anonymous(ViewId::from(10_000u32));
        let mut tx = begin_mut_tx(&datastore);
        for &(identity, count) in subscribers {
            for _ in 0..count {
                tx.subscribe_view(call.clone(), anonymous_args(), identity)?;
            }
        }
        tx.update_view_timestamp_at(call.clone(), anonymous_args(), Timestamp::UNIX_EPOCH)?;
        commit(&datastore, tx)?;
        Ok((datastore, call))
    }

    fn assert_subscribers(tx: &MutTxId, call: &ViewCallInfo, expected: &[(Identity, u64)]) {
        // Compare sorted vectors so duplicate identities cannot be hidden by collection into a map.
        let mut actual = tx.active_subscribers_for_view(call.view_id);
        let mut expected = expected.to_vec();
        actual.sort_by_key(|(identity, _)| identity.to_u256());
        expected.sort_by_key(|(identity, _)| identity.to_u256());
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_view_subscriber_counts_follow_pending_changes() -> ResultTest<()> {
        let (datastore, call) = committed_subscribers(&[(ALICE, 2), (BOB, 1)])?;
        let mut tx = begin_mut_tx(&datastore);

        for expected in [3, 4] {
            tx.subscribe_view(call.clone(), anonymous_args(), ALICE)?;
            assert_eq!(tx.get_view_instance(&call).unwrap().subscriber_count(&ALICE), expected);
        }
        for expected in [3, 2, 1, 0] {
            tx.unsubscribe_view(call.clone(), ALICE)?;
            assert_eq!(tx.get_view_instance(&call).unwrap().subscriber_count(&ALICE), expected);
        }
        assert_subscribers(&tx, &call, &[(BOB, 1)]);
        tx.subscribe_view(call.clone(), anonymous_args(), ALICE)?;
        assert_subscribers(&tx, &call, &[(ALICE, 1), (BOB, 1)]);

        let committed = tx.committed_state_write_lock.view_instance(&call).unwrap();
        assert_eq!(committed.active_subscribers.get(&ALICE), Some(&2));
        assert_eq!(committed.active_subscribers.get(&BOB), Some(&1));
        assert_eq!(committed.last_used, Timestamp::UNIX_EPOCH);
        Ok(())
    }

    #[test]
    fn test_view_has_subscribers_after_membership_change() -> ResultTest<()> {
        let (datastore, call) = committed_subscribers(&[(ALICE, 2), (BOB, 1)])?;
        let mut tx = begin_mut_tx(&datastore);

        tx.unsubscribe_view(call.clone(), ALICE)?;
        tx.unsubscribe_view(call.clone(), ALICE)?;
        assert!(tx.get_view_instance(&call).unwrap().has_subscribers());
        tx.unsubscribe_view(call.clone(), BOB)?;
        assert!(!tx.get_view_instance(&call).unwrap().has_subscribers());
        assert_subscribers(&tx, &call, &[]);

        tx.subscribe_view(call.clone(), anonymous_args(), CAROL)?;
        assert!(tx.get_view_instance(&call).unwrap().has_subscribers());
        assert_subscribers(&tx, &call, &[(CAROL, 1)]);
        Ok(())
    }

    #[test]
    fn test_view_subscriber_enumeration() -> ResultTest<()> {
        let (datastore, call) = committed_subscribers(&[(ALICE, 2), (BOB, 1)])?;
        let mut tx = begin_mut_tx(&datastore);

        tx.subscribe_view(call.clone(), anonymous_args(), ALICE)?;
        tx.subscribe_view(call.clone(), anonymous_args(), CAROL)?;
        assert_subscribers(&tx, &call, &[(ALICE, 3), (BOB, 1), (CAROL, 1)]);

        tx.unsubscribe_view(call.clone(), BOB)?;
        tx.unsubscribe_view(call.clone(), CAROL)?;
        assert_subscribers(&tx, &call, &[(ALICE, 3)]);
        Ok(())
    }

    #[test]
    fn test_view_timestamp_update_preserves_subscribers() -> ResultTest<()> {
        let (datastore, call) = committed_subscribers(&[(ALICE, 2), (BOB, 1)])?;
        let mut tx = begin_mut_tx(&datastore);
        let refreshed = Timestamp::UNIX_EPOCH + Duration::from_secs(60);

        tx.update_view_timestamp_at(call.clone(), anonymous_args(), refreshed)?;
        let state = tx.get_view_instance(&call).unwrap();
        assert_eq!(state.last_used(), refreshed);
        assert_eq!(state.args(), &anonymous_args());
        assert_subscribers(&tx, &call, &[(ALICE, 2), (BOB, 1)]);
        for subscriber in [ALICE, BOB] {
            let calls = tx
                .view_instances
                .active_view_calls_for_subscriber(&tx.committed_state_write_lock, subscriber);
            assert_eq!(calls, [call.clone()].into_iter().collect());
        }
        let ViewInstanceChange::Updated(delta) = tx.view_instances.changes.get(&call).unwrap() else {
            panic!("a committed instance must be updated through a delta");
        };
        assert!(delta.subscriber_counts.is_empty());
        assert_eq!(delta.last_used, Some(refreshed));
        assert_eq!(
            tx.committed_state_write_lock.view_instance(&call).unwrap().last_used,
            Timestamp::UNIX_EPOCH
        );
        Ok(())
    }

    #[test]
    fn test_view_unsubscribe_absent_is_noop() -> ResultTest<()> {
        let (datastore, call) = committed_subscribers(&[(ALICE, 2), (BOB, 1)])?;
        let mut tx = begin_mut_tx(&datastore);
        let absent = ViewCallInfo::anonymous(ViewId::from(10_001u32));

        tx.unsubscribe_view(call.clone(), CAROL)?;
        tx.unsubscribe_view(absent.clone(), ALICE)?;
        assert!(tx.view_instances.changes.is_empty());
        assert!(tx.get_view_instance(&absent).is_none());
        assert_eq!(tx.get_view_instance(&call).unwrap().last_used(), Timestamp::UNIX_EPOCH);
        assert_subscribers(&tx, &call, &[(ALICE, 2), (BOB, 1)]);

        // A zero override must also be a no-op, despite a positive committed count.
        tx.unsubscribe_view(call.clone(), BOB)?;
        let fixed = Timestamp::UNIX_EPOCH + Duration::from_secs(60);
        tx.update_view_timestamp_at(call.clone(), anonymous_args(), fixed)?;
        tx.unsubscribe_view(call.clone(), BOB)?;
        assert_eq!(tx.get_view_instance(&call).unwrap().last_used(), fixed);
        assert_subscribers(&tx, &call, &[(ALICE, 2)]);
        Ok(())
    }

    #[test]
    fn test_view_unsubscribe_all_uses_effective_membership() -> ResultTest<()> {
        let (datastore, call) = committed_subscribers(&[(ALICE, 2), (BOB, 1)])?;
        let mut tx = begin_mut_tx(&datastore);
        let new_call = ViewCallInfo::anonymous(ViewId::from(10_001u32));

        // Changing Bob must not hide Alice's committed membership.
        tx.unsubscribe_view(call.clone(), BOB)?;
        for _ in 0..2 {
            tx.subscribe_view(new_call.clone(), anonymous_args(), ALICE)?;
        }
        let calls = tx
            .view_instances
            .active_view_calls_for_subscriber(&tx.committed_state_write_lock, ALICE);
        assert_eq!(calls, [call.clone(), new_call.clone()].into_iter().collect());
        assert!(tx
            .view_instances
            .active_view_calls_for_subscriber(&tx.committed_state_write_lock, BOB)
            .is_empty());

        tx.unsubscribe_views(ALICE)?;
        assert_subscribers(&tx, &call, &[(ALICE, 1)]);
        assert_subscribers(&tx, &new_call, &[(ALICE, 1)]);
        tx.unsubscribe_views(ALICE)?;
        assert_subscribers(&tx, &call, &[]);
        assert_subscribers(&tx, &new_call, &[]);
        Ok(())
    }

    #[test]
    fn test_view_updates_store_only_touched_identity() -> ResultTest<()> {
        let subscribers: Vec<_> = (1u32..=1024)
            .map(|i| {
                let mut bytes = [0; 32];
                bytes[..4].copy_from_slice(&i.to_le_bytes());
                (Identity::from_byte_array(bytes), 1)
            })
            .collect();
        let (datastore, call) = committed_subscribers(&subscribers)?;
        let mut tx = begin_mut_tx(&datastore);
        let touched = subscribers[512].0;

        for expected in 2..=5 {
            tx.subscribe_view(call.clone(), anonymous_args(), touched)?;
            let ViewInstanceChange::Updated(delta) = tx.view_instances.changes.get(&call).unwrap() else {
                panic!("a committed instance must be updated through a delta");
            };
            assert_eq!(delta.subscriber_counts.len(), 1);
            assert_eq!(delta.subscriber_counts.get(&touched), Some(&expected));
        }
        assert_eq!(tx.view_instances.changes.len(), 1);
        let committed = tx.committed_state_write_lock.view_instance(&call).unwrap();
        assert_eq!(committed.active_subscribers.len(), subscribers.len());
        assert_eq!(committed.active_subscribers.get(&touched), Some(&1));
        assert_eq!(
            tx.get_view_instance(&call).unwrap().subscriber_count(&subscribers[0].0),
            1
        );
        Ok(())
    }

    #[test]
    fn test_view_commit_applies_delta() -> ResultTest<()> {
        let (datastore, call) = committed_subscribers(&[(ALICE, 2), (BOB, 1), (CAROL, 1)])?;
        let added = Identity::from_byte_array([4; 32]);
        let refreshed = Timestamp::UNIX_EPOCH + Duration::from_secs(60);
        let mut tx = begin_mut_tx(&datastore);
        tx.subscribe_view(call.clone(), anonymous_args(), ALICE)?;
        tx.unsubscribe_view(call.clone(), BOB)?;
        tx.subscribe_view(call.clone(), anonymous_args(), added)?;
        tx.update_view_timestamp_at(call.clone(), anonymous_args(), refreshed)?;
        assert_subscribers(&tx, &call, &[(ALICE, 3), (CAROL, 1), (added, 1)]);

        commit(&datastore, tx)?;
        let tx = begin_mut_tx(&datastore);
        let state = tx.committed_state_write_lock.view_instance(&call).unwrap();
        assert_eq!(state.active_subscribers.len(), 3);
        assert_eq!(state.active_subscribers.get(&ALICE), Some(&3));
        assert!(!state.active_subscribers.contains_key(&BOB));
        assert_eq!(state.active_subscribers.get(&CAROL), Some(&1));
        assert_eq!(state.active_subscribers.get(&added), Some(&1));
        assert_eq!(state.last_used, refreshed);
        assert_eq!(state.args, anonymous_args());
        assert_subscribers(&tx, &call, &[(ALICE, 3), (CAROL, 1), (added, 1)]);
        Ok(())
    }

    #[test]
    fn test_view_rollback_discards_changes() -> ResultTest<()> {
        let (datastore, call) = committed_subscribers(&[(ALICE, 2), (BOB, 1)])?;
        let deleted = ViewCallInfo::sender(call.view_id, BOB);
        let created = ViewCallInfo::sender(call.view_id, CAROL);
        let mut tx = begin_mut_tx(&datastore);
        tx.subscribe_view(deleted.clone(), sender_args(BOB), BOB)?;
        tx.update_view_timestamp_at(deleted.clone(), sender_args(BOB), Timestamp::UNIX_EPOCH)?;
        commit(&datastore, tx)?;

        let mut tx = begin_mut_tx(&datastore);
        tx.subscribe_view(call.clone(), anonymous_args(), ALICE)?;
        tx.unsubscribe_view(call.clone(), BOB)?;
        tx.update_view_timestamp_at(
            call.clone(),
            anonymous_args(),
            Timestamp::UNIX_EPOCH + Duration::from_secs(60),
        )?;
        tx.view_instances.remove(deleted.clone());
        tx.subscribe_view(created.clone(), sender_args(CAROL), CAROL)?;
        assert_eq!(tx.get_view_instance(&call).unwrap().subscriber_count(&ALICE), 3);
        assert_eq!(tx.get_view_instance(&call).unwrap().subscriber_count(&BOB), 0);
        assert!(tx.get_view_instance(&deleted).is_none());
        assert!(tx.get_view_instance(&created).is_some());

        let _ = datastore.rollback_mut_tx(tx);
        let tx = begin_mut_tx(&datastore);
        let committed = &tx.committed_state_write_lock;
        let state = committed.view_instance(&call).unwrap();
        assert_eq!(state.active_subscribers.len(), 2);
        assert_eq!(state.active_subscribers.get(&ALICE), Some(&2));
        assert_eq!(state.active_subscribers.get(&BOB), Some(&1));
        assert_eq!(state.last_used, Timestamp::UNIX_EPOCH);
        assert_eq!(state.args, anonymous_args());
        let state = committed.view_instance(&deleted).unwrap();
        assert_eq!(state.active_subscribers.len(), 1);
        assert_eq!(state.active_subscribers.get(&BOB), Some(&1));
        assert_eq!(state.last_used, Timestamp::UNIX_EPOCH);
        assert_eq!(state.args, sender_args(BOB));
        assert!(committed.view_instance(&created).is_none());
        Ok(())
    }

    #[test]
    fn test_view_delete_then_recreate_replaces_subscribers() -> ResultTest<()> {
        let (datastore, call) = committed_subscribers(&[(ALICE, 2), (BOB, 1)])?;
        let mut tx = begin_mut_tx(&datastore);
        tx.view_instances.remove(call.clone());
        assert!(tx.get_view_instance(&call).is_none());
        tx.subscribe_view(call.clone(), anonymous_args(), CAROL)?;
        assert_subscribers(&tx, &call, &[(CAROL, 1)]);
        assert_eq!(tx.effective_view_instances().count(), 1);
        commit(&datastore, tx)?;

        let tx = begin_mut_tx(&datastore);
        assert_subscribers(&tx, &call, &[(CAROL, 1)]);
        assert_eq!(tx.effective_view_instances().count(), 1);
        let state = tx.committed_state_write_lock.view_instance(&call).unwrap();
        assert_eq!(state.active_subscribers.len(), 1);
        assert_eq!(state.active_subscribers.get(&CAROL), Some(&1));
        Ok(())
    }

    #[test]
    fn test_view_mixed_changes_enumerate_once() -> ResultTest<()> {
        let (datastore, updated) = committed_subscribers(&[(ALICE, 2)])?;
        let unchanged = ViewCallInfo::sender(updated.view_id, ALICE);
        let deleted = ViewCallInfo::sender(updated.view_id, BOB);
        let created = ViewCallInfo::sender(updated.view_id, CAROL);
        let transient = ViewCallInfo::anonymous(ViewId::from(10_001u32));
        let mut tx = begin_mut_tx(&datastore);
        tx.subscribe_view(unchanged.clone(), sender_args(ALICE), ALICE)?;
        tx.subscribe_view(deleted.clone(), sender_args(BOB), BOB)?;
        commit(&datastore, tx)?;

        let mut tx = begin_mut_tx(&datastore);
        tx.subscribe_view(updated.clone(), anonymous_args(), ALICE)?;
        tx.view_instances.remove(deleted.clone());
        tx.subscribe_view(created.clone(), sender_args(CAROL), CAROL)?;
        tx.subscribe_view(transient.clone(), anonymous_args(), ALICE)?;
        tx.view_instances.remove(transient.clone());

        let check_effective = |tx: &MutTxId| {
            let calls: Vec<_> = tx.effective_view_instances().map(|(call, _)| call.clone()).collect();
            assert_eq!(calls.len(), 3);
            for call in [&updated, &unchanged, &created] {
                assert_eq!(calls.iter().filter(|actual| *actual == call).count(), 1);
            }
            assert!(tx.get_view_instance(&deleted).is_none());
            assert!(tx.get_view_instance(&transient).is_none());
            assert_eq!(tx.get_view_instance(&updated).unwrap().subscriber_count(&ALICE), 3);
            assert_eq!(tx.get_view_instance(&unchanged).unwrap().subscriber_count(&ALICE), 1);
            assert_eq!(tx.get_view_instance(&created).unwrap().subscriber_count(&CAROL), 1);
            assert_eq!(tx.materialized_view_instances_for_view(updated.view_id).len(), 3);
        };
        check_effective(&tx);
        commit(&datastore, tx)?;
        let tx = begin_mut_tx(&datastore);
        check_effective(&tx);
        Ok(())
    }
}
