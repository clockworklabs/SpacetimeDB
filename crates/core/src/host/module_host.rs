use super::{
    ArgsTuple, FunctionArgs, InvalidProcedureArguments, InvalidReducerArguments, ReducerCallResult,
    ReducerCallResultWithTxOffset, ReducerId, ReducerOutcome, Scheduler,
};
use crate::client::messages::{OneOffQueryResponseMessage, ProcedureResultMessage, SerializableMessage};
use crate::client::{ClientActorId, ClientConnectionSender, WsVersion};
use crate::database_logger::{DatabaseLogger, LogLevel, Record};
use crate::db::relational_db::{RelationalDB, Tx};
use crate::db::sql::ast::SchemaViewer;
use crate::error::DBError;
use crate::hash::Hash;
use crate::host::host_controller::{CallProcedureReturn, ProcedureCallResult};
use crate::host::scheduler::{CallScheduledFunctionError, CallScheduledFunctionResult, ScheduledFunctionParams};
use crate::host::v8::{JsFatalHook, JsMainInstance, JsProcedureCallCompletion, JsProcedureInstance};
use crate::host::wasm_common::module_host_actor::ReducerSuccessAction;
pub use crate::host::wasm_common::module_host_actor::{InstanceCommon, WasmInstance};
use crate::host::wasmtime::ModuleInstance;
use crate::host::{InvalidFunctionArguments, InvalidViewArguments};
use crate::identity::Identity;
use crate::messages::control_db::{Database, HostType};
use crate::replica_context::ReplicaContext;
use crate::sql::execute::SqlResult;
use crate::subscription::module_subscription_actor::ModuleSubscriptions;
pub use crate::subscription::module_subscription_manager::TransactionOffset;
use crate::subscription::module_subscription_manager::{from_tx_offset, BroadcastError};
use crate::subscription::row_list_builder_pool::{BsatnRowListBuilderPool, JsonRowListBuilderFakePool};
use crate::subscription::tx::DeltaTx;
use crate::subscription::websocket_building::{BuildableWebsocketFormat, RowListBuilderSource};
use crate::subscription::{execute_plan, execute_plan_for_view};
use crate::util::jobs::{AllocatedJobCore, SingleThreadedExecutor};
use crate::worker_metrics::WORKER_METRICS;
use anyhow::Context;
use bytes::Bytes;
use derive_more::From;
use indexmap::IndexSet;
use itertools::Itertools;
use parking_lot::Mutex;
use prometheus::{Histogram, HistogramTimer, IntGauge};
use rustc_hash::FxHashMap;
use scopeguard::ScopeGuard;
use smallvec::SmallVec;
use spacetimedb_auth::identity::ConnectionAuthCtx;
use spacetimedb_client_api_messages::energy::FunctionBudget;
use spacetimedb_client_api_messages::websocket::common::{ByteListLen as _, RowListLen as _};
use spacetimedb_client_api_messages::websocket::v1::{self as ws_v1};
use spacetimedb_client_api_messages::websocket::v2::{self as ws_v2};
use spacetimedb_data_structures::error_stream::ErrorStream;
use spacetimedb_data_structures::map::{HashCollectionExt as _, HashSet};
use spacetimedb_datastore::error::DatastoreError;
use spacetimedb_datastore::execution_context::{Workload, WorkloadType};
use spacetimedb_datastore::locking_tx_datastore::{MutTxId, ViewCallInfo, ViewInstanceArgs};
use spacetimedb_datastore::system_tables::{StInboundMsgResultStatus, StInboundMsgRow};
use spacetimedb_datastore::traits::{IsolationLevel, Program, TxData};
pub use spacetimedb_durability::{DurabilityExited, DurableOffset};
use spacetimedb_engine::sql::rls::RowLevelExpr;
use spacetimedb_execution::pipelined::PipelinedProject;
use spacetimedb_execution::ExecutionParams;
use spacetimedb_execution::RelValue;
use spacetimedb_expr::expr::{CollectViews, ViewCall};
use spacetimedb_lib::db::raw_def::v9::Lifecycle;
use spacetimedb_lib::http::{Request as HttpRequest, Response as HttpResponse};
use spacetimedb_lib::identity::{AuthCtx, RequestId};
use spacetimedb_lib::metrics::ExecutionMetrics;
use spacetimedb_lib::{bsatn, ConnectionId, FileRef, TimeDuration, Timestamp};
use spacetimedb_primitives::{HttpHandlerId, ProcedureId, TableId, ViewFnPtr, ViewId};
use spacetimedb_query::compile_subscription;
use spacetimedb_query::estimation::{check_row_limit, estimate_rows_scanned};
use spacetimedb_sats::raw_identifier::RawIdentifier;
use spacetimedb_sats::{AlgebraicType, AlgebraicTypeRef, ProductValue, Typespace};
use spacetimedb_schema::auto_migrate::{AutoMigrateError, MigrationPolicy};
use spacetimedb_schema::def::{reducer_signature_hash, ModuleDef, ProcedureDef, ReducerDef, ViewDef};
use spacetimedb_schema::identifier::{Identifier, NamespacedIdentifier};
use spacetimedb_schema::reducer_name::ReducerName;
use spacetimedb_schema::table_name::TableName;
use std::collections::VecDeque;
use std::fmt;
use std::num::NonZeroUsize;
use std::ops::ControlFlow;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};
use tokio::sync::{oneshot, OwnedSemaphorePermit, Semaphore};

/// Maximum duration of a transaction durability confirmation wait.
pub const TRANSACTION_CONFIRMATION_TIMEOUT: Duration = Duration::from_secs(5);

/// How long an early IDC delivery waits for earlier messages in its stream.
/// Senders pipeline deliveries, which can arrive out of order. This must stay
/// well below the sender's request timeout.
const IDC_HOLD_TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Debug, Default, Clone, From)]
pub struct DatabaseUpdate {
    pub tables: SmallVec<[DatabaseTableUpdate; 1]>,
}

impl FromIterator<DatabaseTableUpdate> for DatabaseUpdate {
    fn from_iter<T: IntoIterator<Item = DatabaseTableUpdate>>(iter: T) -> Self {
        DatabaseUpdate {
            tables: iter.into_iter().collect(),
        }
    }
}

impl DatabaseUpdate {
    pub fn is_empty(&self) -> bool {
        if self.tables.len() == 0 {
            return true;
        }
        false
    }

    pub fn from_writes(tx_data: &TxData) -> Self {
        let entries = tx_data.iter_table_entries();
        let mut tables = SmallVec::with_capacity(entries.len());
        tables.extend(entries.map(|(table_id, e)| DatabaseTableUpdate {
            table_id,
            table_name: e.table_name.clone(),
            inserts: e.inserts.clone(),
            deletes: e.deletes.clone(),
        }));
        DatabaseUpdate { tables }
    }

    /// The number of rows in the payload
    pub fn num_rows(&self) -> usize {
        self.tables.iter().map(|t| t.inserts.len() + t.deletes.len()).sum()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseTableUpdate {
    pub table_id: TableId,
    pub table_name: TableName,
    // Note: `Arc<[ProductValue]>` allows to cheaply
    // use the values from `TxData` without cloning the
    // contained `ProductValue`s.
    pub inserts: Arc<[ProductValue]>,
    pub deletes: Arc<[ProductValue]>,
}

#[derive(Debug)]
pub struct DatabaseUpdateRelValue<'a> {
    pub tables: Vec<DatabaseTableUpdateRelValue<'a>>,
}

#[derive(PartialEq, Debug)]
pub struct DatabaseTableUpdateRelValue<'a> {
    pub table_id: TableId,
    pub table_name: TableName,
    pub updates: UpdatesRelValue<'a>,
}

#[derive(Default, PartialEq, Debug)]
pub struct UpdatesRelValue<'a> {
    pub deletes: Vec<RelValue<'a>>,
    pub inserts: Vec<RelValue<'a>>,
}

impl UpdatesRelValue<'_> {
    /// Returns whether there are any updates.
    pub fn has_updates(&self) -> bool {
        !(self.deletes.is_empty() && self.inserts.is_empty())
    }

    pub fn encode<F: BuildableWebsocketFormat>(
        &self,
        rlb_pool: &impl RowListBuilderSource<F>,
    ) -> (F::QueryUpdate, u64, usize) {
        let (deletes, nr_del) = F::encode_list(rlb_pool.take_row_list_builder(), self.deletes.iter());
        let (inserts, nr_ins) = F::encode_list(rlb_pool.take_row_list_builder(), self.inserts.iter());
        let num_rows = nr_del + nr_ins;
        let num_bytes = deletes.num_bytes() + inserts.num_bytes();
        let qu = ws_v1::QueryUpdate { deletes, inserts };
        // We don't compress individual table updates.
        // Previously we were, but the benefits, if any, were unclear.
        // Note, each message is still compressed before being sent to clients,
        // but we no longer have to hold a tx lock when doing so.
        let cqu = F::into_query_update(qu, ws_v1::Compression::None);
        (cqu, num_rows, num_bytes)
    }
}

#[derive(Debug, Clone)]
pub enum EventStatus {
    Committed(DatabaseUpdate),
    FailedUser(String),
    FailedInternal(String),
    OutOfEnergy,
}

impl EventStatus {
    pub fn database_update(&self) -> Option<&DatabaseUpdate> {
        match self {
            EventStatus::Committed(upd) => Some(upd),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ModuleFunctionCall {
    pub reducer: Option<ReducerName>,
    pub reducer_id: ReducerId,
    pub args: ArgsTuple,
}

impl ModuleFunctionCall {
    pub fn update() -> Self {
        Self {
            reducer: None,
            reducer_id: u32::MAX.into(),
            args: ArgsTuple::nullary(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ModuleEvent {
    pub timestamp: Timestamp,
    pub caller_identity: Identity,
    pub caller_connection_id: Option<ConnectionId>,
    pub function_call: ModuleFunctionCall,
    pub status: EventStatus,
    pub reducer_return_value: Option<Bytes>,
    pub execution_budget_used: FunctionBudget,
    pub host_execution_duration: Duration,
    pub request_id: Option<RequestId>,
    pub timer: Option<Instant>,
}

/// Information about a running module.
pub struct ModuleInfo {
    /// The definition of the module.
    /// Loaded by loading the module's program from the system tables, extracting its definition,
    /// and validating.
    pub module_def: Arc<ModuleDef>,
    /// Signature hashes computed on first IDC use, keyed by fully qualified reducer name.
    /// A new module gets a fresh cache on update or restart.
    reducer_signature_hashes: FxHashMap<ReducerName, OnceLock<Hash>>,
    /// Wakes early IDC deliveries after any inbound IDC outcome is recorded.
    idc_outcome_recorded: tokio::sync::Notify,
    /// The identity of the module.
    pub owner_identity: Identity,
    /// The identity of the database.
    pub database_identity: Identity,
    /// The hash of the module.
    pub module_hash: Hash,
    /// Subscriptions to this module.
    pub subscriptions: ModuleSubscriptions,
    /// Metrics handles for this module.
    pub metrics: ModuleMetrics,
}

impl fmt::Debug for ModuleInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModuleInfo")
            .field("module_def", &self.module_def)
            .field("owner_identity", &self.owner_identity)
            .field("database_identity", &self.database_identity)
            .field("module_hash", &self.module_hash)
            .finish()
    }
}

#[derive(Debug)]
pub struct ModuleMetrics {
    pub connected_clients: IntGauge,
    pub ws_clients_spawned: IntGauge,
    pub ws_clients_aborted: IntGauge,
    pub request_round_trip_subscribe: Histogram,
    pub request_round_trip_unsubscribe: Histogram,
    pub request_round_trip_sql: Histogram,
    scheduled_function_delay: ScheduledFunctionDelayMetrics,
    idc_callback_failures: Mutex<FxHashMap<TableName, prometheus::IntCounter>>,
}

#[derive(Debug)]
struct ScheduledFunctionDelayMetrics {
    database_identity: Identity,
    metrics_by_function: Mutex<FxHashMap<Box<str>, Histogram>>,
}

impl ScheduledFunctionDelayMetrics {
    fn new(database_identity: &Identity) -> Self {
        Self {
            database_identity: *database_identity,
            metrics_by_function: Mutex::new(FxHashMap::default()),
        }
    }

    fn observe(&self, function_name: &str, delay: Duration) {
        let mut metrics_by_function = self.metrics_by_function.lock();
        let metric = metrics_by_function
            .entry(Box::<str>::from(function_name))
            .or_insert_with(|| {
                WORKER_METRICS
                    .scheduled_function_delay
                    .with_label_values(&self.database_identity, function_name)
            });
        metric.observe(delay.as_secs_f64());
    }
}

impl Drop for ScheduledFunctionDelayMetrics {
    fn drop(&mut self) {
        let metrics_by_function = std::mem::take(self.metrics_by_function.get_mut());
        for function_name in metrics_by_function.keys() {
            let _ = WORKER_METRICS
                .scheduled_function_delay
                .remove_label_values(&self.database_identity, function_name);
        }
    }
}

impl ModuleMetrics {
    fn new(db: &Identity) -> Self {
        let connected_clients = WORKER_METRICS.connected_clients.with_label_values(db);
        let ws_clients_spawned = WORKER_METRICS.ws_clients_spawned.with_label_values(db);
        let ws_clients_aborted = WORKER_METRICS.ws_clients_aborted.with_label_values(db);
        let request_round_trip_subscribe =
            WORKER_METRICS
                .request_round_trip
                .with_label_values(&WorkloadType::Subscribe, db, "");
        let request_round_trip_unsubscribe =
            WORKER_METRICS
                .request_round_trip
                .with_label_values(&WorkloadType::Unsubscribe, db, "");
        let request_round_trip_sql = WORKER_METRICS
            .request_round_trip
            .with_label_values(&WorkloadType::Sql, db, "");
        let scheduled_function_delay = ScheduledFunctionDelayMetrics::new(db);
        Self {
            connected_clients,
            ws_clients_spawned,
            ws_clients_aborted,
            request_round_trip_subscribe,
            request_round_trip_unsubscribe,
            request_round_trip_sql,
            scheduled_function_delay,
            idc_callback_failures: Mutex::new(FxHashMap::default()),
        }
    }

    pub(in crate::host) fn record_idc_callback_failure(&self, db: Identity, table_name: &TableName) {
        self.idc_callback_failures
            .lock()
            .entry(table_name.clone())
            .or_insert_with(|| WORKER_METRICS.idc_callback_failures.with_label_values(&db, table_name))
            .inc();
    }

    pub(in crate::host) fn observe_scheduled_function_delay(&self, function_name: &str, delay: Duration) {
        self.scheduled_function_delay.observe(function_name, delay);
    }
}

impl ModuleInfo {
    /// Create a new `ModuleInfo`.
    /// Reducers are sorted alphabetically by name and assigned IDs.
    pub fn new(
        module_def: ModuleDef,
        owner_identity: Identity,
        database_identity: Identity,
        module_hash: Hash,
        subscriptions: ModuleSubscriptions,
    ) -> Arc<Self> {
        let metrics = ModuleMetrics::new(&database_identity);
        let reducer_signature_hashes = module_def
            .reducer_ids_and_defs()
            .into_iter()
            .map(|(_, reducer)| (reducer.name.clone(), OnceLock::new()))
            .collect();
        Arc::new(ModuleInfo {
            module_def: Arc::new(module_def),
            reducer_signature_hashes,
            idc_outcome_recorded: tokio::sync::Notify::new(),
            owner_identity,
            database_identity,
            module_hash,
            subscriptions,
            metrics,
        })
    }

    pub fn relational_db(&self) -> &Arc<RelationalDB> {
        self.subscriptions.relational_db()
    }

    /// Returns the reducer's signature hash, computing it on first use.
    pub fn reducer_signature_hash(&self, reducer_name: &ReducerName) -> Hash {
        *self.reducer_signature_hashes[reducer_name].get_or_init(|| {
            let (_, reducer, owning_def) = self
                .module_def
                .reducer_by_name_with_module(reducer_name)
                .expect("reducer belongs to this module");
            reducer_signature_hash(
                &reducer.params(),
                &reducer.ok_return_type,
                &reducer.err_return_type,
                owning_def.typespace(),
            )
        })
    }
}

/// A bidirectional map between `Identifiers` (reducer names) and `ReducerId`s.
/// Invariant: the reducer names are in the same order as they were declared in the `ModuleDef`.
pub struct ReducersMap(IndexSet<Box<str>>);

impl<'a> FromIterator<&'a str> for ReducersMap {
    fn from_iter<T: IntoIterator<Item = &'a str>>(iter: T) -> Self {
        Self(iter.into_iter().map_into().collect())
    }
}

impl fmt::Debug for ReducersMap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl ReducersMap {
    /// Lookup the ID for a reducer name.
    pub fn lookup_id(&self, reducer_name: &str) -> Option<ReducerId> {
        self.0.get_index_of(reducer_name).map(ReducerId::from)
    }

    /// Lookup the name for a reducer ID.
    pub fn lookup_name(&self, reducer_id: ReducerId) -> Option<&str> {
        let result = self.0.get_index(reducer_id.0 as _)?;
        Some(&**result)
    }
}

pub enum ModuleWithInstance {
    Wasm {
        module: super::wasmtime::Module,
        procedure_module: super::wasmtime::ProcedureModule,
        thread_name: String,
        core: AllocatedJobCore,
        init_inst: Box<super::wasmtime::ModuleInstance>,
        procedure_instance_pool_size: NonZeroUsize,
    },
    Js {
        module: super::v8::JsModule,
        init_inst: super::v8::JsMainInstance,
    },
}

enum ModuleHostInner {
    Wasm(Box<WasmtimeModuleHost>),
    Js(Box<V8ModuleHost>),
}

struct CallTimerGuard {
    queue_timer: Option<HistogramTimer>,
    queue_length_gauge: IntGauge,
}

impl Drop for CallTimerGuard {
    fn drop(&mut self) {
        self.queue_length_gauge.dec();
        if let Some(queue_timer) = self.queue_timer.take() {
            queue_timer.stop_and_record();
        }
    }
}

type WasmtimeProcedureInstanceManager = ModuleInstanceManager<Arc<super::wasmtime::ProcedureModule>>;

struct WasmtimeModuleState {
    instance: Box<super::wasmtime::ModuleInstance>,
    module: Arc<super::wasmtime::Module>,
    metrics: InstanceManagerMetrics,
}

impl WasmtimeModuleState {
    fn new(
        module: Arc<super::wasmtime::Module>,
        init_inst: Box<super::wasmtime::ModuleInstance>,
        metrics: InstanceManagerMetrics,
    ) -> Self {
        metrics.track_initial_instance();
        Self {
            instance: init_inst,
            module,
            metrics,
        }
    }

    fn with_instance<R>(&mut self, f: impl FnOnce(&mut ModuleInstance) -> R) -> R {
        let res = f(self.instance.as_mut());
        if self.instance.needs_replacement() {
            self.metrics.track_instance_removed();
            let start_time = Instant::now();
            *self.instance = self.module.as_ref().create_instance();
            self.metrics.observe_instance_created(start_time.elapsed());
        }
        res
    }
}

/// Wasm uses a single executor backed by a single OS thread with a Tokio LocalSet
/// for async procedures; synchronous reducers run inline on the same thread.
///
/// Note, procedures acquire a module instance from the async procedure pool
/// before being enqueued by the executor.
///
/// Reducers are not executed concurrently, and so there is no pool from which
/// to acquire.
struct WasmtimeModuleHost {
    module: Arc<super::wasmtime::Module>,
    executor: SingleThreadedExecutor<WasmtimeModuleState>,
    procedure_instances: Arc<WasmtimeProcedureInstanceManager>,
}

impl WasmtimeModuleHost {
    fn enqueue_with_main_instance<A>(
        &self,
        label: &str,
        on_panic: Arc<dyn Fn() + Send + Sync>,
        timer_guard: CallTimerGuard,
        arg: A,
        wasm: impl FnOnce(A, &mut ModuleInstance) + Send + 'static,
    ) where
        A: Send + 'static,
    {
        let label = label.to_owned();
        self.executor.enqueue_sync_job(move |state| {
            scopeguard::defer_on_unwind!({
                log::error!("wasm main operation {label} panicked");
                on_panic();
            });

            state.with_instance(move |inst| {
                drop(timer_guard);
                wasm(arg, inst);
            });
        });
    }

    async fn enqueue_with_procedure_instance<A>(
        &self,
        label: &str,
        on_panic: Arc<dyn Fn() + Send + Sync>,
        timer_guard: CallTimerGuard,
        arg: A,
        wasm: impl AsyncFnOnce(A, &mut ModuleInstance) + Send + 'static,
    ) where
        A: Send + 'static,
    {
        let instance_manager = self.procedure_instances.clone();
        let ModuleInstanceLease { instance, slot } = instance_manager.get_instance().await;
        let label = label.to_owned();
        self.executor.enqueue_async_job(async move || {
            scopeguard::defer_on_unwind!({
                log::error!("wasm procedure {label} panicked");
                on_panic();
            });

            let mut inst = instance;
            drop(timer_guard);
            wasm(arg, &mut inst).await;
            instance_manager.return_instance(ModuleInstanceLease { instance: inst, slot });
        });
    }
}

struct V8ModuleHost {
    module: super::v8::JsModule,
    main_instance: SharedJsMainInstanceManager,
    procedure_instances: ModuleInstanceManager<super::v8::JsModule>,
}

/// A module; used as a bound on `InstanceManager`.
trait GenericModule {
    type Instance: GenericModuleInstance;
    async fn create_instance(&self) -> Self::Instance;
    fn host_type(&self) -> HostType;
}

trait GenericModuleInstance {
    fn trapped(&self) -> bool;

    fn needs_replacement(&self) -> bool {
        self.trapped()
    }
}

impl<T: WasmInstance> GenericModuleInstance for super::wasm_common::module_host_actor::WasmModuleInstance<T> {
    fn trapped(&self) -> bool {
        self.trapped()
    }
}

impl<T: GenericModuleInstance + ?Sized> GenericModuleInstance for Box<T> {
    fn trapped(&self) -> bool {
        (**self).trapped()
    }

    fn needs_replacement(&self) -> bool {
        (**self).needs_replacement()
    }
}

impl GenericModule for Arc<super::wasmtime::Module> {
    type Instance = Box<super::wasmtime::ModuleInstance>;
    async fn create_instance(&self) -> Self::Instance {
        Box::new((**self).create_instance())
    }
    fn host_type(&self) -> HostType {
        HostType::Wasm
    }
}

impl GenericModule for Arc<super::wasmtime::ProcedureModule> {
    type Instance = Box<super::wasmtime::ModuleInstance>;
    async fn create_instance(&self) -> Self::Instance {
        Box::new((**self).create_instance())
    }
    fn host_type(&self) -> HostType {
        HostType::Wasm
    }
}

impl GenericModule for super::v8::JsModule {
    type Instance = super::v8::JsProcedureInstance;
    async fn create_instance(&self) -> Self::Instance {
        self.create_instance().await
    }
    fn host_type(&self) -> HostType {
        HostType::Js
    }
}

impl GenericModuleInstance for super::v8::JsProcedureInstance {
    fn trapped(&self) -> bool {
        false
    }

    fn needs_replacement(&self) -> bool {
        self.is_closed()
    }
}

/// Moves out the `trapped: bool` from `res`.
fn extract_trapped<T, E>(res: Result<(T, bool), E>) -> (Result<T, E>, bool) {
    match res {
        Ok((x, t)) => (Ok(x), t),
        Err(x) => (Err(x), false),
    }
}

/// If the module instance's `replica_ctx` is uninitialized, initialize it.
pub(crate) fn init_database(
    replica_ctx: &ReplicaContext,
    module_def: &ModuleDef,
    program: Program,
    environment: std::collections::BTreeMap<String, String>,
    call_reducer: impl FnOnce(Option<MutTxId>, CallReducerParams) -> (ReducerCallResultWithTxOffset, bool),
) -> (anyhow::Result<InitDatabaseResult>, bool) {
    extract_trapped(init_database_inner(
        replica_ctx,
        module_def,
        program,
        environment,
        call_reducer,
    ))
}

fn init_database_inner(
    replica_ctx: &ReplicaContext,
    module_def: &ModuleDef,
    program: Program,
    environment: std::collections::BTreeMap<String, String>,
    call_reducer: impl FnOnce(Option<MutTxId>, CallReducerParams) -> (ReducerCallResultWithTxOffset, bool),
) -> anyhow::Result<(InitDatabaseResult, bool)> {
    log::debug!("init database");
    let timestamp = Timestamp::now();
    let stdb = replica_ctx.relational_db();
    let logger = replica_ctx.logger.system_logger();
    let owner_identity = replica_ctx.database.owner_identity;

    let tx = stdb.begin_mut_tx(IsolationLevel::Serializable, Workload::Internal);
    let auth_ctx = AuthCtx::for_current(owner_identity);
    let (tx, ()) = stdb
        .with_auto_rollback(tx, |tx| {
            // Create all in-memory tables defined by the module (including submodules),
            // with IDs ordered lexicographically by their full namespaced names.
            let mut table_defs = module_def.all_tables_with_prefix();
            table_defs.sort_by(|(p1, _, d1), (p2, _, d2)| {
                let n1 = format!("{}{}", p1, d1.name);
                let n2 = format!("{}{}", p2, d2.name);
                n1.cmp(&n2)
            });
            for (prefix, owning_def, def) in table_defs {
                let display_name = format!("{}{}", prefix, def.name);
                logger.info(&format!("Creating table `{}`", display_name));
                spacetimedb_engine::update::create_table_from_def_with_prefix(stdb, tx, owning_def, def, &prefix)?;
            }

            // Create all in-memory views defined by the module (root + submodule).
            let mut view_defs = module_def.all_views_with_prefix();
            view_defs.sort_by(|(p1, _, d1), (p2, _, d2)| {
                let n1 = format!("{}{}", p1, d1.name);
                let n2 = format!("{}{}", p2, d2.name);
                n1.cmp(&n2)
            });
            for (prefix, owning_def, def) in view_defs {
                let display_name = format!("{}{}", prefix, def.name);
                logger.info(&format!("Creating table for view `{}`", display_name));
                if prefix.is_empty() {
                    spacetimedb_engine::update::create_table_from_view_def(stdb, tx, owning_def, def)?;
                } else {
                    spacetimedb_engine::update::create_table_from_view_def_with_prefix(
                        stdb, tx, owning_def, def, &prefix,
                    )?;
                }
            }

            // Insert the late-bound row-level security expressions.
            for rls in module_def.row_level_security() {
                logger.info(&format!("Creating row level security `{}`", rls.sql));

                let rls = RowLevelExpr::build_row_level_expr(tx, &auth_ctx, rls)
                    .with_context(|| format!("failed to create row-level security: `{}`", rls.sql))?;
                let table_id = rls.def.table_id;
                let sql = rls.def.sql.clone();
                stdb.create_row_level_security(tx, rls.def)
                    .with_context(|| format!("failed to create row-level security for table `{table_id}`: `{sql}`",))?;
            }

            crate::db::environment::replace(stdb, tx, module_def.environment(), &environment)?;
            stdb.set_initialized(tx, program)?;

            anyhow::Ok(())
        })
        .inspect_err(|e| log::error!("{e:?}"))?;

    let rcr = match module_def.lifecycle_reducer(Lifecycle::Init) {
        None => {
            let (tx_offset, tx_data, tx_metrics, reducer) = stdb
                .commit_tx(tx)?
                .context("database initialization did not commit a transaction")?;
            stdb.report_mut_tx_metrics(reducer, tx_metrics, Some(tx_data));
            (
                InitDatabaseResult {
                    reducer: None,
                    tx_offset: from_tx_offset(tx_offset),
                },
                false,
            )
        }

        Some((reducer_id, _)) => {
            logger.info("Invoking `init` reducer");
            let params = CallReducerParams::from_system(timestamp, owner_identity, reducer_id, ArgsTuple::nullary());
            let (res, trapped) = call_reducer(Some(tx), params);
            (
                InitDatabaseResult {
                    reducer: Some(res.result),
                    tx_offset: res.tx_offset,
                },
                trapped,
            )
        }
    };

    logger.info("Database initialized");
    Ok(rcr)
}

pub struct InitDatabaseResult {
    pub reducer: Option<ReducerCallResult>,
    pub tx_offset: TransactionOffset,
}

pub fn call_identity_connected(
    caller_auth: ConnectionAuthCtx,
    caller_connection_id: ConnectionId,
    module: &ModuleInfo,
    call_reducer: impl FnOnce(Option<MutTxId>, CallReducerParams) -> (ReducerCallResult, bool),
    trapped_slot: &mut bool,
) -> Result<(), ClientConnectedError> {
    let reducer_lookup = module.module_def.lifecycle_reducer(Lifecycle::OnConnect);
    let stdb = module.relational_db();
    let workload = Workload::reducer_no_args(
        ReducerName::new(Identifier::new_unsafe_assume_valid("call_identity_connected".into())),
        caller_auth.identity,
        caller_connection_id,
    );
    let mut_tx = stdb.begin_mut_tx(IsolationLevel::Serializable, workload);
    let mut mut_tx = scopeguard::guard(mut_tx, |mut_tx| {
        // If we crash before committing, we need to ensure that the transaction is rolled back.
        // This is necessary to avoid leaving the database in an inconsistent state.
        log::debug!("call_identity_connected: rolling back transaction");
        let (_, metrics, reducer_name) = mut_tx.rollback();
        stdb.report_mut_tx_metrics(reducer_name, metrics, None);
    });

    mut_tx
        .insert_st_client(
            caller_auth.identity,
            caller_connection_id,
            caller_auth.jwt_payload.as_deref(),
        )
        .map_err(DBError::from)
        .map_err(Box::new)?;

    if let Some((reducer_id, reducer_def)) = reducer_lookup {
        // The module defined a lifecycle reducer to handle new connections.
        // Call this reducer.
        // If the call fails (as in, something unexpectedly goes wrong with guest execution),
        // abort the connection: we can't really recover.
        let tx = Some(ScopeGuard::into_inner(mut_tx));
        let params = ModuleHost::call_reducer_params(
            &module.module_def,
            caller_auth.identity,
            Some(caller_connection_id),
            None,
            None,
            None,
            reducer_id,
            reducer_def,
            FunctionArgs::Nullary,
        )
        .map_err(ReducerCallError::from)?;
        let (reducer_outcome, trapped) = call_reducer(tx, params);
        *trapped_slot = trapped;

        match reducer_outcome.outcome {
            // If the reducer committed successfully, we're done.
            // `WasmModuleInstance::call_reducer_with_tx` has already ensured
            // that `st_client` is updated appropriately.
            //
            // It's necessary to spread out the responsibility for updating `st_client` in this way
            // because it's important that `call_identity_connected` commit at most one transaction.
            // A naive implementation of this method would just run the reducer first,
            // then insert into `st_client`,
            // but if we crashed in between, we'd be left in an inconsistent state
            // where the reducer had run but `st_client` was not yet updated.
            ReducerOutcome::Committed => Ok(()),

            // If the reducer returned an error or couldn't run due to insufficient energy,
            // abort the connection: the module code has decided it doesn't want this client.
            ReducerOutcome::Failed(message) => Err(ClientConnectedError::Rejected(*message)),
            ReducerOutcome::BudgetExceeded => Err(ClientConnectedError::OutOfEnergy),
        }
    } else {
        // The module doesn't define a client_connected reducer.
        // We need to commit the transaction to update st_clients and st_connection_credentials.
        //
        // This is necessary to be able to disconnect clients after a server crash.

        // TODO: Is this being broadcast? Does it need to be, or are st_client table subscriptions
        // not allowed?
        // I (jsdt) don't think it was being broadcast previously. See:
        // https://github.com/clockworklabs/SpacetimeDB/issues/3130
        stdb.finish_tx(ScopeGuard::into_inner(mut_tx), Ok(()))
            .map_err(|e: DBError| {
                log::error!("`call_identity_connected`: finish transaction failed: {e:#?}");
                ClientConnectedError::DBError(e.into())
            })?;
        Ok(())
    }
}

/// What became of a request to delete a file.
#[derive(Debug)]
pub enum FileDeleteOutcome {
    /// The module defines no `#[reducer(allow_file_delete)]`, so clients can't delete files.
    NotAllowed,
    /// No live file matches the reference.
    NotFound,
    /// The reducer ran. The file is deleted only if it committed.
    Called(ReducerOutcome),
}

/// Deletes the file `file_ref` names and calls the module's `allow_file_delete` reducer in the same
/// transaction, so that the deletion and the module's own cleanup commit together, or not at all if
/// the reducer refuses.
///
/// The reducer runs after the file is deleted, so `ctx.files()` no longer finds it.
pub fn call_allow_file_delete(
    caller_identity: Identity,
    caller_connection_id: ConnectionId,
    file_ref: FileRef,
    module: &ModuleInfo,
    call_reducer: impl FnOnce(Option<MutTxId>, CallReducerParams) -> (ReducerCallResult, bool),
    trapped_slot: &mut bool,
) -> Result<FileDeleteOutcome, ReducerCallError> {
    let Some((reducer_id, reducer_def)) = module.module_def.lifecycle_reducer(Lifecycle::AllowFileDelete) else {
        return Ok(FileDeleteOutcome::NotAllowed);
    };
    let stdb = module.relational_db();
    let workload = Workload::reducer_no_args(reducer_def.name.clone(), caller_identity, caller_connection_id);
    let mut_tx = stdb.begin_mut_tx(IsolationLevel::Serializable, workload);
    let mut mut_tx = scopeguard::guard(mut_tx, |mut_tx| {
        let (_, metrics, reducer_name) = mut_tx.rollback();
        stdb.report_mut_tx_metrics(reducer_name, metrics, None);
    });
    let to_call_error = |e: DBError| {
        ReducerCallError::from(InvalidReducerArguments(InvalidFunctionArguments {
            err: e.into(),
            function_name: reducer_def.name.clone().into(),
        }))
    };
    let live = crate::db::files::live_file_row_for_ref(&*mut_tx, file_ref)
        .map_err(DBError::from)
        .map_err(to_call_error)?;
    let Some(row) = live else {
        return Ok(FileDeleteOutcome::NotFound);
    };
    let file_id = row.file_id.0;
    crate::db::files::delete_file(stdb, &mut mut_tx, file_id).map_err(to_call_error)?;

    let args = spacetimedb_lib::bsatn::to_vec(&file_id).expect("a file ID always serializes");
    let params = ModuleHost::call_reducer_params(
        &module.module_def,
        caller_identity,
        Some(caller_connection_id),
        None,
        None,
        None,
        reducer_id,
        reducer_def,
        FunctionArgs::Bsatn(args.into()),
    )?;
    let (result, trapped) = call_reducer(Some(ScopeGuard::into_inner(mut_tx)), params);
    *trapped_slot = trapped;
    Ok(FileDeleteOutcome::Called(result.outcome))
}

pub struct CallReducerParams {
    pub timestamp: Timestamp,
    pub caller_identity: Identity,
    pub caller_connection_id: ConnectionId,
    pub client: Option<Arc<ClientConnectionSender>>,
    pub request_id: Option<RequestId>,
    pub timer: Option<Instant>,
    pub reducer_id: ReducerId,
    pub args: ArgsTuple,
}

impl CallReducerParams {
    /// Returns a set of parameters for an internal call
    /// without a client/caller/request_id.
    pub fn from_system(
        timestamp: Timestamp,
        caller_identity: Identity,
        reducer_id: ReducerId,
        args: ArgsTuple,
    ) -> Self {
        Self {
            timestamp,
            caller_identity,
            caller_connection_id: ConnectionId::ZERO,
            client: None,
            request_id: None,
            timer: None,
            reducer_id,
            args,
        }
    }
}

struct PreparedReducerCall {
    name: ReducerName,
    params: CallReducerParams,
}

struct PreparedProcedureCall {
    name: String,
    params: CallProcedureParams,
}

pub enum ViewCommand {
    AddSingleSubscription {
        sender: Arc<ClientConnectionSender>,
        auth: AuthCtx,
        request: ws_v1::SubscribeSingle,
        _timer: Instant,
    },
    AddMultiSubscription {
        sender: Arc<ClientConnectionSender>,
        auth: AuthCtx,
        request: ws_v1::SubscribeMulti,
        _timer: Instant,
    },
    AddLegacySubscription {
        sender: Arc<ClientConnectionSender>,
        auth: AuthCtx,
        subscribe: ws_v1::Subscribe,
        _timer: Instant,
    },
    AddSubscriptionV2 {
        sender: Arc<ClientConnectionSender>,
        auth: AuthCtx,
        request: ws_v2::Subscribe,
        _timer: Instant,
    },
    AddBatchSubscription {
        sender: Arc<ClientConnectionSender>,
        auth: AuthCtx,
        request: ws_v2::SubscribeBatch,
        _timer: Instant,
    },
    RemoveSingleSubscription {
        sender: Arc<ClientConnectionSender>,
        auth: AuthCtx,
        request: ws_v1::Unsubscribe,
        timer: Instant,
    },
    RemoveMultiSubscription {
        sender: Arc<ClientConnectionSender>,
        auth: AuthCtx,
        request: ws_v1::UnsubscribeMulti,
        timer: Instant,
    },
    RemoveSubscriptionV2 {
        sender: Arc<ClientConnectionSender>,
        auth: AuthCtx,
        request: ws_v2::Unsubscribe,
        timer: Instant,
    },
}

pub type ViewCommandResult = Result<Option<ExecutionMetrics>, DBError>;

#[derive(Clone, Copy)]
pub(in crate::host) struct ViewCommandMetric {
    workload: WorkloadType,
    timer: Instant,
}

pub(in crate::host) enum ViewCommandErrorTarget {
    V1 {
        sender: Arc<ClientConnectionSender>,
        request_id: Option<RequestId>,
        query_id: Option<ws_v1::QueryId>,
        timer: Option<Instant>,
    },
    V2 {
        sender: Arc<ClientConnectionSender>,
        request_id: Option<RequestId>,
        query_set_id: ws_v2::QuerySetId,
    },
    /// A [`ViewCommand::AddBatchSubscription`] which failed as a whole.
    /// Every set in the batch is reported as failed with the same error.
    Batch {
        sender: Arc<ClientConnectionSender>,
        request_id: RequestId,
        query_set_ids: Box<[ws_v2::QuerySetId]>,
    },
}

impl ViewCommand {
    pub(in crate::host) fn metric(&self) -> ViewCommandMetric {
        match self {
            Self::AddSingleSubscription { _timer, .. }
            | Self::AddMultiSubscription { _timer, .. }
            | Self::AddLegacySubscription { _timer, .. }
            | Self::AddSubscriptionV2 { _timer, .. }
            | Self::AddBatchSubscription { _timer, .. } => ViewCommandMetric {
                workload: WorkloadType::Subscribe,
                timer: *_timer,
            },
            Self::RemoveSingleSubscription { timer, .. }
            | Self::RemoveMultiSubscription { timer, .. }
            | Self::RemoveSubscriptionV2 { timer, .. } => ViewCommandMetric {
                workload: WorkloadType::Unsubscribe,
                timer: *timer,
            },
        }
    }

    pub(in crate::host) fn error_target(&self) -> ViewCommandErrorTarget {
        match self {
            Self::AddSingleSubscription {
                sender,
                request,
                _timer,
                ..
            } => ViewCommandErrorTarget::V1 {
                sender: sender.clone(),
                request_id: Some(request.request_id),
                query_id: Some(request.query_id),
                timer: Some(*_timer),
            },
            Self::AddMultiSubscription {
                sender,
                request,
                _timer,
                ..
            } => ViewCommandErrorTarget::V1 {
                sender: sender.clone(),
                request_id: Some(request.request_id),
                query_id: Some(request.query_id),
                timer: Some(*_timer),
            },
            Self::AddLegacySubscription {
                sender,
                subscribe,
                _timer,
                ..
            } => ViewCommandErrorTarget::V1 {
                sender: sender.clone(),
                request_id: Some(subscribe.request_id),
                query_id: None,
                timer: Some(*_timer),
            },
            Self::RemoveSingleSubscription {
                sender, request, timer, ..
            } => ViewCommandErrorTarget::V1 {
                sender: sender.clone(),
                request_id: Some(request.request_id),
                query_id: Some(request.query_id),
                timer: Some(*timer),
            },
            Self::RemoveMultiSubscription {
                sender, request, timer, ..
            } => ViewCommandErrorTarget::V1 {
                sender: sender.clone(),
                request_id: Some(request.request_id),
                query_id: Some(request.query_id),
                timer: Some(*timer),
            },
            Self::AddSubscriptionV2 { sender, request, .. } => ViewCommandErrorTarget::V2 {
                sender: sender.clone(),
                request_id: Some(request.request_id),
                query_set_id: request.query_set_id,
            },
            Self::RemoveSubscriptionV2 { sender, request, .. } => ViewCommandErrorTarget::V2 {
                sender: sender.clone(),
                request_id: Some(request.request_id),
                query_set_id: request.query_set_id,
            },
            Self::AddBatchSubscription { sender, request, .. } => ViewCommandErrorTarget::Batch {
                sender: sender.clone(),
                request_id: request.request_id,
                query_set_ids: request.sets.iter().map(|set| set.query_set_id).collect(),
            },
        }
    }
}

impl ViewCommandErrorTarget {
    pub(in crate::host) fn send(&self, subscriptions: &ModuleSubscriptions, err: &DBError) {
        let res = match self {
            Self::V1 {
                sender,
                request_id,
                query_id,
                timer,
            } => subscriptions.send_subscription_error_v1(
                sender.clone(),
                *request_id,
                *query_id,
                *timer,
                err.to_string().into(),
            ),
            Self::V2 {
                sender,
                request_id,
                query_set_id,
            } => subscriptions.send_subscription_error_v2(
                sender.clone(),
                *request_id,
                *query_set_id,
                err.to_string().into(),
            ),
            Self::Batch {
                sender,
                request_id,
                query_set_ids,
            } => subscriptions.send_batch_subscription_error(
                sender.clone(),
                *request_id,
                query_set_ids,
                err.to_string().into(),
            ),
        };
        if let Err(send_err) = res {
            log::warn!("failed to send subscription error: {send_err:#}");
        }
    }
}

pub(in crate::host) struct SqlCommand {
    pub(in crate::host) db: Arc<RelationalDB>,
    pub(in crate::host) sql_text: String,
    pub(in crate::host) auth: AuthCtx,
    pub(in crate::host) subs: Option<ModuleSubscriptions>,
}

pub(in crate::host) struct SqlCommandResult {
    pub(in crate::host) result: Result<SqlResult, DBError>,
    pub(in crate::host) head: Vec<(RawIdentifier, AlgebraicType)>,
}

pub(in crate::host) type OneOffQueryResult = anyhow::Result<Option<ExecutionMetrics>>;

pub(in crate::host) struct OneOffQueryJsonParams {
    db: Arc<RelationalDB>,
    subscriptions: ModuleSubscriptions,
    auth: AuthCtx,
    query: String,
    client: Arc<ClientConnectionSender>,
    message_id: Vec<u8>,
    timer: Instant,
}

pub(in crate::host) struct OneOffQueryBsatnParams {
    db: Arc<RelationalDB>,
    subscriptions: ModuleSubscriptions,
    auth: AuthCtx,
    query: String,
    client: Arc<ClientConnectionSender>,
    message_id: Vec<u8>,
    timer: Instant,
    rlb_pool: BsatnRowListBuilderPool,
}

pub(in crate::host) struct OneOffQueryV2Params {
    db: Arc<RelationalDB>,
    subscriptions: ModuleSubscriptions,
    auth: AuthCtx,
    query: String,
    client: Arc<ClientConnectionSender>,
    request_id: u32,
    timer: Instant,
    rlb_pool: BsatnRowListBuilderPool,
}

pub(in crate::host) enum OneOffQueryRequest {
    Json(OneOffQueryJsonParams),
    Bsatn(OneOffQueryBsatnParams),
    V2(OneOffQueryV2Params),
}

impl OneOffQueryRequest {
    pub(in crate::host) fn label(&self) -> &'static str {
        match self {
            Self::Json(_) => "one_off_query_json",
            Self::Bsatn(_) => "one_off_query_bsatn",
            Self::V2(_) => "one_off_query_v2",
        }
    }

    pub(in crate::host) fn timer(&self) -> Instant {
        match self {
            Self::Json(params) => params.timer,
            Self::Bsatn(params) => params.timer,
            Self::V2(params) => params.timer,
        }
    }

    pub(in crate::host) fn run(self) -> OneOffQueryResult {
        match self {
            Self::Json(params) => ModuleHost::one_off_query_json_inner(params),
            Self::Bsatn(params) => ModuleHost::one_off_query_bsatn_inner(params),
            Self::V2(params) => ModuleHost::one_off_query_v2_inner(params),
        }
    }
}

#[derive(Clone)]
pub(crate) struct ProcedureResultTarget {
    sender: Arc<ClientConnectionSender>,
    request_id: RequestId,
}

impl ProcedureResultTarget {
    pub(crate) fn new(sender: Arc<ClientConnectionSender>, request_id: RequestId) -> Self {
        Self { sender, request_id }
    }
}

pub struct CallViewParams {
    pub view_name: NamespacedIdentifier,
    pub view_id: ViewId,
    pub table_id: TableId,
    pub fn_ptr: ViewFnPtr,
    /// This is not always the same identity as `sender`.
    /// For subscribe and sql calls it will be.
    /// However for atomic view update after a reducer call,
    /// this will be the caller of the reducer.
    pub caller: Identity,
    pub sender: Option<Identity>,
    pub args: ArgsTuple,
    /// The key of the instance being evaluated: its rows are stored, and its reads tracked, under it.
    pub view_call: ViewCallInfo,
    pub row_type: AlgebraicTypeRef,
    pub timestamp: Timestamp,
    /// The typespace of the module that owns this view.
    /// For root views this equals the top-level typespace;
    /// for submodule views this is the submodule's own typespace.
    ///
    /// Wrapped in an `Arc` so per-instance view calls don't deep-clone the typespace.
    pub view_typespace: Arc<Typespace>,
}

pub(crate) struct ResolvedViewForRefresh<'a> {
    pub view_id: ViewId,
    pub table_id: TableId,
    pub view_def: &'a ViewDef,
    /// The full namespaced view name as stored in `st_view` (e.g. `"lib.library_view"`).
    pub view_name: NamespacedIdentifier,
    /// The globally-offset fn_ptr expected by the guest dispatch layer.
    /// For submodule views this differs from `view_def.fn_ptr`, which is local to the owning module.
    pub global_fn_ptr: ViewFnPtr,
    /// The `ModuleDef` that owns this view. Use this (not the root def) to resolve
    /// type-index references in the `ViewDef`.
    pub owning_def: &'a ModuleDef,
}

/// Lookup a module's [`ViewDef`] and check for consistency among
/// its readset, `st_view`, and the [`ModuleDef`].
pub(crate) fn resolve_view_for_refresh<'a>(
    tx: &MutTxId,
    module_def: &'a ModuleDef,
    view_call: &ViewCallInfo,
) -> anyhow::Result<ResolvedViewForRefresh<'a>> {
    let st_view = tx
        .lookup_st_view(view_call.view_id)
        .with_context(|| format!("failed to look up view {}", view_call.view_id))?;

    let view_id = st_view.view_id;
    let table_id = st_view
        .table_id
        .ok_or_else(|| anyhow::anyhow!("view {:?} does not have a backing table", view_id))?;

    let (global_fn_ptr, view_def, owning_def) = module_def
        .view_by_name_with_global_fn_ptr(&st_view.view_name.clone().into())
        .ok_or_else(|| {
            anyhow::anyhow!(
                "view `{}` for view id `{}` not found in current module",
                st_view.view_name,
                view_id
            )
        })?;

    let is_anonymous = view_def.is_anonymous;

    if st_view.is_anonymous != is_anonymous {
        return Err(anyhow::anyhow!(
            "found is_anonymous={} in st_view, but {} in module when updating view `{}`",
            st_view.is_anonymous,
            is_anonymous,
            st_view.view_name,
        ));
    }

    Ok(ResolvedViewForRefresh {
        view_id,
        table_id,
        view_def,
        view_name: st_view.view_name.into(),
        global_fn_ptr,
        owning_def,
    })
}

pub struct CallProcedureParams {
    pub timestamp: Timestamp,
    pub caller_identity: Identity,
    pub caller_connection_id: ConnectionId,
    pub timer: Option<Instant>,
    pub procedure_id: ProcedureId,
    pub args: ArgsTuple,
    /// Inherited from the calling connection/request.
    /// Scheduled procedures default to true.
    pub confirmed_reads: bool,
}

impl CallProcedureParams {
    /// Returns a set of parameters for an internal call
    /// without a client/caller/request_id.
    pub fn from_system(
        timestamp: Timestamp,
        caller_identity: Identity,
        procedure_id: ProcedureId,
        args: ArgsTuple,
    ) -> Self {
        Self {
            timestamp,
            caller_identity,
            caller_connection_id: ConnectionId::ZERO,
            timer: None,
            procedure_id,
            args,
            confirmed_reads: true,
        }
    }
}

pub struct CallHttpHandlerParams {
    pub timestamp: Timestamp,
    /// The random identity the host created for this request, and its token.
    pub caller_auth: ConnectionAuthCtx,
    pub handler_id: HttpHandlerId,
    pub request: HttpRequest,
    pub request_body: Bytes,
}

/// Holds a [`Module`] and a set of [`Instance`]s from it,
/// and allocates the [`Instance`]s to be used for function calls.
///
/// Capable of managing and allocating multiple instances of the same module,
/// but this functionality is currently unused, as only one reducer runs at a time.
/// Procedures need multiple instances, as each procedure invocation has its own
/// sandboxed instance and multiple procedures can run concurrently with up to
/// one reducer.
struct ModuleInstanceManager<M: GenericModule> {
    instances: Mutex<VecDeque<M::Instance>>,
    module: M,
    metrics: InstanceManagerMetrics,
    instance_slots: Option<Arc<Semaphore>>,
}

struct ModuleInstanceLease<I> {
    instance: I,
    slot: Option<OwnedSemaphorePermit>,
}

/// Holds the single shared instance used by the JS main execution path.
///
/// Unlike [`ModuleInstanceManager`], checkout is not exclusive: callers get a
/// clone of the active instance handle immediately and enqueue work on its
/// sender. Trap and heap-limit recovery happens inside the worker thread, so
/// the manager is only responsible for keeping the sender handle alive.
struct SharedJsMainInstanceManager {
    active: JsMainInstance,
    _metrics: InstanceManagerMetrics,
}

#[derive(Clone)]
pub(in crate::host) struct InstanceManagerMetrics {
    module_instances: ModuleInstancesMetric,
    create_instance_time: CreateInstanceTimeMetric,
}

/// Handle on the `spacetime_module_create_instance_time_seconds` label for a particular database
/// which calls `remove_label_values` to clean up on drop.
#[derive(Clone)]
struct CreateInstanceTimeMetric {
    inner: Arc<CreateInstanceTimeMetricInner>,
}

struct CreateInstanceTimeMetricInner {
    metric: Histogram,
    host_type: HostType,
    database_identity: Identity,
}

/// Handle on the `spacetime_module_instances` label for a particular database
/// which calls `remove_label_values` to clean up on drop.
#[derive(Clone)]
struct ModuleInstancesMetric {
    inner: Arc<ModuleInstancesMetricInner>,
}

struct ModuleInstancesMetricInner {
    metric: IntGauge,
    host_type: HostType,
    database_identity: Identity,
    count: std::sync::Mutex<i64>,
}

impl Drop for CreateInstanceTimeMetricInner {
    fn drop(&mut self) {
        let _ = WORKER_METRICS
            .module_create_instance_time_seconds
            .remove_label_values(&self.database_identity, &self.host_type);
    }
}

impl Drop for ModuleInstancesMetricInner {
    fn drop(&mut self) {
        let _ = WORKER_METRICS
            .module_instances
            .remove_label_values(&self.database_identity, &self.host_type);
    }
}

impl InstanceManagerMetrics {
    pub(in crate::host) fn new(host_type: HostType, database_identity: Identity) -> Self {
        Self {
            module_instances: ModuleInstancesMetric::new(host_type, database_identity),
            create_instance_time: CreateInstanceTimeMetric::new(host_type, database_identity),
        }
    }

    pub(in crate::host) fn observe_instance_created(&self, duration: std::time::Duration) {
        self.create_instance_time.observe(duration);
        self.module_instances.inc();
    }

    fn track_initial_instance(&self) {
        self.module_instances.inc();
    }

    pub(in crate::host) fn track_instance_removed(&self) {
        self.module_instances.dec();
    }
}

impl ModuleInstancesMetric {
    fn new(host_type: HostType, database_identity: Identity) -> Self {
        let metric = WORKER_METRICS
            .module_instances
            .with_label_values(&database_identity, &host_type);
        metric.set(0);

        Self {
            inner: Arc::new(ModuleInstancesMetricInner {
                metric,
                host_type,
                database_identity,
                count: std::sync::Mutex::new(0),
            }),
        }
    }

    fn inc(&self) {
        let mut count = self.inner.count.lock().unwrap();
        *count += 1;
        self.inner.metric.set(*count);
    }

    fn dec(&self) {
        let mut count = self.inner.count.lock().unwrap();
        if *count == 0 {
            return;
        }
        *count -= 1;
        self.inner.metric.set(*count);
    }
}

impl CreateInstanceTimeMetric {
    fn new(host_type: HostType, database_identity: Identity) -> Self {
        Self {
            inner: Arc::new(CreateInstanceTimeMetricInner {
                metric: WORKER_METRICS
                    .module_create_instance_time_seconds
                    .with_label_values(&database_identity, &host_type),
                host_type,
                database_identity,
            }),
        }
    }

    fn observe(&self, duration: std::time::Duration) {
        self.inner.metric.observe(duration.as_secs_f64());
    }
}

impl<M: GenericModule> ModuleInstanceManager<M> {
    fn new_bounded_with_metrics(
        module: M,
        init_inst: Option<M::Instance>,
        metrics: InstanceManagerMetrics,
        max_instances: NonZeroUsize,
    ) -> Self {
        Self::new_inner(module, init_inst, metrics, Some(max_instances))
    }

    fn new_inner(
        module: M,
        init_inst: Option<M::Instance>,
        metrics: InstanceManagerMetrics,
        max_instances: Option<NonZeroUsize>,
    ) -> Self {
        let mut instances = VecDeque::new();
        instances.extend(init_inst);
        let initial_instances = instances.len();
        if let Some(max_instances) = max_instances {
            assert!(
                initial_instances <= max_instances.get(),
                "initial module instance count exceeds bounded pool size"
            );
        }
        for _ in 0..instances.len() {
            metrics.track_initial_instance();
        }

        Self {
            instances: Mutex::new(instances),
            module,
            metrics,
            instance_slots: max_instances.map(|max_instances| Arc::new(Semaphore::new(max_instances.get()))),
        }
    }

    async fn with_instance<R>(&self, f: impl AsyncFnOnce(M::Instance) -> (R, M::Instance)) -> R {
        let ModuleInstanceLease { instance, slot } = self.get_instance().await;
        let (res, instance) = f(instance).await;
        self.return_instance(ModuleInstanceLease { instance, slot });
        res
    }

    async fn get_instance(&self) -> ModuleInstanceLease<M::Instance> {
        let slot = if let Some(instance_slots) = &self.instance_slots {
            Some(
                instance_slots
                    .clone()
                    .acquire_owned()
                    .await
                    .expect("module instance slot semaphore should not close"),
            )
        } else {
            None
        };

        let instance = {
            let mut instances = self.instances.lock();
            instances.pop_back()
        };
        let instance = if let Some(instance) = instance {
            instance
        } else {
            let start_time = std::time::Instant::now();
            let res = self.module.create_instance().await;
            let elapsed_time = start_time.elapsed();
            self.metrics.observe_instance_created(elapsed_time);
            res
        };

        ModuleInstanceLease { instance, slot }
    }

    fn return_instance(&self, lease: ModuleInstanceLease<M::Instance>) {
        let ModuleInstanceLease { instance, slot } = lease;
        if instance.needs_replacement() {
            // Don't return unusable instances; they may have left internal data
            // structures in the guest `Instance` in a bad state, or the backing
            // worker may have already exited.
            self.metrics.track_instance_removed();
            return;
        }

        self.instances.lock().push_front(instance);
        drop(slot);
    }
}

impl SharedJsMainInstanceManager {
    fn new(init_inst: JsMainInstance, metrics: InstanceManagerMetrics) -> Self {
        metrics.track_initial_instance();
        Self {
            active: init_inst,
            _metrics: metrics,
        }
    }

    fn with_instance<R>(&self, f: impl FnOnce(JsMainInstance) -> R) -> R {
        f(self.active.clone())
    }
}

#[derive(Clone)]
pub struct ModuleHost {
    pub info: Arc<ModuleInfo>,
    inner: Arc<ModuleHostInner>,
    /// Called whenever a reducer call on this host panics.
    on_panic: Arc<dyn Fn() + Send + Sync + 'static>,

    /// Marks whether this module has been closed by [`Self::exit`].
    ///
    /// When this is true, most operations will fail with [`NoSuchModule`].
    closed: Arc<AtomicBool>,
}

impl fmt::Debug for ModuleHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModuleHost")
            .field("info", &self.info)
            .field("inner", &Arc::as_ptr(&self.inner))
            .finish()
    }
}

pub struct WeakModuleHost {
    info: Arc<ModuleInfo>,
    inner: Weak<ModuleHostInner>,
    on_panic: Weak<dyn Fn() + Send + Sync + 'static>,
    closed: Weak<AtomicBool>,
}

#[derive(Debug)]
pub enum UpdateDatabaseResult {
    NoUpdateNeeded,
    UpdatePerformed {
        /// The transaction offset of the successful database update.
        tx_offset: TransactionOffset,
        /// The durable transaction offset of the database.
        /// `None` if the database is in-memory only.
        durable_offset: Option<DurableOffset>,
    },
    UpdatePerformedWithClientDisconnect {
        /// The transaction offset of the successful database update.
        tx_offset: TransactionOffset,
        /// The durable transaction offset of the database.
        /// `None` if the database is in-memory only.
        durable_offset: Option<DurableOffset>,
    },
    AutoMigrateError(Box<ErrorStream<AutoMigrateError>>),
    ErrorExecutingMigration(MigrationExecutionError),
}

#[derive(Debug)]
pub enum MigrationExecutionError {
    User(UserMigrationExecutionError),
    Other(anyhow::Error),
}

#[derive(Debug, thiserror::Error)]
#[error("the migration returned an error: {0}")]
pub struct UserMigrationExecutionError(pub Box<str>);

impl From<Box<str>> for UserMigrationExecutionError {
    fn from(msg: Box<str>) -> Self {
        Self(msg)
    }
}

impl From<anyhow::Error> for MigrationExecutionError {
    fn from(e: anyhow::Error) -> Self {
        Self::Other(e)
    }
}

impl UpdateDatabaseResult {
    /// Check if a database update was successful.
    pub fn was_successful(&self) -> bool {
        matches!(
            self,
            UpdateDatabaseResult::UpdatePerformed { .. }
                | UpdateDatabaseResult::NoUpdateNeeded
                | UpdateDatabaseResult::UpdatePerformedWithClientDisconnect { .. }
        )
    }
}

/// What committing an uploaded file's record did.
pub enum UploadedFileRecorded {
    /// The record committed.
    Inserted {
        /// The transaction offset of the commit.
        tx_offset: TransactionOffset,
        /// The durable transaction offset of the database.
        /// `None` if the database is in-memory only.
        durable_offset: Option<DurableOffset>,
    },
    /// Another attempt with the same idempotency key completed first, creating this file.
    /// Nothing was committed.
    KeyAlreadyCompleted { file_id: spacetimedb_lib::FileId },
    /// A view that reads files failed, or ran out of energy, while being re-evaluated for the record,
    /// so the record was rolled back, as a reducer's writes are when a view fails.
    ViewFailed { message: String },
}

#[derive(Debug)]
pub enum UpdateEnvironmentResult {
    NoUpdateNeeded,
    UpdatePerformed {
        /// The transaction offset of the successful database update.
        tx_offset: TransactionOffset,
        /// The durable transaction offset of the database.
        /// `None` if the database is in-memory only.
        durable_offset: Option<DurableOffset>,
    },
    ErrorExecutingMigration(anyhow::Error),
}
impl UpdateEnvironmentResult {
    /// Check if an environment update was successful.
    pub fn was_successful(&self) -> bool {
        matches!(self, Self::UpdatePerformed { .. })
    }
}

impl From<UpdateEnvironmentResult> for UpdateDatabaseResult {
    fn from(value: UpdateEnvironmentResult) -> Self {
        match value {
            UpdateEnvironmentResult::NoUpdateNeeded => Self::NoUpdateNeeded,
            UpdateEnvironmentResult::UpdatePerformed {
                tx_offset,
                durable_offset,
            } => Self::UpdatePerformed {
                tx_offset,
                durable_offset,
            },
            UpdateEnvironmentResult::ErrorExecutingMigration(e) => Self::ErrorExecutingMigration(e.into()),
        }
    }
}

#[derive(thiserror::Error, Debug)]
#[error("no such module")]
pub struct NoSuchModule;

/// Result of processing an IDC delivery, including retransmissions.
/// New and replayed results must be durable before the transport replies.
pub enum IdcReducerCallOutcome {
    /// Recorded a new terminal result, either from reducer execution or validation failure.
    /// The transaction offset identifies the commit that must become durable.
    Recorded(ReducerCallResultWithTxOffset),
    /// Returned the stored result of an earlier delivery without invoking the reducer again.
    Replayed(IdcStoredReducerOutcome),
    /// The sender already acknowledged this delivery, so its stored result was removed.
    /// The reducer is not invoked again.
    AlreadyAcked,
}

#[derive(Debug)]
pub struct IdcStoredReducerOutcome {
    pub result_status: StInboundMsgResultStatus,
    pub result_payload: Bytes,
    /// Committed prefix containing the stored outcome; the transport waits for durability.
    pub tx_offset: u64,
}

/// The receiver's state for an ordered delivery.
#[derive(Debug)]
pub(super) enum IdcSequenceState {
    /// This is the next sequence. Execute or record its failure in the checking transaction.
    Ready,
    /// This message was already processed. Return its stored outcome without running it again.
    Replayed(StInboundMsgRow),
    /// The sender acknowledged this message, so its stored outcome has been removed.
    AlreadyAcked,
}

/// The sender, stream, and sequence of an IDC request.
#[derive(Clone, Copy)]
pub(super) struct IdcMessageParams {
    pub sender_identity: Identity,
    pub stream_id: u64,
    pub seq: u64,
}

/// A validation failure that must be recorded before replying to the sender.
#[derive(Debug, thiserror::Error)]
enum IdcTerminalError {
    #[error(transparent)]
    InvalidArgs(#[from] InvalidReducerArguments),
    #[error("IDC reducer does not exist: {0}")]
    NoSuchReducer(String),
    #[error("IDC reducer signature mismatch for {reducer}: expected {expected}, got {actual}")]
    SignatureMismatch {
        reducer: String,
        expected: Hash,
        actual: Hash,
    },
}

/// A receiver failure that leaves the message pending for retry.
#[derive(Debug, thiserror::Error)]
pub enum IdcDeliveryFailure {
    #[error(transparent)]
    NoSuchModule(#[from] NoSuchModule),
    #[error("IDC delivery is out of order: expected seq {expected}, got {actual}")]
    OutOfOrder { expected: u64, actual: u64 },
    #[error(transparent)]
    Datastore(#[from] DBError),
    #[error("internal IDC reducer call error: {0}")]
    Internal(String),
}

#[derive(thiserror::Error, Debug)]
pub enum ReducerCallError {
    #[error(transparent)]
    Args(#[from] InvalidReducerArguments),
    #[error(transparent)]
    NoSuchModule(#[from] NoSuchModule),
    #[error("The reducer worker encountered a fatal error: {0}")]
    WorkerError(String),
    #[error("no such reducer")]
    NoSuchReducer,
    #[error("no such scheduled reducer")]
    ScheduleReducerNotFound,
    #[error("can't directly call special {0:?} lifecycle reducer")]
    LifecycleReducer(Lifecycle),
}

#[derive(Debug, PartialEq, Eq)]
pub enum ViewOutcome {
    Success,
    Failed(String),
    BudgetExceeded,
}

impl From<EventStatus> for ViewOutcome {
    fn from(status: EventStatus) -> Self {
        match status {
            EventStatus::Committed(_) => ViewOutcome::Success,
            EventStatus::FailedUser(e) | EventStatus::FailedInternal(e) => ViewOutcome::Failed(e),
            EventStatus::OutOfEnergy => ViewOutcome::BudgetExceeded,
        }
    }
}

pub struct ViewCallResult {
    pub outcome: ViewOutcome,
    pub tx: MutTxId,
    pub execution_budget_used: FunctionBudget,
    pub total_duration: Duration,
    // Includes the time spent calling the user-defined view function, but not the time spent materializing the view
    // after that function returns.
    pub call_duration: Duration,
    pub abi_duration: Duration,
}

impl fmt::Debug for ViewCallResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ViewCallResult")
            .field("outcome", &self.outcome)
            .field("execution_budget_used", &self.execution_budget_used)
            .field("total_duration", &self.total_duration)
            .field("call_duration", &self.call_duration)
            .field("abi_duration", &self.abi_duration)
            .finish()
    }
}

impl ViewCallResult {
    pub fn default(tx: MutTxId) -> Self {
        Self {
            outcome: ViewOutcome::Success,
            execution_budget_used: FunctionBudget::ZERO,
            total_duration: Duration::ZERO,
            call_duration: Duration::ZERO,
            abi_duration: Duration::ZERO,
            tx,
        }
    }

    fn into_materialized_tx(self, db: &RelationalDB) -> Result<MutTxId, ViewCallError> {
        let error = match self.outcome {
            ViewOutcome::Success => return Ok(self.tx),
            ViewOutcome::Failed(error) => error,
            ViewOutcome::BudgetExceeded => "View execution exceeded its budget".into(),
        };
        // Materialization may have inserted some backing rows before failing.
        // Roll back before callers can commit or mark the view materialized.
        ModuleSubscriptions::rollback_mut_tx(db, self.tx);
        Err(ViewCallError::InternalError(error))
    }
}

#[derive(thiserror::Error, Debug)]
pub enum ViewCallError {
    #[error(transparent)]
    Args(#[from] InvalidViewArguments),
    #[error(transparent)]
    NoSuchModule(#[from] NoSuchModule),
    #[error("no such view")]
    NoSuchView,
    #[error("Table does not exist for view `{0}`")]
    TableDoesNotExist(ViewId),
    #[error("missing client connection for view call trigged by subscription")]
    MissingClientConnection,
    #[error("DB error during view call: {0}")]
    DatastoreError(#[from] DatastoreError),
    #[error("The module instance encountered a fatal error: {0}")]
    InternalError(String),
}

#[derive(thiserror::Error, Debug)]
pub enum ProcedureCallError {
    #[error(transparent)]
    Args(#[from] InvalidProcedureArguments),
    #[error(transparent)]
    NoSuchModule(#[from] NoSuchModule),
    #[error("No such procedure")]
    NoSuchProcedure,
    #[error("Procedure terminated due to insufficient budget")]
    OutOfEnergy,
    #[error("The module instance encountered a fatal error: {0}")]
    InternalError(String),
}

#[derive(thiserror::Error, Debug)]
pub enum HttpHandlerCallError {
    #[error(transparent)]
    NoSuchModule(#[from] NoSuchModule),
    #[error("no such http handler")]
    NoSuchHandler,
    #[error("The module instance encountered a fatal error: {0}")]
    InternalError(String),
}

#[derive(thiserror::Error, Debug)]
pub enum InitDatabaseError {
    #[error(transparent)]
    Args(#[from] InvalidReducerArguments),
    #[error(transparent)]
    NoSuchModule(#[from] NoSuchModule),
    #[error(transparent)]
    Other(anyhow::Error),
}

#[derive(thiserror::Error, Debug)]
pub enum ClientConnectedError {
    #[error(transparent)]
    ReducerCall(#[from] ReducerCallError),
    #[error("Failed to insert `st_client` row for module without client_connected reducer: {0}")]
    DBError(#[from] Box<DBError>),
    #[error("Connection rejected by `client_connected` reducer: {0}")]
    Rejected(Box<str>),
    #[error("Insufficient energy balance to run `client_connected` reducer")]
    OutOfEnergy,
}

pub struct RefInstance<'a, I: WasmInstance> {
    pub common: &'a mut InstanceCommon,
    pub instance: &'a mut I,
}

macro_rules! call_view_command_method {
    (
        $(#[$meta:meta])*
        pub async fn $method:ident(
            &self,
            $($arg:ident: $arg_ty:ty),* $(,)?
        ) -> $label:literal => $variant:ident $body:tt
    ) => {
        $(#[$meta])*
        pub async fn $method(
            &self,
            $($arg: $arg_ty),*
        ) -> Result<Option<ExecutionMetrics>, DBError> {
            self.call_view_command_for_websocket(
                $label,
                ViewCommand::$variant $body,
            )
            .await
        }
    };
}

macro_rules! call_instance {
    (
        $self:expr,
        $label:expr,
        $arg:expr,
        |$wasm_arg:pat_param, $wasm_inst:ident| $wasm:expr,
        |$js_arg:pat_param, $js_inst:ident| $js:expr $(,)?
    ) => {
        $self
            .call(
                $label,
                $arg,
                |$wasm_arg, $wasm_inst| $wasm,
                async |$js_arg, $js_inst| $js,
            )
            .await
    };
}

macro_rules! call_pooled_instance {
    (
        $self:expr,
        $label:expr,
        $arg:expr,
        |$wasm_arg:pat_param, $wasm_inst:ident| $wasm:expr,
        |$js_arg:pat_param, $js_inst:ident| $js:expr $(,)?
    ) => {
        $self
            .call_pooled(
                $label,
                $arg,
                async |$wasm_arg, $wasm_inst| $wasm,
                async |$js_arg, $js_inst| $js,
            )
            .await
    };
}

impl ModuleHost {
    pub(super) fn new(
        module: ModuleWithInstance,
        on_panic: impl Fn() + Send + Sync + 'static,
        database_identity: Identity,
    ) -> Self {
        let info;
        let inner = match module {
            ModuleWithInstance::Wasm {
                module,
                procedure_module,
                thread_name,
                core,
                init_inst,
                procedure_instance_pool_size,
            } => {
                info = module.info();
                let module = Arc::new(module);
                let procedure_module = Arc::new(procedure_module);
                let metrics = InstanceManagerMetrics::new(module.host_type(), database_identity);
                let main_state = WasmtimeModuleState::new(module.clone(), init_inst, metrics.clone());

                let executor = core.spawn_executor(main_state, thread_name);
                let procedure_instances = Arc::new(ModuleInstanceManager::new_bounded_with_metrics(
                    procedure_module,
                    None,
                    metrics,
                    procedure_instance_pool_size,
                ));
                Arc::new(ModuleHostInner::Wasm(Box::new(WasmtimeModuleHost {
                    module,
                    executor,
                    procedure_instances,
                })))
            }
            ModuleWithInstance::Js { module, init_inst } => {
                info = module.info();
                let metrics = module.metrics();
                let procedure_instance_pool_size = module.procedure_instance_pool_size();
                let host_module = module.clone();
                let main_instance = SharedJsMainInstanceManager::new(init_inst, metrics.clone());
                let procedure_instances = ModuleInstanceManager::new_bounded_with_metrics(
                    module,
                    None,
                    metrics,
                    procedure_instance_pool_size,
                );
                Arc::new(ModuleHostInner::Js(Box::new(V8ModuleHost {
                    module: host_module,
                    main_instance,
                    procedure_instances,
                })))
            }
        };
        let on_panic = Arc::new(on_panic);

        ModuleHost {
            info,
            inner,
            on_panic,
            closed: Arc::new(AtomicBool::new(false)),
        }
    }

    #[inline]
    pub fn info(&self) -> &ModuleInfo {
        &self.info
    }

    #[inline]
    pub fn subscriptions(&self) -> &ModuleSubscriptions {
        &self.info.subscriptions
    }

    #[inline]
    pub fn is_js(&self) -> bool {
        matches!(&*self.inner, ModuleHostInner::Js(_))
    }

    fn is_marked_closed(&self) -> bool {
        // `self.closed` isn't used for any synchronization, it's just a shared flag,
        // so `Ordering::Relaxed` is sufficient.
        self.closed.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn guard_closed(&self) -> Result<(), NoSuchModule> {
        if self.is_marked_closed() {
            Err(NoSuchModule)
        } else {
            Ok(())
        }
    }

    fn start_call_timer(&self, label: &str) -> CallTimerGuard {
        // Record the time until our function starts running.
        let queue_timer = WORKER_METRICS
            .reducer_wait_time
            .with_label_values(&self.info.database_identity, label)
            .start_timer();
        let queue_length_gauge = WORKER_METRICS
            .instance_queue_length
            .with_label_values(&self.info.database_identity);
        queue_length_gauge.inc();
        {
            let queue_length = queue_length_gauge.get();
            WORKER_METRICS
                .instance_queue_length_histogram
                .with_label_values(&self.info.database_identity)
                .observe(queue_length as f64);
        }
        CallTimerGuard {
            queue_timer: Some(queue_timer),
            queue_length_gauge,
        }
    }

    /// Run a function for this module which has access to the module instance.
    ///
    /// The function is run on the module's worker thread for both WASM and V8.
    async fn call<A, R>(
        &self,
        label: &str,
        arg: A,
        wasm: impl FnOnce(A, &mut ModuleInstance) -> R + Send + 'static,
        js: impl AsyncFnOnce(A, &JsMainInstance) -> R,
    ) -> Result<R, NoSuchModule>
    where
        R: Send + 'static,
        A: Send + 'static,
    {
        self.guard_closed()?;
        let timer_guard = self.start_call_timer(label);

        scopeguard::defer_on_unwind!({
            log::error!("module operation {label} panicked");
            (self.on_panic)();
        });

        Ok(match &*self.inner {
            ModuleHostInner::Wasm(host) => {
                let executor = host.executor.clone();
                executor
                    .run_sync_job(move |state| {
                        state.with_instance(move |inst| {
                            drop(timer_guard);
                            wasm(arg, inst)
                        })
                    })
                    .await
            }
            ModuleHostInner::Js(host) => {
                drop(timer_guard);
                host.main_instance
                    .with_instance(|inst| async move { js(arg, &inst).await })
                    .await
            }
        })
    }

    /// Run a function for this module using pooled instances.
    ///
    /// For both WASM and V8/JS, this uses the pooled procedure instances
    /// instead of the shared main instance.
    async fn call_pooled<A, R>(
        &self,
        label: &str,
        arg: A,
        wasm: impl AsyncFnOnce(A, &mut ModuleInstance) -> R + Send + 'static,
        js: impl AsyncFnOnce(A, &JsProcedureInstance) -> R,
    ) -> Result<R, NoSuchModule>
    where
        R: Send + 'static,
        A: Send + 'static,
    {
        self.guard_closed()?;
        let timer_guard = self.start_call_timer(label);

        scopeguard::defer_on_unwind!({
            log::error!("pooled operation {label} panicked");
            (self.on_panic)();
        });

        Ok(match &*self.inner {
            ModuleHostInner::Wasm(host) => {
                let executor = host.executor.clone();
                let instance_manager = host.procedure_instances.clone();
                instance_manager
                    .with_instance(async move |mut inst| {
                        executor
                            .run_async_job(async move || {
                                drop(timer_guard);
                                let res = wasm(arg, &mut inst).await;
                                (res, inst)
                            })
                            .await
                    })
                    .await
            }
            ModuleHostInner::Js(host) => {
                host.procedure_instances
                    .with_instance(async |inst| {
                        drop(timer_guard);
                        let res = js(arg, &inst).await;
                        (res, inst)
                    })
                    .await
            }
        })
    }

    async fn enqueue_main_operation<A, JsFut>(
        &self,
        panic_kind: &'static str,
        label: &str,
        arg: A,
        js: impl FnOnce(A, JsMainInstance, JsFatalHook) -> JsFut,
        wasm: impl FnOnce(A, &WasmtimeModuleHost, JsFatalHook, CallTimerGuard) -> Result<(), NoSuchModule>,
    ) -> Result<(), NoSuchModule>
    where
        A: Send + 'static,
        JsFut: Future<Output = ()> + Send + 'static,
    {
        let panic_label = label.to_owned();
        scopeguard::defer_on_unwind!({
            log::error!("{panic_kind} {panic_label} panicked");
            (self.on_panic)();
        });

        match &*self.inner {
            ModuleHostInner::Js(js_host) => {
                self.guard_closed()?;
                let on_panic = self.on_panic.clone();
                js_host
                    .main_instance
                    .with_instance(|inst| js(arg, inst, on_panic))
                    .await;
                Ok(())
            }
            ModuleHostInner::Wasm(wasm_host) => {
                self.guard_closed()?;
                let timer_guard = self.start_call_timer(label);
                let on_panic = self.on_panic.clone();
                wasm(arg, wasm_host, on_panic, timer_guard)
            }
        }
    }

    async fn call_view_command_for_websocket(
        &self,
        label: &'static str,
        cmd: ViewCommand,
    ) -> Result<Option<ExecutionMetrics>, DBError> {
        let metric = cmd.metric();

        self.enqueue_main_operation(
            "websocket view operation",
            label,
            (cmd, metric),
            |(cmd, metric), inst, on_panic| async move { inst.enqueue_call_view(cmd, metric, on_panic).await },
            move |(cmd, metric), wasm_host, on_panic, timer_guard| {
                let info = wasm_host.module.info();
                wasm_host.enqueue_with_main_instance(
                    label,
                    on_panic,
                    timer_guard,
                    (cmd, metric),
                    move |(cmd, metric), inst| {
                        let result = inst.call_view(cmd);
                        ModuleHost::record_view_command_round_trip(&info, metric);
                        if let Err(err) = result {
                            // TODO: Review log level after guest view errors can be distinguished from internal database failures.
                            log::warn!("websocket view operation failed: {err:#}");
                        }
                    },
                );
                Ok(())
            },
        )
        .await
        .map_err(|e| DBError::Other(anyhow::anyhow!(e)))?;
        Ok(None)
    }

    pub(in crate::host) fn record_view_command_round_trip(info: &ModuleInfo, metric: ViewCommandMetric) {
        match metric.workload {
            WorkloadType::Subscribe => info
                .metrics
                .request_round_trip_subscribe
                .observe(metric.timer.elapsed().as_secs_f64()),
            WorkloadType::Unsubscribe => info
                .metrics
                .request_round_trip_unsubscribe
                .observe(metric.timer.elapsed().as_secs_f64()),
            _ => {}
        }
    }

    async fn call_sql_command(&self, cmd: SqlCommand) -> Result<SqlCommandResult, DBError> {
        call_instance!(self, "call_sql", cmd, |cmd, inst| inst.call_sql(cmd), |cmd, inst| inst
            .call_sql(cmd)
            .await,)
        .map_err(|_| DBError::Other(anyhow::anyhow!("no such module")))
    }

    pub async fn disconnect_client(&self, client_id: ClientActorId) {
        log::trace!("disconnecting client {client_id}");
        if let Err(e @ NoSuchModule) = call_instance!(
            self,
            "disconnect_client",
            client_id,
            |client_id, inst| inst.disconnect_client(client_id),
            |client_id, inst| inst.disconnect_client(client_id).await,
        ) {
            // Skipping client disconnect callback: module host is already closed.
            log::warn!("Error from client_disconnected transaction: {e}");
        }
    }

    pub fn disconnect_client_inner(
        client_id: ClientActorId,
        info: &ModuleInfo,
        call_reducer: impl FnOnce(Option<MutTxId>, CallReducerParams) -> (ReducerCallResult, bool),
        trapped_slot: &mut bool,
    ) -> Result<(), ReducerCallError> {
        // Call the `client_disconnected` reducer, if it exists.
        // This is a no-op if the module doesn't define such a reducer.
        info.subscriptions.remove_subscriber(client_id);
        Self::call_identity_disconnected_inner(
            client_id.identity,
            client_id.connection_id,
            info,
            call_reducer,
            trapped_slot,
        )
    }

    /// Invoke the module's `client_connected` reducer, if it has one,
    /// and insert a new row into `st_client` for `(caller_identity, caller_connection_id)`.
    ///
    /// The host inspects `st_client` when restarting in order to run `client_disconnected` reducers
    /// for clients that were connected at the time when the host went down.
    /// This ensures that every client connection eventually has `client_disconnected` invoked.
    ///
    /// If this method returns `Ok`, then the client connection has been approved,
    /// and the new row has been inserted into `st_client`.
    ///
    /// If this method returns `Err`, then the client connection has either failed or been rejected,
    /// and `st_client` has not been modified.
    /// In this case, the caller should terminate the connection.
    pub async fn call_identity_connected(
        &self,
        caller_auth: ConnectionAuthCtx,
        caller_connection_id: ConnectionId,
    ) -> Result<(), ClientConnectedError> {
        call_instance!(
            self,
            "call_identity_connected",
            (caller_auth, caller_connection_id),
            |(a, b), inst| inst.call_identity_connected(a, b),
            |(a, b), inst| inst.call_identity_connected(a, b).await,
        )
        .map_err(ReducerCallError::from)?
    }

    /// Invokes the `client_disconnected` reducer, if present,
    /// then deletes the client’s rows from `st_client` and `st_connection_credentials`.
    /// If the reducer fails, the rows are still deleted.
    /// Calling this on an already-disconnected client is a no-op.
    pub fn call_identity_disconnected_inner(
        caller_identity: Identity,
        caller_connection_id: ConnectionId,
        info: &ModuleInfo,
        call_reducer: impl FnOnce(Option<MutTxId>, CallReducerParams) -> (ReducerCallResult, bool),
        trapped_slot: &mut bool,
    ) -> Result<(), ReducerCallError> {
        let stdb = info.relational_db();

        let reducer_lookup = info.module_def.lifecycle_reducer(Lifecycle::OnDisconnect);
        let reducer_name = reducer_lookup
            .as_ref()
            .map(|(_, def)| def.name.clone())
            .unwrap_or_else(|| {
                ReducerName::new(Identifier::new_unsafe_assume_valid("__identity_disconnected__".into()))
            });

        let is_client_exist = |mut_tx: &MutTxId| mut_tx.st_client_row(caller_identity, caller_connection_id).is_some();

        let workload = || Workload::reducer_no_args(reducer_name.clone(), caller_identity, caller_connection_id);

        // A fallback transaction that deletes the client from `st_client`.
        let database_identity = stdb.database_identity();
        let fallback = || {
            stdb.with_auto_commit(workload(), |mut_tx| {
                if !is_client_exist(mut_tx) {
                    // The client is already gone. Nothing to do.
                    log::debug!(
                        "`call_identity_disconnected`: no row in `st_client` for ({caller_identity}, {caller_connection_id}), nothing to do",
                    );
                    return Ok(());
                }

                mut_tx
                    .delete_st_client(caller_identity, caller_connection_id, database_identity)
                    .map_err(DBError::from)
            })
            .map_err(|err| {
                log::error!(
                    "`call_identity_disconnected`: fallback transaction to delete from `st_client` failed: {err}"
                );
                InvalidReducerArguments(InvalidFunctionArguments {
                    err: err.into(),
                    function_name: reducer_name.clone().into(),
                })
                .into()
            })
        };

        if let Some((reducer_id, reducer_def)) = reducer_lookup {
            let mut_tx = stdb.begin_mut_tx(IsolationLevel::Serializable, workload());

            if !is_client_exist(&mut_tx) {
                // The client is already gone. Nothing to do.
                log::debug!(
                    "`call_identity_disconnected`: no row in `st_client` for ({caller_identity}, {caller_connection_id}), nothing to do",
                );
                return Ok(());
            }

            // The module defined a lifecycle reducer to handle disconnects. Call it.
            // If it succeeds, `WasmModuleInstance::call_reducer_with_tx` has already ensured
            // that `st_client` is updated appropriately.
            let tx = Some(mut_tx);
            let result = Self::call_reducer_params(
                &info.module_def,
                caller_identity,
                Some(caller_connection_id),
                None,
                None,
                None,
                reducer_id,
                reducer_def,
                FunctionArgs::Nullary,
            )
            .map(|params| {
                let (res, trapped) = call_reducer(tx, params);
                *trapped_slot = trapped;
                res
            });

            // If it failed, we still need to update `st_client`: the client's not coming back.
            // Commit a separate transaction that just updates `st_client`.
            //
            // It's OK for this to not be atomic with the previous transaction,
            // since that transaction didn't commit. If we crash before committing this one,
            // we'll run the `client_disconnected` reducer again unnecessarily,
            // but the commitlog won't contain two invocations of it, which is what we care about.
            match result {
                Err(e) => {
                    log::error!("call_reducer_inner of client_disconnected failed: {e:#?}");
                    fallback()
                }
                Ok(ReducerCallResult {
                    outcome: ReducerOutcome::Failed(_) | ReducerOutcome::BudgetExceeded,
                    ..
                }) => fallback(),

                // If it succeeded, as mentioned above, `st_client` is already updated.
                Ok(ReducerCallResult {
                    outcome: ReducerOutcome::Committed,
                    ..
                }) => Ok(()),
            }
        } else {
            // The module doesn't define a `client_disconnected` reducer.
            // Commit a transaction to update `st_clients`.
            fallback()
        }
    }

    /// Invoke the module's `client_disconnected` reducer, if it has one,
    /// and delete the client's row from `st_client`, if any.
    ///
    /// The host inspects `st_client` when restarting in order to run `client_disconnected` reducers
    /// for clients that were connected at the time when the host went down.
    /// This ensures that every client connection eventually has `client_disconnected` invoked.
    ///
    /// Unlike [`Self::call_identity_connected`],
    /// this method swallows errors returned by the `client_disconnected` reducer.
    /// The database can't reject a disconnection - the client's gone, whether the database likes it or not.
    ///
    /// If this method returns an error, the database is likely to wind up in a bad state,
    /// as that means we've somehow failed to delete from `st_client`.
    /// We cannot meaningfully handle this.
    /// Sometimes it just means that the database no longer exists, though, which is fine.
    pub async fn call_identity_disconnected(
        &self,
        caller_identity: Identity,
        caller_connection_id: ConnectionId,
    ) -> Result<(), ReducerCallError> {
        call_instance!(
            self,
            "call_identity_disconnected",
            (caller_identity, caller_connection_id),
            |(a, b), inst| inst.call_identity_disconnected(a, b),
            |(a, b), inst| inst.call_identity_disconnected(a, b).await,
        )?
    }

    /// Empty the system tables tracking clients without running any lifecycle reducers.
    pub async fn clear_all_clients(&self) -> anyhow::Result<()> {
        call_instance!(
            self,
            "clear_all_clients",
            (),
            |_, inst| inst.clear_all_clients(),
            |_, inst| inst.clear_all_clients().await,
        )?
    }

    fn call_reducer_params(
        owning_def: &ModuleDef,
        caller_identity: Identity,
        caller_connection_id: Option<ConnectionId>,
        client: Option<Arc<ClientConnectionSender>>,
        request_id: Option<RequestId>,
        timer: Option<Instant>,
        reducer_id: ReducerId,
        reducer_def: &ReducerDef,
        args: FunctionArgs,
    ) -> Result<CallReducerParams, InvalidReducerArguments> {
        let args = args
            .into_tuple_for_def(owning_def, reducer_def)
            .map_err(InvalidReducerArguments)?;
        let caller_connection_id = caller_connection_id.unwrap_or(ConnectionId::ZERO);
        Ok(CallReducerParams {
            timestamp: Timestamp::now(),
            caller_identity,
            caller_connection_id,
            client,
            request_id,
            timer,
            reducer_id,
            args,
        })
    }

    fn reducer_call_params<'a>(
        &'a self,
        caller_identity: Identity,
        caller_connection_id: Option<ConnectionId>,
        client: Option<Arc<ClientConnectionSender>>,
        request_id: Option<RequestId>,
        timer: Option<Instant>,
        reducer_name: &str,
        args: FunctionArgs,
    ) -> Result<(&'a ReducerDef, CallReducerParams), ReducerCallError> {
        let (reducer_id, reducer_def, owning_def) = self
            .info
            .module_def
            .reducer_by_name_with_module(reducer_name)
            .ok_or(ReducerCallError::NoSuchReducer)?;
        if let Some(lifecycle) = reducer_def.lifecycle {
            return Err(ReducerCallError::LifecycleReducer(lifecycle));
        }

        if reducer_def.visibility.is_private() && !self.may_call_private(caller_identity) {
            return Err(ReducerCallError::NoSuchReducer);
        }

        Ok((
            reducer_def,
            Self::call_reducer_params(
                owning_def,
                caller_identity,
                caller_connection_id,
                client,
                request_id,
                timer,
                reducer_id,
                reducer_def,
                args,
            )?,
        ))
    }

    /// Validate the requested reducer against module def,
    /// prepare its arguments by calling `call_reducer_params`.
    /// Failures must be considered as terminal outcomes.
    fn call_idc_reducer_param(
        &self,
        caller_identity: Identity,
        caller_connection_id: ConnectionId,
        reducer_name: &str,
        args: FunctionArgs,
        expected_signature_hash: Hash,
    ) -> Result<(&ReducerDef, CallReducerParams), IdcTerminalError> {
        let Some((reducer_id, reducer_def, owning_def)) =
            self.info.module_def.reducer_by_name_with_module(reducer_name)
        else {
            return Err(IdcTerminalError::NoSuchReducer(reducer_name.to_string()));
        };

        if reducer_def.lifecycle.is_some() || reducer_def.visibility.is_private() {
            return Err(IdcTerminalError::NoSuchReducer(reducer_name.to_string()));
        }

        let actual_signature_hash = self.info.reducer_signature_hash(&reducer_def.name);
        if actual_signature_hash != expected_signature_hash {
            return Err(IdcTerminalError::SignatureMismatch {
                reducer: reducer_name.to_string(),
                expected: expected_signature_hash,
                actual: actual_signature_hash,
            });
        }

        let params = Self::call_reducer_params(
            owning_def,
            caller_identity,
            Some(caller_connection_id),
            None,
            None,
            None,
            reducer_id,
            reducer_def,
            args,
        )?;
        Ok((reducer_def, params))
    }

    async fn call_reducer_with_params(
        &self,
        reducer_name: &ReducerName,
        params: CallReducerParams,
    ) -> Result<ReducerCallResult, ReducerCallError> {
        call_instance!(self, reducer_name, params, |p, inst| inst.call_reducer(p), |p, inst| {
            inst.call_reducer(p).await
        },)
        .map_err(Into::into)
    }

    async fn call_reducer_with_params_and_offset(
        &self,
        reducer_name: &ReducerName,
        params: CallReducerParams,
    ) -> Result<ReducerCallResultWithTxOffset, ReducerCallError> {
        call_instance!(
            self,
            reducer_name,
            params,
            |p, inst| inst.call_reducer_with_offset(p),
            |p, inst| { inst.call_reducer_with_offset(p).await },
        )
        .map_err(Into::into)
    }

    /// Check an inbound IDC delivery for the ordered configuration
    /// against the receiver's stream state without mutating it.
    ///
    /// Algorithm:
    ///
    /// 1. Read `applied_prefix`, the highest contiguous `seq` whose terminal
    ///    outcome has already been decided for `(sender_identity, stream_id)`.
    /// 2. If `seq <= applied_prefix`, this is a duplicate or delayed delivery.
    ///    Return the retained outcome when it still exists; otherwise the sender
    ///    has already acknowledged it and the delivery is `AlreadyAcked`.
    /// 3. If `seq == applied_prefix + 1`, the delivery is the next message in
    ///    the stream and may run the reducer.
    /// 4. Otherwise, an earlier message is still missing, so report the expected
    ///    sequence and make the sender retry later.
    pub(super) fn check_idc_stream_seq(
        tx: &MutTxId,
        delivery: IdcMessageParams,
    ) -> Result<IdcSequenceState, IdcDeliveryFailure> {
        let IdcMessageParams {
            sender_identity,
            stream_id,
            seq,
        } = delivery;
        let applied_prefix = tx
            .inbound_idc_applied_prefix(sender_identity, stream_id)
            .map_err(DBError::from)?;

        // This sequence was already processed. Replay its result if retained;
        // otherwise it was acknowledged. Neither case executes the reducer again.
        if seq <= applied_prefix {
            let state = match tx
                .inbound_idc_outcome(sender_identity, stream_id, seq)
                .map_err(DBError::from)?
            {
                Some(row) => IdcSequenceState::Replayed(row),
                None => IdcSequenceState::AlreadyAcked,
            };
            return Ok(state);
        }

        // Only the next sequence may execute; later deliveries must wait for
        // the missing messages to be processed first.
        let expected = applied_prefix + 1;
        if seq == expected {
            return Ok(IdcSequenceState::Ready);
        }
        Err(IdcDeliveryFailure::OutOfOrder { expected, actual: seq })
    }

    /// Keep the checking transaction open for a new delivery, or roll it back and
    /// return the existing outcome. Delivery failures also roll back the transaction.
    pub(super) fn check_idc_delivery(
        db: &RelationalDB,
        tx: MutTxId,
        delivery: IdcMessageParams,
    ) -> Result<ControlFlow<IdcReducerCallOutcome, MutTxId>, IdcDeliveryFailure> {
        let (tx, state) = db.with_auto_rollback(tx, |tx| Self::check_idc_stream_seq(tx, delivery))?;
        let outcome = match state {
            IdcSequenceState::Ready => return Ok(ControlFlow::Continue(tx)),
            IdcSequenceState::Replayed(row) => {
                let tx_offset = ModuleSubscriptions::rollback_mut_tx(db, tx);
                IdcReducerCallOutcome::Replayed(IdcStoredReducerOutcome {
                    result_status: row.result_status,
                    result_payload: row.result_payload,
                    tx_offset,
                })
            }
            IdcSequenceState::AlreadyAcked => {
                ModuleSubscriptions::rollback_mut_tx(db, tx);
                IdcReducerCallOutcome::AlreadyAcked
            }
        };
        Ok(ControlFlow::Break(outcome))
    }

    async fn call_idc_reducer_with_params(
        &self,
        msg: IdcMessageParams,
        reducer_name: &ReducerName,
        params: CallReducerParams,
    ) -> Result<IdcReducerCallOutcome, IdcDeliveryFailure> {
        let IdcMessageParams {
            sender_identity,
            stream_id,
            seq,
            ..
        } = msg;

        let on_success: ReducerSuccessAction = Box::new(move |tx, reducer_return_value| {
            tx.record_inbound_idc_outcome(
                sender_identity,
                stream_id,
                seq,
                StInboundMsgResultStatus::Ok,
                reducer_return_value.clone().unwrap_or_default(),
            )?;
            Ok(())
        });

        self.guard_closed()?;
        let timer_guard = self.start_call_timer(reducer_name);
        match &*self.inner {
            ModuleHostInner::Wasm(host) => {
                let executor = host.executor.clone();
                executor
                    .run_sync_job(move |state| {
                        state.with_instance(move |inst| {
                            drop(timer_guard);
                            inst.call_idc_reducer(params, msg, on_success)
                        })
                    })
                    .await
            }
            ModuleHostInner::Js(host) => {
                drop(timer_guard);
                host.main_instance
                    .with_instance(|inst| async move { inst.call_idc_reducer(params, msg, on_success).await })
                    .await
            }
        }
    }

    /// Record a validation failure or a reducer failure after its transaction rolled back.
    ///
    /// Opens a new transaction and checks the stream before writing. Only the next
    /// unapplied sequence can be recorded. The check and write share a transaction,
    /// so another request cannot record an outcome between them.
    ///
    /// If another request already processed this message, returns its stored outcome
    /// as [`IdcReducerCallOutcome::Replayed`], or [`IdcReducerCallOutcome::AlreadyAcked`]
    /// if the sender acknowledged it and the outcome was removed. Neither case writes
    /// a new failure. An out-of-order sequence returns [`IdcDeliveryFailure::OutOfOrder`]
    /// without recording anything.
    ///
    /// For both newly recorded and replayed outcomes, the caller must wait for the
    /// returned transaction offset to become durable before replying.
    pub(super) fn record_idc_terminal_error(
        stdb: &RelationalDB,
        delivery: IdcMessageParams,
        status: StInboundMsgResultStatus,
        payload: Bytes,
    ) -> Result<IdcReducerCallOutcome, IdcDeliveryFailure> {
        let IdcMessageParams {
            sender_identity,
            stream_id,
            seq,
            ..
        } = delivery;

        let tx = stdb.begin_mut_tx(IsolationLevel::Serializable, Workload::Idc);

        let tx = match Self::check_idc_delivery(stdb, tx, delivery)? {
            ControlFlow::Continue(tx) => tx,
            ControlFlow::Break(outcome) => return Ok(outcome),
        };

        // The checking transaction stays open, so no other request can record this sequence.
        let (tx, ()) = stdb
            .with_auto_rollback(tx, |tx| {
                tx.record_inbound_idc_outcome(sender_identity, stream_id, seq, status, payload.clone())
            })
            .inspect_err(|error| {
                log::error!(
                    "Unexpected failure recording IDC outcome after sequence check: database_identity={} sender_identity={} stream_id={stream_id} sequence={seq}: {error:#}",
                    stdb.database_identity().to_hex(),
                    sender_identity.to_hex(),
                );
            })
            .map_err(DBError::from)?;

        let (tx_offset, tx_data, tx_metrics, reducer) = stdb
            .commit_tx(tx)?
            .ok_or_else(|| IdcDeliveryFailure::Internal("IDC transaction was not committed".into()))?;
        stdb.report_mut_tx_metrics(reducer, tx_metrics, Some(tx_data));

        let outcome = if status == StInboundMsgResultStatus::BudgetExceeded {
            ReducerOutcome::BudgetExceeded
        } else {
            let message = String::from_utf8_lossy(&payload).into_owned().into_boxed_str();
            ReducerOutcome::Failed(Box::new(message))
        };
        let result = ReducerCallResult {
            outcome,
            execution_budget_used: FunctionBudget::ZERO,
            execution_duration: Duration::ZERO,
        };
        Ok(IdcReducerCallOutcome::Recorded(ReducerCallResultWithTxOffset {
            result,
            tx_offset: from_tx_offset(tx_offset),
        }))
    }

    fn log_reducer_submit_error(&self, reducer_name: &str, err: &ReducerCallError) {
        let log_message = match err {
            ReducerCallError::NoSuchReducer => Some(no_such_function_log_message("reducer", reducer_name)),
            ReducerCallError::Args(_) => Some(args_error_log_message("reducer", reducer_name)),
            _ => None,
        };

        if let Some(log_message) = log_message {
            self.inject_logs(LogLevel::Error, reducer_name, &log_message)
        }
    }

    async fn with_reducer_call<R>(
        &self,
        caller_identity: Identity,
        caller_connection_id: Option<ConnectionId>,
        client: Option<Arc<ClientConnectionSender>>,
        request_id: Option<RequestId>,
        timer: Option<Instant>,
        reducer_name: &str,
        args: FunctionArgs,
        f: impl AsyncFnOnce(PreparedReducerCall) -> Result<R, ReducerCallError>,
    ) -> Result<R, ReducerCallError> {
        let res = async {
            let (reducer_def, params) = self.reducer_call_params(
                caller_identity,
                caller_connection_id,
                client,
                request_id,
                timer,
                reducer_name,
                args,
            )?;
            f(PreparedReducerCall {
                name: reducer_def.name.clone(),
                params,
            })
            .await
        }
        .await;

        if let Err(err) = &res {
            self.log_reducer_submit_error(reducer_name, err);
        }

        res
    }

    /// Whether the module defines an `#[reducer(allow_file_upload)]` lifecycle reducer.
    /// Without one, it accepts no uploads.
    pub fn accepts_file_uploads(&self) -> bool {
        self.info
            .module_def
            .lifecycle_reducer(Lifecycle::AllowFileUpload)
            .is_some()
    }

    /// Deletes a file if the module's `#[reducer(allow_file_delete)]` lifecycle reducer agrees.
    /// See [`call_allow_file_delete`].
    pub async fn call_allow_file_delete(
        &self,
        caller_identity: Identity,
        caller_connection_id: ConnectionId,
        file_ref: FileRef,
    ) -> Result<FileDeleteOutcome, ReducerCallError> {
        call_instance!(
            self,
            "call_allow_file_delete",
            (caller_identity, caller_connection_id, file_ref),
            |(a, b, c), inst| inst.call_allow_file_delete(a, b, c),
            |(a, b, c), inst| inst.call_allow_file_delete(a, b, c).await,
        )
        .map_err(ReducerCallError::from)?
    }

    /// Asks the module's `#[reducer(allow_file_upload)]` lifecycle reducer whether to accept an upload.
    ///
    /// Returns `Ok(None)` if the module defines none, which means uploads are disabled.
    /// Clients can't call it themselves, as with any lifecycle reducer.
    /// The reducer runs like any other, so its writes commit even if the upload later fails.
    /// The uploader must be connected as `caller_connection_id`, as for a reducer called over HTTP,
    /// so that the reducer can read its JWT.
    pub async fn call_allow_file_upload(
        &self,
        caller_identity: Identity,
        caller_connection_id: ConnectionId,
        request: &spacetimedb_lib::UploadRequest,
    ) -> Result<Option<ReducerCallResult>, ReducerCallError> {
        let module_def = &self.info.module_def;
        // Only the root module may declare lifecycle reducers.
        let Some((reducer_id, reducer_def)) = module_def.lifecycle_reducer(Lifecycle::AllowFileUpload) else {
            return Ok(None);
        };
        let owning_def = module_def;
        let args = spacetimedb_lib::bsatn::to_vec(request).expect("an upload request always serializes");
        let params = Self::call_reducer_params(
            owning_def,
            caller_identity,
            Some(caller_connection_id),
            None,
            None,
            None,
            reducer_id,
            reducer_def,
            FunctionArgs::Bsatn(args.into()),
        )?;
        self.call_reducer_with_params(&reducer_def.name, params).await.map(Some)
    }

    pub async fn call_reducer(
        &self,
        caller_identity: Identity,
        caller_connection_id: Option<ConnectionId>,
        client: Option<Arc<ClientConnectionSender>>,
        request_id: Option<RequestId>,
        timer: Option<Instant>,
        reducer_name: &str,
        args: FunctionArgs,
    ) -> Result<ReducerCallResult, ReducerCallError> {
        self.with_reducer_call(
            caller_identity,
            caller_connection_id,
            client,
            request_id,
            timer,
            reducer_name,
            args,
            async |call| self.call_reducer_with_params(&call.name, call.params).await,
        )
        .await
    }

    /// Like [`Self::call_reducer`], but also returns the offset of the reducer's transaction,
    /// so that the caller can wait for it to become durable.
    pub async fn call_reducer_with_offset(
        &self,
        caller_identity: Identity,
        caller_connection_id: Option<ConnectionId>,
        client: Option<Arc<ClientConnectionSender>>,
        request_id: Option<RequestId>,
        timer: Option<Instant>,
        reducer_name: &str,
        args: FunctionArgs,
    ) -> Result<ReducerCallResultWithTxOffset, ReducerCallError> {
        self.with_reducer_call(
            caller_identity,
            caller_connection_id,
            client,
            request_id,
            timer,
            reducer_name,
            args,
            async |call| self.call_reducer_with_params_and_offset(&call.name, call.params).await,
        )
        .await
    }

    /// Remove acknowledged outcomes in a separate transaction so a reducer rollback
    /// does not undo cleanup.
    fn trim_idc_outcomes(
        &self,
        sender_identity: Identity,
        stream_id: u64,
        ack_prefix: u64,
    ) -> Result<(), IdcDeliveryFailure> {
        if ack_prefix == 0 {
            return Ok(());
        }
        let db = self.relational_db();
        let tx = db.begin_mut_tx(IsolationLevel::Serializable, Workload::Idc);
        let (tx, ()) = db
            .with_auto_rollback(tx, |tx| {
                tx.trim_inbound_idc_outcomes(sender_identity, stream_id, ack_prefix)
            })
            .map_err(DBError::from)?;
        let (_, tx_data, tx_metrics, reducer) = db
            .commit_tx(tx)?
            .ok_or_else(|| IdcDeliveryFailure::Internal("IDC transaction was not committed".into()))?;
        db.report_mut_tx_metrics(reducer, tx_metrics, Some(tx_data));
        Ok(())
    }

    pub(super) async fn run_idc_callback_and_cleanup(
        &self,
        msg: super::idc_actor::DeliveredMessage,
    ) -> anyhow::Result<()> {
        call_instance!(
            self,
            "IDC result",
            msg,
            |msg, inst| inst.run_idc_callback_and_cleanup(msg),
            |msg, inst| inst.run_idc_callback_and_cleanup(msg).await,
        )?
    }

    /// Processes an ordered IDC message and returns its recorded outcome.
    ///
    /// New messages are checked against the current module before running the reducer.
    /// Successful changes and their outcome commit together. If validation or the
    /// reducer fails, the error is recorded separately, with any reducer changes rolled back.
    ///
    /// Both success and recorded failure return [`IdcReducerCallOutcome::Recorded`].
    /// Retries return [`IdcReducerCallOutcome::Replayed`] without running the reducer
    /// again. Once the sender acknowledges the outcome and it is removed, later
    /// retries return [`IdcReducerCallOutcome::AlreadyAcked`].
    ///
    /// # Errors
    ///
    /// Returns [`IdcDeliveryFailure`] if delivery cannot finish, including when an
    /// outcome cannot be recorded. The sender should retry the same message.
    ///
    /// # Caller Requirements
    ///
    /// The caller handles authentication and the connection lifecycle. Overlapping
    /// retries are safe. A delivery that arrives before earlier messages in its stream
    /// waits up to [`IDC_HOLD_TIMEOUT`] for them, then returns
    /// [`IdcDeliveryFailure::OutOfOrder`]. Before replying, the caller must wait for
    /// the returned transaction offset to become durable, including for replays.
    pub async fn call_idc_reducer(
        &self,
        caller_identity: Identity,
        caller_connection_id: ConnectionId,
        reducer_name: &str,
        args: FunctionArgs,
        stream_id: u64,
        seq: u64,
        ack_prefix: u64,
        expected_signature_hash: Hash,
    ) -> Result<IdcReducerCallOutcome, IdcDeliveryFailure> {
        let deadline = tokio::time::Instant::now() + IDC_HOLD_TIMEOUT;
        loop {
            // Register before trying so an outcome recorded in between still wakes us.
            let recorded = self.info.idc_outcome_recorded.notified();
            tokio::pin!(recorded);
            recorded.as_mut().enable();
            let result = self
                .try_call_idc_reducer(
                    caller_identity,
                    caller_connection_id,
                    reducer_name,
                    args.clone(),
                    stream_id,
                    seq,
                    ack_prefix,
                    expected_signature_hash,
                )
                .await;
            match result {
                // Try again after the next recorded outcome, which may be the one this delivery needs.
                Err(IdcDeliveryFailure::OutOfOrder { .. })
                    if tokio::time::timeout_at(deadline, recorded).await.is_ok() => {}
                Ok(IdcReducerCallOutcome::Recorded(_)) => {
                    self.info.idc_outcome_recorded.notify_waiters();
                    return result;
                }
                _ => return result,
            }
        }
    }

    /// Process the delivery once. See [`Self::call_idc_reducer`].
    async fn try_call_idc_reducer(
        &self,
        caller_identity: Identity,
        caller_connection_id: ConnectionId,
        reducer_name: &str,
        args: FunctionArgs,
        stream_id: u64,
        seq: u64,
        ack_prefix: u64,
        expected_signature_hash: Hash,
    ) -> Result<IdcReducerCallOutcome, IdcDeliveryFailure> {
        self.trim_idc_outcomes(caller_identity, stream_id, ack_prefix)?;
        let msg = IdcMessageParams {
            sender_identity: caller_identity,
            stream_id,
            seq,
        };

        let reducer_params = self.call_idc_reducer_param(
            caller_identity,
            caller_connection_id,
            reducer_name,
            args,
            expected_signature_hash,
        );

        let (reducer_def, params) = match reducer_params {
            Ok(params) => params,
            Err(err) => {
                // Only a recorded failure becomes a terminal response. If this
                // write fails, return a delivery failure so the sender retries.
                return Self::record_idc_terminal_error(
                    self.relational_db(),
                    msg,
                    StInboundMsgResultStatus::Err,
                    Bytes::from(err.to_string()),
                );
            }
        };
        self.call_idc_reducer_with_params(msg, &reducer_def.name, params).await
    }

    pub async fn enqueue_reducer(
        &self,
        caller_identity: Identity,
        caller_connection_id: Option<ConnectionId>,
        client: Option<Arc<ClientConnectionSender>>,
        request_id: Option<RequestId>,
        timer: Option<Instant>,
        reducer_name: &str,
        args: FunctionArgs,
    ) -> Result<(), ReducerCallError> {
        self.with_reducer_call(
            caller_identity,
            caller_connection_id,
            client,
            request_id,
            timer,
            reducer_name,
            args,
            async |call| {
                let reducer_label = call.name;
                self.enqueue_main_operation(
                    "websocket reducer operation",
                    reducer_name,
                    call.params,
                    |params, inst, on_panic| async move { inst.enqueue_reducer(params, on_panic).await },
                    move |params, wasm_host, on_panic, timer_guard| {
                        wasm_host.enqueue_with_main_instance(
                            &reducer_label,
                            on_panic,
                            timer_guard,
                            params,
                            move |params, inst| {
                                let _ = inst.call_reducer(params);
                            },
                        );
                        Ok(())
                    },
                )
                .await
                .map_err(Into::into)
            },
        )
        .await
    }

    call_view_command_method! {
        pub async fn call_view_add_single_subscription(
            &self,
            sender: Arc<ClientConnectionSender>,
            auth: AuthCtx,
            request: ws_v1::SubscribeSingle,
            timer: Instant,
        ) -> "call_view_add_single_subscription" => AddSingleSubscription {
            sender,
            auth,
            request,
            _timer: timer,
        }
    }

    call_view_command_method! {
        pub async fn call_view_add_v2_subscription(
            &self,
            sender: Arc<ClientConnectionSender>,
            auth: AuthCtx,
            request: ws_v2::Subscribe,
            timer: Instant,
        ) -> "call_view_add_multi_subscription" => AddSubscriptionV2 {
            sender,
            auth,
            request,
            _timer: timer,
        }
    }

    call_view_command_method! {
        pub async fn call_view_add_batch_subscription(
            &self,
            sender: Arc<ClientConnectionSender>,
            auth: AuthCtx,
            request: ws_v2::SubscribeBatch,
            timer: Instant,
        ) -> "call_view_add_batch_subscription" => AddBatchSubscription {
            sender,
            auth,
            request,
            _timer: timer,
        }
    }

    call_view_command_method! {
        pub async fn call_view_remove_single_subscription(
            &self,
            sender: Arc<ClientConnectionSender>,
            auth: AuthCtx,
            request: ws_v1::Unsubscribe,
            timer: Instant,
        ) -> "call_view_remove_single_subscription" => RemoveSingleSubscription {
            sender,
            auth,
            request,
            timer,
        }
    }

    call_view_command_method! {
        pub async fn call_view_remove_v2_subscription(
            &self,
            sender: Arc<ClientConnectionSender>,
            auth: AuthCtx,
            request: ws_v2::Unsubscribe,
            timer: Instant,
        ) -> "call_view_remove_v2_subscription" => RemoveSubscriptionV2 {
            sender,
            auth,
            request,
            timer,
        }
    }

    call_view_command_method! {
        pub async fn call_view_remove_multi_subscription(
            &self,
            sender: Arc<ClientConnectionSender>,
            auth: AuthCtx,
            request: ws_v1::UnsubscribeMulti,
            timer: Instant,
        ) -> "call_view_remove_multi_subscription" => RemoveMultiSubscription {
            sender,
            auth,
            request,
            timer,
        }
    }

    call_view_command_method! {
        pub async fn call_view_add_multi_subscription(
            &self,
            sender: Arc<ClientConnectionSender>,
            auth: AuthCtx,
            request: ws_v1::SubscribeMulti,
            timer: Instant,
        ) -> "call_view_add_multi_subscription" => AddMultiSubscription {
            sender,
            auth,
            request,
            _timer: timer,
        }
    }

    call_view_command_method! {
        pub async fn call_view_add_legacy_subscription(
            &self,
            sender: Arc<ClientConnectionSender>,
            auth: AuthCtx,
            subscribe: ws_v1::Subscribe,
            timer: Instant,
        ) -> "call_view_add_legacy_subscription" => AddLegacySubscription {
            sender,
            auth,
            subscribe,
            _timer: timer,
        }
    }

    pub async fn call_sql(
        &self,
        db: Arc<RelationalDB>,
        sql_text: String,
        auth: AuthCtx,
        subs: Option<ModuleSubscriptions>,
        head: &mut Vec<(RawIdentifier, AlgebraicType)>,
    ) -> Result<SqlResult, DBError> {
        let cmd = SqlCommand {
            db,
            sql_text,
            auth,
            subs,
        };

        let res = self.call_sql_command(cmd).await?;

        *head = res.head;
        res.result
    }

    pub async fn call_procedure(
        &self,
        caller_identity: Identity,
        caller_connection_id: Option<ConnectionId>,
        timer: Option<Instant>,
        procedure_name: &str,
        args: FunctionArgs,
        confirmed_reads: bool,
    ) -> CallProcedureReturn {
        let res = async {
            let call = self.prepare_procedure_call(
                caller_identity,
                caller_connection_id,
                timer,
                procedure_name,
                args,
                confirmed_reads,
            )?;
            self.call_procedure_with_params(&call.name, call.params)
                .await
                .map_err(Into::into)
        }
        .await;

        let ret = res.unwrap_or_else(Self::procedure_error_return);

        self.log_procedure_validation_result(procedure_name, &ret);

        ret
    }

    pub(crate) async fn enqueue_procedure(
        &self,
        caller_identity: Identity,
        caller_connection_id: Option<ConnectionId>,
        timer: Option<Instant>,
        procedure_name: &str,
        args: FunctionArgs,
        target: ProcedureResultTarget,
    ) -> Result<(), BroadcastError> {
        let PreparedProcedureCall { name, params } = match self.prepare_procedure_call(
            caller_identity,
            caller_connection_id,
            timer,
            procedure_name,
            args,
            target.sender.config.confirmed_reads,
        ) {
            Ok(value) => value,
            Err(err) => {
                return self.send_procedure_error(procedure_name, timer, target, err);
            }
        };
        let procedure_name = name;

        let guard_procedure_name = procedure_name.clone();
        scopeguard::defer_on_unwind!({
            log::error!("websocket procedure operation {guard_procedure_name} panicked");
            (self.on_panic)();
        });

        if let Err(err) = self.guard_closed() {
            return self.send_procedure_error(&procedure_name, timer, target, err.into());
        }

        match &*self.inner {
            ModuleHostInner::Js(host) => {
                let lease = host.procedure_instances.get_instance().await;
                let call = lease.instance.enqueue_procedure(params).await;
                let module = self.clone();
                tokio::spawn(async move {
                    match call.receive().await {
                        JsProcedureCallCompletion::Completed(ret) => {
                            if let Err(err) = module.log_and_send_procedure_result(&procedure_name, timer, target, ret)
                            {
                                log::warn!("failed to send procedure result: {err:#}");
                            }
                        }
                        JsProcedureCallCompletion::Panicked | JsProcedureCallCompletion::WorkerExited => {
                            log::error!("detached JS procedure worker failed before returning a result");
                            (module.on_panic)();
                        }
                    }
                    module.return_js_procedure_instance(lease);
                });
                Ok(())
            }
            ModuleHostInner::Wasm(wasm_host) => {
                let module = self.clone();
                let procedure_name_for_job = procedure_name.clone();
                let target_for_job = target.clone();
                let timer_guard = self.start_call_timer(&procedure_name);
                let on_panic = self.on_panic.clone();
                wasm_host
                    .enqueue_with_procedure_instance(
                        &procedure_name,
                        on_panic,
                        timer_guard,
                        params,
                        async move |params, inst| {
                            let ret = inst.call_procedure(params).await;
                            if let Err(err) = module.log_and_send_procedure_result(
                                &procedure_name_for_job,
                                timer,
                                target_for_job,
                                ret,
                            ) {
                                log::warn!("Procedure call failed: {err:#}");
                            }
                        },
                    )
                    .await;
                Ok(())
            }
        }
    }

    fn return_js_procedure_instance(&self, lease: ModuleInstanceLease<JsProcedureInstance>) {
        let ModuleHostInner::Js(host) = &*self.inner else {
            return;
        };
        host.procedure_instances.return_instance(lease);
    }

    fn procedure_error_return(err: ProcedureCallError) -> CallProcedureReturn {
        CallProcedureReturn {
            result: Err(err),
            tx_offset: None,
        }
    }

    fn send_procedure_error(
        &self,
        procedure_name: &str,
        timer: Option<Instant>,
        target: ProcedureResultTarget,
        err: ProcedureCallError,
    ) -> Result<(), BroadcastError> {
        self.log_and_send_procedure_result(procedure_name, timer, target, Self::procedure_error_return(err))
    }

    fn log_and_send_procedure_result(
        &self,
        procedure_name: &str,
        timer: Option<Instant>,
        target: ProcedureResultTarget,
        ret: CallProcedureReturn,
    ) -> Result<(), BroadcastError> {
        self.log_procedure_validation_result(procedure_name, &ret);
        self.send_procedure_result(procedure_name, timer, target, ret)
    }

    fn log_procedure_validation_result(&self, procedure_name: &str, ret: &CallProcedureReturn) {
        let log_message = match &ret.result {
            Err(ProcedureCallError::NoSuchProcedure) => Some(no_such_function_log_message("procedure", procedure_name)),
            Err(ProcedureCallError::Args(_)) => Some(args_error_log_message("procedure", procedure_name)),
            _ => None,
        };

        if let Some(log_message) = log_message {
            self.inject_logs(LogLevel::Error, procedure_name, &log_message)
        }
    }

    fn send_procedure_result(
        &self,
        procedure_name: &str,
        timer: Option<Instant>,
        target: ProcedureResultTarget,
        ret: CallProcedureReturn,
    ) -> Result<(), BroadcastError> {
        if let Some(timer) = timer {
            WORKER_METRICS
                .request_round_trip
                .with_label_values(&WorkloadType::Procedure, &self.info.database_identity, procedure_name)
                .observe(timer.elapsed().as_secs_f64());
        }

        let ProcedureResultTarget { sender, request_id } = target;
        let CallProcedureReturn { result, tx_offset } = ret;
        match sender.config.version {
            WsVersion::V1 => {
                let message = ProcedureResultMessage::from_result(&result, request_id);
                self.subscriptions().send_procedure_message(sender, message, tx_offset)
            }
            WsVersion::V2 | WsVersion::V3 => {
                let (status, timestamp, execution_duration) = match result {
                    Ok(ProcedureCallResult {
                        return_val,
                        execution_duration,
                        start_timestamp,
                    }) => (
                        ws_v2::ProcedureStatus::Returned(
                            bsatn::to_vec(&return_val)
                                .expect("Procedure return value failed to serialize to BSATN")
                                .into(),
                        ),
                        start_timestamp,
                        TimeDuration::from(execution_duration),
                    ),
                    Err(err) => (
                        ws_v2::ProcedureStatus::InternalError(err.to_string().into()),
                        Timestamp::UNIX_EPOCH,
                        TimeDuration::ZERO,
                    ),
                };

                let message = ws_v2::ProcedureResult {
                    status,
                    timestamp,
                    total_host_execution_duration: execution_duration,
                    request_id,
                };

                self.subscriptions()
                    .send_procedure_message_v2(sender, message, tx_offset)
            }
        }
    }

    fn prepare_procedure_call(
        &self,
        caller_identity: Identity,
        caller_connection_id: Option<ConnectionId>,
        timer: Option<Instant>,
        procedure_name: &str,
        args: FunctionArgs,
        confirmed_reads: bool,
    ) -> Result<PreparedProcedureCall, ProcedureCallError> {
        let (procedure_def, mut params) =
            self.procedure_call_params(caller_identity, caller_connection_id, timer, procedure_name, args)?;
        params.confirmed_reads = confirmed_reads;
        Ok(PreparedProcedureCall {
            name: procedure_def.name.to_string(),
            params,
        })
    }

    fn procedure_call_params<'a>(
        &'a self,
        caller_identity: Identity,
        caller_connection_id: Option<ConnectionId>,
        timer: Option<Instant>,
        procedure_name: &str,
        args: FunctionArgs,
    ) -> Result<(&'a ProcedureDef, CallProcedureParams), ProcedureCallError> {
        let (procedure_id, procedure_def, owning_def) = self
            .info
            .module_def
            .procedure_by_name_with_module(procedure_name)
            .ok_or(ProcedureCallError::NoSuchProcedure)?;

        if procedure_def.visibility.is_private() && !self.may_call_private(caller_identity) {
            return Err(ProcedureCallError::NoSuchProcedure);
        }

        let args = args
            .into_tuple_for_def(owning_def, procedure_def)
            .map_err(InvalidProcedureArguments)?;
        let caller_connection_id = caller_connection_id.unwrap_or(ConnectionId::ZERO);

        Ok((
            procedure_def,
            CallProcedureParams {
                timestamp: Timestamp::now(),
                caller_identity,
                caller_connection_id,
                timer,
                procedure_id,
                args,
                confirmed_reads: true,
            },
        ))
    }

    /// Whether `caller_identity` may call private functions: the database itself, as its
    /// container presents it, or its owner.
    //TODO(shub) #4195: Also allow for collaborators along with owner
    fn may_call_private(&self, caller_identity: Identity) -> bool {
        caller_identity == self.info.database_identity || self.is_database_owner(caller_identity)
    }

    fn is_database_owner(&self, caller_identity: Identity) -> bool {
        self.info.owner_identity == caller_identity
    }

    pub async fn call_procedure_with_params(
        &self,
        name: &str,
        params: CallProcedureParams,
    ) -> Result<CallProcedureReturn, NoSuchModule> {
        call_pooled_instance!(
            self,
            name,
            params,
            |params, inst| inst.call_procedure(params).await,
            |params, inst| inst.call_procedure(params).await,
        )
    }

    pub async fn call_http_handler(
        &self,
        caller_auth: ConnectionAuthCtx,
        handler_id: HttpHandlerId,
        request: HttpRequest,
        request_body: Bytes,
    ) -> Result<(HttpResponse, Bytes), HttpHandlerCallError> {
        if self.info.module_def.get_http_handler_by_id(handler_id).is_none() {
            return Err(HttpHandlerCallError::NoSuchHandler);
        }

        let params = CallHttpHandlerParams {
            timestamp: Timestamp::now(),
            caller_auth,
            handler_id,
            request,
            request_body,
        };

        call_pooled_instance!(
            self,
            "http handler",
            params,
            |params, inst| inst.call_http_handler(params).await,
            |params, inst| inst.call_http_handler(params).await,
        )?
    }

    pub(super) async fn call_scheduled_reducer(
        &self,
        params: ScheduledFunctionParams,
    ) -> Result<CallScheduledFunctionResult, CallScheduledFunctionError> {
        call_instance!(
            self,
            "scheduled reducer",
            params,
            |params, inst| inst.call_scheduled_reducer(params),
            |params, inst| inst.call_scheduled_reducer(params).await,
        )
        .map_err(Into::into)
    }

    pub(super) async fn call_scheduled_procedure(
        &self,
        params: ScheduledFunctionParams,
    ) -> Result<CallScheduledFunctionResult, CallScheduledFunctionError> {
        call_pooled_instance!(
            self,
            "scheduled procedure",
            params,
            |params, inst| inst.call_scheduled_procedure(params).await,
            |params, inst| inst.call_scheduled_procedure(params).await,
        )
        .map_err(Into::into)
    }

    /// Materializes the views return by the `view_collector`, if not already materialized,
    /// and updates view lifecycle state accordingly.
    ///
    /// Passing [`Workload::Sql`] will update the instance's last-used timestamp.
    /// Passing [`Workload::Subscribe`] will also increment the subscriber's refcount.
    pub fn materialize_views<I: WasmInstance>(
        mut tx: MutTxId,
        instance: &mut RefInstance<'_, I>,
        view_collector: &impl CollectViews,
        caller: Identity,
        workload: Workload,
    ) -> Result<(MutTxId, bool), ViewCallError> {
        let mut view_calls = HashSet::new();
        view_collector.collect_views(&mut view_calls);
        for ViewCall { view_id, args } in view_calls {
            let st_view_row = tx.lookup_st_view(view_id)?;
            let view_name: NamespacedIdentifier = st_view_row.view_name.into();
            let view_id = st_view_row.view_id;
            let table_id = st_view_row.table_id.ok_or(ViewCallError::TableDoesNotExist(view_id))?;
            let is_anonymous = st_view_row.is_anonymous;
            let args = ViewInstanceArgs::for_schema(is_anonymous, caller, args);
            let view_call = ViewCallInfo::from_args(view_id, &args);
            let sender = args.sender();
            let is_materialized = tx.is_view_materialized(&view_call)?;
            if !is_materialized {
                let (res, trapped) = Self::call_view(
                    instance,
                    tx,
                    &view_name,
                    view_id,
                    table_id,
                    FunctionArgs::from_view_args(args.args()),
                    view_call.clone(),
                    caller,
                    sender,
                )?;
                if trapped {
                    return Ok((res.tx, true));
                }
                tx = res.into_materialized_tx(instance.instance.replica_ctx().relational_db())?;
            }
            // If this is a sql call, we only update this view's "last called" timestamp
            if let Workload::Sql = workload {
                tx.update_view_timestamp(view_call.clone(), args.clone())?;
            }
            // If this is a subscribe call, we also increment this view's subscriber count
            if let Workload::Subscribe = workload {
                tx.subscribe_view(view_call, args, caller)?;
            }
        }
        Ok((tx, false))
    }

    /// Refreshes every view made stale by `tx`.
    ///
    /// The returned transaction contains both the original writes and any backing-table
    /// updates produced by re-materializing the affected views.
    /// This returns the number of views that were evaluated, and whether any of them trapped.
    pub fn call_views_with_tx<I: WasmInstance>(
        tx: MutTxId,
        instance: &mut RefInstance<'_, I>,
        caller: Identity,
    ) -> (ViewCallResult, u32, bool) {
        Self::call_views_with_tx_at(tx, instance, caller, Timestamp::now())
    }

    /// Refreshes every view made stale by `tx`.
    ///
    /// This is the shared host-side path for finishing a transaction after writes have
    /// invalidated one or more materialized views.
    pub fn call_views_with_tx_at<I: WasmInstance>(
        tx: MutTxId,
        instance: &mut RefInstance<'_, I>,
        caller: Identity,
        timestamp: Timestamp,
    ) -> (ViewCallResult, u32, bool) {
        let mut tx = tx;
        let module_def = &instance.common.info().module_def;
        let mut outcome = ViewOutcome::Success;
        let mut energy_used = FunctionBudget::ZERO;
        let mut total_duration = Duration::ZERO;
        let mut call_duration = Duration::ZERO;
        let mut abi_duration = Duration::ZERO;
        let mut trapped = false;
        let mut num_views_evaluated = 0;
        let views_for_refresh = match tx.views_for_refresh() {
            Ok(views) => views.cloned().collect::<Vec<_>>(),
            Err(error) => {
                outcome = ViewOutcome::Failed(format!("failed to find views for refresh: {error}"));
                Vec::new()
            }
        };
        for view_call in views_for_refresh {
            let resolved = match resolve_view_for_refresh(&tx, module_def, &view_call) {
                Ok(resolved) => resolved,
                Err(err) => {
                    outcome = ViewOutcome::Failed(format!("failed to resolve view: {err}"));
                    break;
                }
            };
            let instance_args = match tx.view_instance_args(&view_call) {
                Some(args) => args,
                None => {
                    outcome = ViewOutcome::Failed(format!(
                        "failed to look up materialized view args for view {}",
                        view_call.view_id
                    ));
                    break;
                }
            };
            let ResolvedViewForRefresh {
                view_id,
                table_id,
                view_def,
                view_name,
                global_fn_ptr,
                owning_def,
            } = resolved;
            let sender = instance_args.sender();
            let args = match FunctionArgs::from_view_args(instance_args.args()).into_tuple_for_def(owning_def, view_def)
            {
                Ok(args) => args,
                Err(err) => {
                    outcome = ViewOutcome::Failed(format!("failed to build view args: {err}"));
                    break;
                }
            };

            let (result, trap) = Self::call_view_inner(
                instance,
                tx,
                &view_name,
                view_id,
                table_id,
                global_fn_ptr,
                caller,
                sender,
                args,
                view_call,
                view_def.product_type_ref,
                timestamp,
                Arc::new(owning_def.typespace().clone()),
            );
            num_views_evaluated += 1;

            // Increment execution stats
            tx = result.tx;
            outcome = result.outcome;
            energy_used += result.execution_budget_used;
            total_duration += result.total_duration;
            abi_duration += result.abi_duration;
            call_duration += result.call_duration;
            trapped |= trap;

            // Terminate early if execution failed
            if !matches!(outcome, ViewOutcome::Success) || trapped {
                break;
            }
        }
        (
            ViewCallResult {
                outcome,
                tx,
                execution_budget_used: energy_used,
                total_duration,
                abi_duration,
                call_duration,
            },
            num_views_evaluated,
            trapped,
        )
    }

    fn call_view<I: WasmInstance>(
        instance: &mut RefInstance<'_, I>,
        tx: MutTxId,
        view_name: &NamespacedIdentifier,
        view_id: ViewId,
        table_id: TableId,
        args: FunctionArgs,
        view_call: ViewCallInfo,
        caller: Identity,
        sender: Option<Identity>,
    ) -> Result<(ViewCallResult, bool), ViewCallError> {
        Self::call_view_at(
            instance,
            tx,
            view_name,
            view_id,
            table_id,
            args,
            view_call,
            caller,
            sender,
            Timestamp::now(),
        )
    }

    fn call_view_at<I: WasmInstance>(
        instance: &mut RefInstance<'_, I>,
        tx: MutTxId,
        view_name: &NamespacedIdentifier,
        view_id: ViewId,
        table_id: TableId,
        args: FunctionArgs,
        view_call: ViewCallInfo,
        caller: Identity,
        sender: Option<Identity>,
        timestamp: Timestamp,
    ) -> Result<(ViewCallResult, bool), ViewCallError> {
        let module_def = &instance.common.info().module_def;
        let (global_fn_ptr, view_def, owning_def) = module_def
            .view_by_name_with_global_fn_ptr(view_name)
            .ok_or(ViewCallError::NoSuchView)?;
        let row_type = view_def.product_type_ref;
        let args = args
            .into_tuple_for_def(owning_def, view_def)
            .map_err(InvalidViewArguments)?;

        Ok(Self::call_view_inner(
            instance,
            tx,
            view_name,
            view_id,
            table_id,
            global_fn_ptr,
            caller,
            sender,
            args,
            view_call,
            row_type,
            timestamp,
            Arc::new(owning_def.typespace().clone()),
        ))
    }

    fn call_view_inner<I: WasmInstance>(
        instance: &mut RefInstance<'_, I>,
        tx: MutTxId,
        name: &NamespacedIdentifier,
        view_id: ViewId,
        table_id: TableId,
        fn_ptr: ViewFnPtr,
        caller: Identity,
        sender: Option<Identity>,
        args: ArgsTuple,
        view_call: ViewCallInfo,
        row_type: AlgebraicTypeRef,
        timestamp: Timestamp,
        view_typespace: Arc<Typespace>,
    ) -> (ViewCallResult, bool) {
        let view_name = name.clone();
        let params = CallViewParams {
            timestamp,
            view_name,
            view_id,
            table_id,
            fn_ptr,
            caller,
            sender,
            args,
            view_call,
            row_type,
            view_typespace,
        };

        instance.common.call_view_with_tx(tx, params, instance.instance)
    }

    pub async fn init_database(&self, program: Program) -> Result<InitDatabaseResult, InitDatabaseError> {
        self.init_database_with_environment(program, Default::default()).await
    }

    pub async fn init_database_with_environment(
        &self,
        program: Program,
        environment: std::collections::BTreeMap<String, String>,
    ) -> Result<InitDatabaseResult, InitDatabaseError> {
        call_instance!(
            self,
            "<init_database>",
            (program, environment),
            |(program, environment), inst| inst.init_database(program, environment),
            |(program, environment), inst| inst.init_database(program, environment).await,
        )?
        .map_err(InitDatabaseError::Other)
    }

    pub async fn update_database(
        &self,
        program: Program,
        old_module_info: Arc<ModuleInfo>,
        policy: MigrationPolicy,
    ) -> Result<UpdateDatabaseResult, anyhow::Error> {
        self.update_database_with_environment(program, old_module_info, policy, Default::default())
            .await
    }

    pub async fn update_database_with_environment(
        &self,
        program: Program,
        old_module_info: Arc<ModuleInfo>,
        policy: MigrationPolicy,
        environment: std::collections::BTreeMap<String, String>,
    ) -> Result<UpdateDatabaseResult, anyhow::Error> {
        call_instance!(
            self,
            "<update_database>",
            (program, old_module_info, policy, environment),
            |(a, b, c, d), inst| inst.update_database(a, b, c, d),
            |(a, b, c, d), inst| inst.update_database(a, b, c, d).await,
        )?
    }

    pub async fn update_environment(
        &self,
        environment: std::collections::BTreeMap<String, String>,
    ) -> Result<UpdateEnvironmentResult, anyhow::Error> {
        call_instance!(
            self,
            "<update_environment>",
            environment,
            |environment, inst| inst.update_environment(environment),
            |environment, inst| inst.update_environment(environment).await,
        )?
    }

    /// Commits the `st_file` row of a file `uploader` uploaded, and its idempotency record if it has one,
    /// re-evaluating the views that read files.
    pub async fn insert_uploaded_file(
        &self,
        row: spacetimedb_datastore::system_tables::StFileRow,
        upload: Option<spacetimedb_datastore::system_tables::StUploadRow>,
        uploader: Identity,
    ) -> Result<UploadedFileRecorded, anyhow::Error> {
        call_instance!(
            self,
            "<insert_uploaded_file>",
            (row, upload, uploader),
            |(row, upload, uploader), inst| inst.insert_uploaded_file(row, upload, uploader),
            |(row, upload, uploader), inst| inst.insert_uploaded_file(row, upload, uploader).await,
        )?
    }

    pub async fn exit(&self) {
        // As in `Self::marked_closed`, `Relaxed` is sufficient because we're not synchronizing any external state.
        self.closed.store(true, std::sync::atomic::Ordering::Relaxed);
        self.scheduler().close();
        self.idc_sender().close();
        self.exited().await;
    }

    pub async fn exited(&self) {
        let idc_sender = self.idc_sender();
        tokio::join!(self.scheduler().closed(), idc_sender.closed());
    }

    pub fn inject_logs(&self, log_level: LogLevel, function_name: &str, message: &str) {
        self.replica_ctx().logger.write(
            log_level,
            &Record {
                function: Some(function_name),
                ..Record::injected(message)
            },
            &(),
        )
    }

    /// Execute a JSON one-off query and send the results to the given client.
    /// This only returns an error if there is a db-level problem.
    /// An error with the query itself will be sent to the client.
    #[tracing::instrument(level = "trace", skip_all)]
    pub async fn one_off_query_json(
        &self,
        auth: AuthCtx,
        query: String,
        client: Arc<ClientConnectionSender>,
        message_id: Vec<u8>,
        timer: Instant,
    ) -> Result<(), anyhow::Error> {
        let params = OneOffQueryJsonParams {
            db: self.relational_db().clone(),
            subscriptions: self.replica_ctx().subscriptions.clone(),
            auth,
            query,
            client,
            message_id,
            timer,
        };
        log::debug!("One-off query: {}", params.query);
        self.one_off_query_with_params(OneOffQueryRequest::Json(params)).await
    }

    /// Execute a BSATN one-off query and send the results to the given client.
    /// This only returns an error if there is a db-level problem.
    /// An error with the query itself will be sent to the client.
    #[tracing::instrument(level = "trace", skip_all)]
    pub async fn one_off_query_bsatn(
        &self,
        auth: AuthCtx,
        query: String,
        client: Arc<ClientConnectionSender>,
        message_id: Vec<u8>,
        timer: Instant,
        rlb_pool: BsatnRowListBuilderPool,
    ) -> Result<(), anyhow::Error> {
        let params = OneOffQueryBsatnParams {
            db: self.relational_db().clone(),
            subscriptions: self.replica_ctx().subscriptions.clone(),
            auth,
            query,
            client,
            message_id,
            timer,
            rlb_pool,
        };
        log::debug!("One-off query: {}", params.query);
        self.one_off_query_with_params(OneOffQueryRequest::Bsatn(params)).await
    }

    async fn one_off_query_with_params(&self, request: OneOffQueryRequest) -> Result<(), anyhow::Error> {
        let label = request.label();
        self.enqueue_main_operation(
            "websocket one-off query operation",
            label,
            request,
            |request, inst, on_panic| async move { inst.enqueue_one_off_query(request, on_panic).await },
            move |request, wasm_host, on_panic, timer_guard| {
                let executor = wasm_host.executor.clone();
                let info = wasm_host.module.info();
                let label = label.to_owned();
                executor.enqueue_sync_job(move |_| {
                    scopeguard::defer_on_unwind!({
                        log::error!("websocket one-off query operation {label} panicked");
                        on_panic();
                    });

                    drop(timer_guard);
                    let timer = request.timer();
                    let res = request.run();
                    if let Err(err) = &res {
                        log::warn!("detached one-off query failed: {err:#}");
                    }
                    ModuleHost::record_one_off_query_round_trip(&info, timer);
                });
                Ok(())
            },
        )
        .await?;
        Ok(())
    }

    pub(in crate::host) fn one_off_query_json_inner(params: OneOffQueryJsonParams) -> OneOffQueryResult {
        let OneOffQueryJsonParams {
            db,
            subscriptions,
            auth,
            query,
            client,
            message_id,
            timer,
        } = params;
        Self::one_off_query_v1_inner(
            db,
            subscriptions,
            auth,
            query,
            client,
            message_id,
            timer,
            JsonRowListBuilderFakePool,
            |msg: OneOffQueryResponseMessage<ws_v1::JsonFormat>| msg.into(),
        )
    }

    pub(in crate::host) fn one_off_query_bsatn_inner(params: OneOffQueryBsatnParams) -> OneOffQueryResult {
        let OneOffQueryBsatnParams {
            db,
            subscriptions,
            auth,
            query,
            client,
            message_id,
            timer,
            rlb_pool,
        } = params;
        Self::one_off_query_v1_inner(
            db,
            subscriptions,
            auth,
            query,
            client,
            message_id,
            timer,
            rlb_pool,
            |msg: OneOffQueryResponseMessage<ws_v1::BsatnFormat>| msg.into(),
        )
    }

    fn execute_one_off_query<F: BuildableWebsocketFormat, R>(
        db: &RelationalDB,
        tx: &Tx,
        auth: &AuthCtx,
        query: &str,
        rlb_pool: &impl RowListBuilderSource<F>,
        into_rows: impl FnOnce(RawIdentifier, F::List) -> R,
    ) -> Result<(R, ExecutionMetrics), anyhow::Error> {
        let schema_tx = SchemaViewer::new(tx, auth);

        let (
            // A query may compile down to several plans.
            // This happens when there are multiple RLS rules per table.
            // The original query is the union of these plans.
            plans,
            _,
            table_name,
            _,
        ) = compile_subscription(query, &schema_tx, auth)?;

        // Optimize each fragment.
        let optimized = plans
            .into_iter()
            .map(|plan| plan.optimize())
            .collect::<Result<Vec<_>, _>>()?;

        check_row_limit(
            &optimized,
            db,
            tx,
            // Estimate the number of rows this query will scan.
            |plan, tx| estimate_rows_scanned(tx, plan),
            auth,
        )?;

        let return_table = || optimized.first().and_then(|plan| plan.return_table());

        let returns_view_table = optimized.first().is_some_and(|plan| plan.returns_view_table());
        let num_cols = return_table().map(|schema| schema.num_cols()).unwrap_or_default();
        let num_private_cols = return_table()
            .map(|schema| schema.num_private_cols())
            .unwrap_or_default();

        let optimized = optimized
            .into_iter()
            // Convert into something we can execute.
            .map(PipelinedProject::from)
            .collect::<Vec<_>>();

        // The v1/v2 wire types carry table names as a plain `RawIdentifier`. A submodule
        // table's name is namespaced, but the protocol has always sent it as an opaque
        // string, so narrow here rather than changing those message types.
        let table_name = RawIdentifier::new(&*table_name);
        let delta_tx = DeltaTx::from(tx);
        let params = ExecutionParams::from_auth(auth);
        let plan_fragments = optimized.iter();
        let (rows, _, metrics) = if returns_view_table {
            execute_plan_for_view::<F>(plan_fragments, num_cols, num_private_cols, &delta_tx, &params, rlb_pool)
        } else {
            execute_plan::<F>(optimized.iter(), &delta_tx, &params, rlb_pool)
        }
        .context("One-off queries are not allowed to modify the database")?;

        Ok((into_rows(table_name, rows), metrics))
    }

    fn one_off_query_v1_inner<F: BuildableWebsocketFormat>(
        db: Arc<RelationalDB>,
        subscriptions: ModuleSubscriptions,
        auth: AuthCtx,
        query: String,
        client: Arc<ClientConnectionSender>,
        message_id: Vec<u8>,
        timer: Instant,
        rlb_pool: impl RowListBuilderSource<F>,
        // We take this because we only have a way to convert with the concrete types (Bsatn and Json)
        into_message: impl FnOnce(OneOffQueryResponseMessage<F>) -> SerializableMessage,
    ) -> OneOffQueryResult {
        let (tx_offset_sender, tx_offset_receiver) = oneshot::channel();
        let mut tx = scopeguard::guard(db.begin_tx(Workload::Sql), |tx| {
            let (tx_offset, tx_metrics, reducer) = db.release_tx(tx);
            let _ = tx_offset_sender.send(tx_offset);
            db.report_read_tx_metrics(reducer, tx_metrics);
        });

        let result = Self::execute_one_off_query(&db, &tx, &auth, &query, &rlb_pool, |table_name, rows| {
            ws_v1::OneOffTable { table_name, rows }
        });

        let total_host_execution_duration = timer.elapsed().into();
        let (message, metrics): (SerializableMessage, Option<ExecutionMetrics>) = match result {
            Ok((rows, metrics)) => {
                tx.metrics.merge(metrics);
                (
                    into_message(OneOffQueryResponseMessage {
                        message_id,
                        error: None,
                        results: vec![rows],
                        total_host_execution_duration,
                    }),
                    Some(metrics),
                )
            }
            Err(err) => (
                into_message(OneOffQueryResponseMessage {
                    message_id,
                    error: Some(format!("{err}")),
                    results: vec![],
                    total_host_execution_duration,
                }),
                None,
            ),
        };

        subscriptions.send_client_message(client, message, (&*tx, tx_offset_receiver))?;
        Ok(metrics)
    }

    /// Execute a one-off query for v2 clients and send the results to the given client.
    ///
    /// This only returns an error if there is a db-level problem.
    /// An error with the query itself will be sent to the client.
    #[tracing::instrument(level = "trace", skip_all)]
    pub async fn one_off_query_v2(
        &self,
        auth: AuthCtx,
        query: String,
        client: Arc<ClientConnectionSender>,
        request_id: u32,
        _timer: Instant,
        rlb_pool: BsatnRowListBuilderPool,
    ) -> Result<(), anyhow::Error> {
        let params = OneOffQueryV2Params {
            db: self.relational_db().clone(),
            subscriptions: self.replica_ctx().subscriptions.clone(),
            auth,
            query,
            client,
            request_id,
            timer: _timer,
            rlb_pool,
        };
        log::debug!("One-off query: {}", params.query);
        self.one_off_query_with_params(OneOffQueryRequest::V2(params)).await
    }

    pub(in crate::host) fn one_off_query_v2_inner(params: OneOffQueryV2Params) -> OneOffQueryResult {
        let OneOffQueryV2Params {
            db,
            subscriptions,
            auth,
            query,
            client,
            request_id,
            timer: _,
            rlb_pool,
        } = params;
        let (tx_offset_sender, tx_offset_receiver) = oneshot::channel();
        let mut tx = scopeguard::guard(db.begin_tx(Workload::Sql), |tx| {
            let (tx_offset, tx_metrics, reducer) = db.release_tx(tx);
            let _ = tx_offset_sender.send(tx_offset);
            db.report_read_tx_metrics(reducer, tx_metrics);
        });

        let result =
            Self::execute_one_off_query::<ws_v1::BsatnFormat, _>(&db, &tx, &auth, &query, &rlb_pool, |table, rows| {
                ws_v2::SingleTableRows { table, rows }
            });

        let (message, metrics) = match result {
            Ok((rows, metrics)) => {
                tx.metrics.merge(metrics);
                (
                    ws_v2::OneOffQueryResult {
                        request_id,
                        result: Ok(ws_v2::QueryRows {
                            tables: vec![rows].into_boxed_slice(),
                        }),
                    },
                    Some(metrics),
                )
            }
            Err(err) => (
                ws_v2::OneOffQueryResult {
                    request_id,
                    result: Err(err.to_string().into()),
                },
                None,
            ),
        };

        subscriptions.send_one_off_query_message_v2(client, message, tx_offset_receiver)?;
        Ok(metrics)
    }

    pub(in crate::host) fn record_one_off_query_round_trip(info: &ModuleInfo, timer: Instant) {
        info.metrics
            .request_round_trip_sql
            .observe(timer.elapsed().as_secs_f64());
    }

    /// FIXME(jgilles): this is a temporary workaround for deleting not currently being supported
    /// for tables without primary keys. It is only used in the benchmarks.
    /// Note: this doesn't drop the table, it just clears it!
    pub fn clear_table(&self, table_name: &str) -> Result<(), anyhow::Error> {
        let db = self.relational_db();

        db.with_auto_commit(Workload::Internal, |tx| {
            let tables = db.get_all_tables_mut(tx)?;
            // We currently have unique table names,
            // so we can assume there's only one table to clear.
            if let Some(table_id) = tables
                .iter()
                .find_map(|t| (&*t.table_name == table_name).then_some(t.table_id))
            {
                db.clear_table(tx, table_id)?;
            }
            Ok(())
        })
    }

    pub fn downgrade(&self) -> WeakModuleHost {
        WeakModuleHost {
            info: self.info.clone(),
            inner: Arc::downgrade(&self.inner),
            on_panic: Arc::downgrade(&self.on_panic),
            closed: Arc::downgrade(&self.closed),
        }
    }

    pub fn database_info(&self) -> &Database {
        &self.replica_ctx().database
    }

    pub fn durable_tx_offset(&self) -> Option<DurableOffset> {
        self.relational_db().durable_tx_offset()
    }

    pub fn database_logger(&self) -> &Arc<DatabaseLogger> {
        &self.replica_ctx().logger
    }

    pub fn relational_db(&self) -> &Arc<RelationalDB> {
        self.replica_ctx().relational_db()
    }

    pub(crate) fn replica_ctx(&self) -> &ReplicaContext {
        match &*self.inner {
            ModuleHostInner::Wasm(wasm) => wasm.module.replica_ctx(),
            ModuleHostInner::Js(js) => js.module.replica_ctx(),
        }
    }

    fn scheduler(&self) -> &Scheduler {
        match &*self.inner {
            ModuleHostInner::Wasm(wasm) => wasm.module.scheduler(),
            ModuleHostInner::Js(js) => js.module.scheduler(),
        }
    }

    fn idc_sender(&self) -> super::idc_actor::IdcActorSender {
        match &*self.inner {
            ModuleHostInner::Wasm(wasm) => wasm.module.idc_sender(),
            ModuleHostInner::Js(js) => js.module.idc_sender(),
        }
    }
}

impl WeakModuleHost {
    pub fn upgrade(&self) -> Option<ModuleHost> {
        let inner = self.inner.upgrade()?;
        let on_panic = self.on_panic.upgrade()?;
        let closed = self.closed.upgrade()?;
        Some(ModuleHost {
            info: self.info.clone(),
            inner,
            on_panic,
            closed,
        })
    }
}

fn no_such_function_log_message(function_kind: &str, function_name: &str) -> String {
    format!("External attempt to call nonexistent {function_kind} \"{function_name}\" failed. Have you run `spacetime generate` recently?")
}

fn args_error_log_message(function_kind: &str, function_name: &str) -> String {
    format!(
        "External attempt to call {function_kind} \"{function_name}\" failed, invalid arguments.\n\
         This is likely due to a mismatched client schema, have you run `spacetime generate` recently?"
    )
}

#[cfg(test)]
mod tests {
    use super::{ModuleHost, ModuleInfo};
    use crate::client::{
        ClientActorId, ClientConfig, ClientConnectionReceiver, ClientConnectionSender, OutboundMessage, Protocol,
        WsVersion,
    };
    use crate::db::relational_db::tests_utils::{insert, with_auto_commit, TestDB};
    use crate::subscription::module_subscription_actor::ModuleSubscriptions;
    use spacetimedb_client_api_messages::websocket::{common::RowListLen as _, v1 as ws_v1, v2 as ws_v2};
    use spacetimedb_lib::identity::AuthCtx;
    use spacetimedb_lib::{AlgebraicType, Identity};
    use spacetimedb_sats::product;
    use std::sync::Arc;

    #[test]
    fn failed_view_materialization_rolls_back_partial_rows() -> anyhow::Result<()> {
        use super::{ViewCallError, ViewCallResult, ViewOutcome};
        use crate::db::relational_db::tests_utils::{begin_mut_tx, create_view_for_test, insert_into_view};
        use spacetimedb_datastore::locking_tx_datastore::{ViewCallInfo, ViewInstanceArgs};
        use spacetimedb_sats::ProductValue;

        let db = TestDB::in_memory()?;
        let (view_id, table_id) = create_view_for_test(&db, "test_view", &[("value", AlgebraicType::U8)], true)?;
        let args = ViewInstanceArgs::Anonymous {
            args: ProductValue::default(),
        };
        let call = ViewCallInfo::from_args(view_id, &args);
        for outcome in [
            ViewOutcome::Failed("storage failure".into()),
            ViewOutcome::BudgetExceeded,
        ] {
            let mut tx = begin_mut_tx(&db);
            insert_into_view(&db, &mut tx, table_id, None, product![1u8])?;
            tx.update_view_timestamp(call.clone(), args.clone())?;
            let result = ViewCallResult {
                outcome,
                ..ViewCallResult::default(tx)
            };
            assert!(matches!(
                result.into_materialized_tx(&db),
                Err(ViewCallError::InternalError(_))
            ));

            let tx = begin_mut_tx(&db);
            assert_eq!(db.iter_mut(&tx, table_id)?.count(), 0);
            assert!(!tx.is_view_materialized(&call)?);
            ModuleSubscriptions::rollback_mut_tx(&db, tx);
        }
        Ok(())
    }

    #[tokio::test]
    async fn idc_failure_recording_preserves_a_concurrent_outcome() -> anyhow::Result<()> {
        use super::{IdcMessageParams, IdcReducerCallOutcome, IdcSequenceState};
        use bytes::Bytes;
        use spacetimedb_datastore::execution_context::Workload;
        use spacetimedb_datastore::system_tables::StInboundMsgResultStatus;
        use spacetimedb_datastore::traits::IsolationLevel;

        for status in [
            StInboundMsgResultStatus::Ok,
            StInboundMsgResultStatus::Err,
            StInboundMsgResultStatus::BudgetExceeded,
        ] {
            let db = TestDB::in_memory()?;
            let delivery = IdcMessageParams {
                sender_identity: Identity::ONE,
                stream_id: 1,
                seq: 1,
            };

            // The first attempt checks the stream, then rolls back its reducer.
            let tx = db.begin_mut_tx(IsolationLevel::Serializable, Workload::ForTests);
            assert!(matches!(
                ModuleHost::check_idc_stream_seq(&tx, delivery)?,
                IdcSequenceState::Ready
            ));
            let _ = db.rollback_mut_tx(tx);

            // A retry commits in the gap before the first attempt records its error.
            let payload = Bytes::from_static(b"winning outcome");
            with_auto_commit(&db, |tx| {
                tx.record_inbound_idc_outcome(
                    delivery.sender_identity,
                    delivery.stream_id,
                    delivery.seq,
                    status,
                    payload.clone(),
                )
                .map_err(crate::error::DBError::from)
            })?;
            let result = ModuleHost::record_idc_terminal_error(
                &db,
                delivery,
                StInboundMsgResultStatus::Err,
                Bytes::from_static(b"late error"),
            )?;
            let IdcReducerCallOutcome::Replayed(result) = result else {
                panic!("failure recording must return the winning outcome");
            };
            assert_eq!(result.result_status, status);
            assert_eq!(result.result_payload, payload);
        }
        Ok(())
    }

    #[tokio::test]
    async fn idc_failure_recording_checks_the_applied_prefix() -> anyhow::Result<()> {
        use super::{IdcDeliveryFailure, IdcMessageParams, IdcReducerCallOutcome, ReducerOutcome};
        use bytes::Bytes;
        use spacetimedb_datastore::system_tables::StInboundMsgResultStatus;

        for status in [StInboundMsgResultStatus::Err, StInboundMsgResultStatus::BudgetExceeded] {
            let db = TestDB::in_memory()?;
            let record = |seq| {
                ModuleHost::record_idc_terminal_error(
                    &db,
                    IdcMessageParams {
                        sender_identity: Identity::ONE,
                        stream_id: 1,
                        seq,
                    },
                    status,
                    Bytes::from_static(b"rejected"),
                )
            };
            let IdcReducerCallOutcome::Recorded(recorded) = record(1)? else {
                panic!("first delivery must record a failure");
            };
            // The first response and retries must agree on the failure's classification.
            assert!(matches!(
                (status, recorded.result.outcome),
                (StInboundMsgResultStatus::Err, ReducerOutcome::Failed(_))
                    | (StInboundMsgResultStatus::BudgetExceeded, ReducerOutcome::BudgetExceeded)
            ));
            let offset = recorded.tx_offset.await?;
            let IdcReducerCallOutcome::Replayed(replayed) = record(1)? else {
                panic!("duplicate delivery must replay the failure");
            };
            assert_eq!(replayed.result_status, status);
            assert_eq!(replayed.result_payload, Bytes::from_static(b"rejected"));
            assert!(replayed.tx_offset >= offset);
            assert!(matches!(record(2)?, IdcReducerCallOutcome::Recorded(_)));
            with_auto_commit(&db, |tx| {
                tx.trim_inbound_idc_outcomes(Identity::ONE, 1, 1)
                    .map_err(crate::error::DBError::from)
            })?;

            // Sequence 1 has been acknowledged and trimmed. A late failure must not
            // recreate it or move the prefix backward, even without an outcome row.
            assert!(matches!(record(1)?, IdcReducerCallOutcome::AlreadyAcked));
            assert!(matches!(
                record(4),
                Err(IdcDeliveryFailure::OutOfOrder { expected: 3, actual: 4 })
            ));
            assert!(matches!(record(3)?, IdcReducerCallOutcome::Recorded(_)));
        }
        Ok(())
    }

    #[tokio::test]
    async fn reducer_signature_hash_cache_is_lazy_and_scoped_to_module() -> anyhow::Result<()> {
        use spacetimedb_lib::db::raw_def::v10::RawModuleDefV10Builder;
        use spacetimedb_lib::{hash_bytes, ProductType};
        use spacetimedb_schema::def::reducer_signature_hash;
        use spacetimedb_schema::reducer_name::ReducerName;

        let TestDB { db, .. } = TestDB::in_memory()?;
        let subscriptions = ModuleSubscriptions::for_test_enclosing_runtime(db);
        let make_info = |child_type| {
            let mut child = RawModuleDefV10Builder::new();
            let payload =
                child.add_algebraic_type([], "Payload", AlgebraicType::product([("value", child_type)]), false);
            child.add_reducer("receive", ProductType::from([("payload", payload.into())]));

            let mut nested = RawModuleDefV10Builder::new();
            nested.add_reducer("receive", ProductType::from([("payload", AlgebraicType::U8)]));
            child.add_submodule("nested", nested.finish());

            let mut sibling = RawModuleDefV10Builder::new();
            sibling.add_reducer("receive", ProductType::from([("payload", AlgebraicType::U32)]));

            let mut parent = RawModuleDefV10Builder::new();
            let payload = parent.add_algebraic_type(
                [],
                "Payload",
                AlgebraicType::product([("value", AlgebraicType::U64)]),
                false,
            );
            parent.add_reducer("receive", ProductType::from([("payload", payload.into())]));
            parent.add_submodule("child", child.finish());
            parent.add_submodule("sibling", sibling.finish());
            ModuleInfo::new(
                parent.finish().try_into().unwrap(),
                Identity::ZERO,
                Identity::ONE,
                hash_bytes(b"test module"),
                subscriptions.clone(),
            )
        };
        let hash_for = |info: &ModuleInfo, name| {
            let (_, reducer, owning) = info.module_def.reducer_by_name_with_module(name).unwrap();
            let hash = info.reducer_signature_hash(&reducer.name);
            assert_eq!(
                hash,
                reducer_signature_hash(
                    &reducer.params(),
                    &reducer.ok_return_type,
                    &reducer.err_return_type,
                    owning.typespace(),
                )
            );
            assert_eq!(info.reducer_signature_hashes[&reducer.name].get(), Some(&hash));
            hash
        };

        let info = make_info(AlgebraicType::String);
        assert_eq!(info.reducer_signature_hashes.len(), 4);
        assert!(info.reducer_signature_hashes.values().all(|slot| slot.get().is_none()));
        let child_hash = hash_for(&info, "child.receive");
        for name in ["receive", "sibling.receive", "child.nested.receive"] {
            assert!(info.reducer_signature_hashes[&ReducerName::for_test(name)]
                .get()
                .is_none());
        }
        assert_eq!(hash_for(&info.clone(), "child.receive"), child_hash);
        let parent_hash = hash_for(&info, "receive");
        assert_ne!(parent_hash, child_hash);
        let sibling_hash = hash_for(&info, "sibling.receive");
        let nested_hash = hash_for(&info, "child.nested.receive");
        assert_ne!(sibling_hash, child_hash);
        assert_ne!(nested_hash, child_hash);

        // Reloading the same definition starts empty and produces the same hash.
        let reloaded = make_info(AlgebraicType::String);
        assert!(reloaded
            .reducer_signature_hashes
            .values()
            .all(|slot| slot.get().is_none()));
        assert_eq!(hash_for(&reloaded, "child.receive"), child_hash);

        // A changed module must not reuse a hash cached for the same reducer name.
        let updated = make_info(AlgebraicType::Bool);
        assert!(updated
            .reducer_signature_hashes
            .values()
            .all(|slot| slot.get().is_none()));
        assert_ne!(hash_for(&updated, "child.receive"), child_hash);
        assert_eq!(hash_for(&updated, "receive"), parent_hash);
        assert_eq!(hash_for(&updated, "sibling.receive"), sibling_hash);
        assert_eq!(hash_for(&updated, "child.nested.receive"), nested_hash);
        assert_eq!(hash_for(&info, "child.receive"), child_hash);
        Ok(())
    }

    fn v2_client_config() -> ClientConfig {
        ClientConfig {
            protocol: Protocol::Binary,
            version: WsVersion::V2,
            compression: ws_v1::Compression::None,
            tx_update_full: true,
            confirmed_reads: false,
        }
    }

    fn setup_client(
        db: &Arc<crate::db::relational_db::RelationalDB>,
    ) -> (Arc<ClientConnectionSender>, ClientConnectionReceiver) {
        let client_id = ClientActorId::for_test(Identity::ZERO);
        let (sender, receiver) = ClientConnectionSender::dummy_with_channel(client_id, v2_client_config(), db.clone());
        (Arc::new(sender), receiver)
    }

    #[test]
    fn one_off_query_v2_returns_rows() -> anyhow::Result<()> {
        let runtime = tokio::runtime::Runtime::new()?;
        let _rt = runtime.enter();

        let TestDB { db, .. } = TestDB::in_memory()?;
        let subs = ModuleSubscriptions::for_test_enclosing_runtime(db.clone());

        let schema = [("id", AlgebraicType::U8)];
        let table_id = db.create_table_for_test("t", &schema, &[])?;
        with_auto_commit(&db, |tx| {
            insert(&db, tx, table_id, &product![1_u8])?;
            Ok::<(), crate::error::DBError>(())
        })?;

        let (sender, mut receiver) = setup_client(&db);
        let auth = AuthCtx::new(db.owner_identity(), sender.id.identity);
        ModuleHost::one_off_query_v2_inner(super::OneOffQueryV2Params {
            db: db.clone(),
            subscriptions: subs.clone(),
            auth,
            query: "select * from t".to_string(),
            client: sender,
            request_id: 42,
            timer: std::time::Instant::now(),
            rlb_pool: subs.bsatn_rlb_pool.clone(),
        })?;

        runtime.block_on(async {
            match receiver.recv().await {
                Some(OutboundMessage::V2(ws_v2::ServerMessage::OneOffQueryResult(result))) => {
                    assert_eq!(result.request_id, 42);
                    let rows = result.result.expect("expected rows");
                    assert_eq!(rows.tables.len(), 1);
                    assert!(rows.tables[0].rows.len() > 0);
                }
                other => panic!("Expected v2 OneOffQueryResult, got: {other:?}"),
            }
        });

        Ok(())
    }

    #[test]
    fn one_off_query_v2_returns_error() -> anyhow::Result<()> {
        let runtime = tokio::runtime::Runtime::new()?;
        let _rt = runtime.enter();

        let TestDB { db, .. } = TestDB::in_memory()?;
        let subs = ModuleSubscriptions::for_test_enclosing_runtime(db.clone());

        let (sender, mut receiver) = setup_client(&db);
        let auth = AuthCtx::new(db.owner_identity(), sender.id.identity);
        ModuleHost::one_off_query_v2_inner(super::OneOffQueryV2Params {
            db: db.clone(),
            subscriptions: subs.clone(),
            auth,
            query: "select * from missing_table".to_string(),
            client: sender,
            request_id: 7,
            timer: std::time::Instant::now(),
            rlb_pool: subs.bsatn_rlb_pool.clone(),
        })?;

        runtime.block_on(async {
            match receiver.recv().await {
                Some(OutboundMessage::V2(ws_v2::ServerMessage::OneOffQueryResult(result))) => {
                    assert_eq!(result.request_id, 7);
                    let err = result.result.expect_err("expected error");
                    assert!(!err.is_empty());
                }
                other => panic!("Expected v2 OneOffQueryResult, got: {other:?}"),
            }
        });

        Ok(())
    }
}
