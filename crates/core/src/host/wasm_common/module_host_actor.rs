use super::instrumentation::CallTimes;
use super::*;
use crate::client::ClientActorId;
use crate::database_logger;
use crate::db::sql::ast::SchemaViewer;
use crate::energy::{EnergyMonitor, FunctionBudget, FunctionFingerprint};
use crate::error::{memory_budget_error_message, DBError};
use crate::host::host_controller::CallProcedureReturn;
use crate::host::host_controller::ReducerCallResultWithTxOffset;
use crate::host::instance_env::{InstanceEnv, TxSlot};
use crate::host::module_common::{build_common_module_from_raw, ModuleCommon};
use crate::host::module_host::{
    call_allow_file_delete, call_identity_connected, init_database, CallHttpHandlerParams, CallProcedureParams,
    CallReducerParams, CallViewParams, ClientConnectedError, DatabaseUpdate, EventStatus, FileDeleteOutcome,
    HttpHandlerCallError, IdcDeliveryFailure, IdcMessageParams, IdcReducerCallOutcome, InitDatabaseResult,
    MigrationExecutionError, ModuleEvent,
    ModuleFunctionCall, ModuleInfo, RefInstance, SqlCommand, SqlCommandResult, UpdateEnvironmentResult, ViewCallResult,
    ViewCommand, ViewCommandResult, ViewOutcome,
};
use crate::host::scheduler::{CallScheduledFunctionResult, ScheduledFunctionParams};
use crate::host::{
    ArgsTuple, FunctionArgs, ModuleHost, ProcedureCallError, ProcedureCallResult, ReducerCallError, ReducerCallResult,
    ReducerId, ReducerOutcome, Scheduler, UpdateDatabaseResult,
};
use crate::identity::Identity;
use crate::messages::control_db::HostType;
use crate::module_host_context::ModuleCreationContext;
use crate::replica_context::ReplicaContext;
use crate::sql::execute::run_with_instance;
use crate::subscription::module_subscription_actor::{commit_and_broadcast_event, CommitAndBroadcastEventSuccess};
use crate::subscription::module_subscription_manager::TransactionOffset;
use crate::worker_metrics::WORKER_METRICS;
use anyhow::{anyhow, bail, ensure, Context};
use bytes::{Buf, Bytes};
use core::future::Future;
use core::time::Duration;
use prometheus::{Histogram, IntCounter};
use spacetimedb_auth::identity::ConnectionAuthCtx;
use spacetimedb_datastore::db_metrics::DB_METRICS;
use spacetimedb_datastore::error::{DatastoreError, ViewError};
use spacetimedb_datastore::execution_context::{self, ReducerContext, Workload};
use spacetimedb_datastore::locking_tx_datastore::state_view::StateView;
use spacetimedb_datastore::locking_tx_datastore::{FuncCallType, MutTxId, ViewCallInfo, ViewInstanceArgs};
use spacetimedb_datastore::system_tables::StInboundMsgResultStatus;
use spacetimedb_datastore::traits::{IsolationLevel, Program};
use spacetimedb_engine::update;
use spacetimedb_execution::ExecutionParams;
use spacetimedb_lib::buffer::DecodeError;
use spacetimedb_lib::db::raw_def::v9::{Lifecycle, ViewResultHeader};
use spacetimedb_lib::de::DeserializeSeed;
use spacetimedb_lib::identity::AuthCtx;
use spacetimedb_lib::metrics::ExecutionMetrics;
use spacetimedb_lib::{bsatn, http as st_http, ConnectionId, FileRef, Hash, ProductType, RawModuleDef, Timestamp};
use spacetimedb_metrics::utils::{HistogramExt, TimerGuard};
use spacetimedb_primitives::{HttpHandlerId, MigrationId, ProcedureId, TableId, ViewFnPtr, ViewId};
use spacetimedb_sats::algebraic_type::fmt::fmt_algebraic_type;
use spacetimedb_sats::{AlgebraicType, AlgebraicTypeRef, Deserialize, ProductValue, Typespace, WithTypespace};
use spacetimedb_schema::auto_migrate::{MigratePlan, MigrationPolicy, MigrationPolicyError};
use spacetimedb_schema::def::deserialize::FunctionDef;
use spacetimedb_schema::def::{ModuleDef, ViewDef};
use spacetimedb_schema::identifier::NamespacedIdentifier;
use spacetimedb_schema::reducer_name::ReducerName;
use spacetimedb_subscription::SubscriptionPlan;
use std::collections::HashMap;
use std::ops::ControlFlow;
use std::sync::Arc;
use tracing::span::EnteredSpan;

/// Runs after a successful reducer, before views refresh. Errors roll back the transaction.
pub(crate) type ReducerSuccessAction = Box<dyn FnOnce(&mut MutTxId, &Option<Bytes>) -> anyhow::Result<()> + Send>;

pub trait WasmModule: Send + 'static {
    type Instance: WasmInstance;
    type InstancePre: WasmInstancePre<Instance = Self::Instance>;

    type ExternType: FuncSigLike;
    fn get_export(&self, s: &str) -> Option<Self::ExternType>;
    fn for_each_export<E>(&self, f: impl FnMut(&str, &Self::ExternType) -> Result<(), E>) -> Result<(), E>;

    fn instantiate_pre(&self) -> Result<Self::InstancePre, InitializationError>;
}

pub trait WasmInstancePre: Send + Sync + 'static {
    type Instance: WasmInstance;
    fn instantiate(&self, env: InstanceEnv, func_names: &FuncNames) -> Result<Self::Instance, InitializationError>;
}

// TODO: Technically this trait is also used for V8.
// We should rename and move to some place more appropriate.
pub trait WasmInstance {
    fn extract_descriptions(&mut self) -> Result<RawModuleDef, DescribeError>;

    fn replica_ctx(&self) -> &Arc<ReplicaContext>;

    fn tx_slot(&self) -> TxSlot;

    fn set_module_def(&mut self, module_def: Arc<ModuleDef>, module_hash: Hash);

    fn call_reducer(&mut self, op: ReducerOp<'_>, budget: FunctionBudget) -> ReducerExecuteResult;

    fn call_view(&mut self, op: ViewOp<'_>, budget: FunctionBudget) -> ViewExecuteResult;

    fn call_view_anon(&mut self, op: AnonymousViewOp<'_>, budget: FunctionBudget) -> ViewExecuteResult;

    fn log_traceback(&self, func_type: &str, func: &str, trap: &anyhow::Error);

    fn call_procedure(
        &mut self,
        op: ProcedureOp,
        budget: FunctionBudget,
    ) -> impl Future<Output = (ProcedureExecuteResult, Option<TransactionOffset>)>;

    fn call_http_handler(
        &mut self,
        op: HttpHandlerOp,
        budget: FunctionBudget,
    ) -> impl Future<Output = (HttpHandlerExecuteResult, Option<TransactionOffset>)>;

    fn call_migration(&mut self, op: MigrationOp, budget: FunctionBudget) -> MigrationExecuteResult;
}

pub struct EnergyStats {
    pub budget: FunctionBudget,
    pub remaining: FunctionBudget,
}

impl Default for EnergyStats {
    fn default() -> Self {
        Self::ZERO
    }
}

impl EnergyStats {
    pub const ZERO: Self = Self {
        budget: FunctionBudget::ZERO,
        remaining: FunctionBudget::ZERO,
    };

    pub fn from_used(budget: FunctionBudget, used: FunctionBudget) -> Self {
        // TODO: should this be a saturating_sub?
        let remaining = budget - used;
        Self { budget, remaining }
    }

    /// Returns the used energy amount.
    fn used(&self) -> FunctionBudget {
        self.budget - self.remaining
    }
}

pub(crate) fn deserialize_view_rows(
    row_type: AlgebraicTypeRef,
    bytes: Bytes,
    typespace: &Typespace,
) -> Result<Vec<ProductValue>, DBError> {
    // The return type is expected to be an array of products.
    let row_type = typespace.resolve(row_type);
    let ret_type = AlgebraicType::array(row_type.ty().clone());
    let seed = WithTypespace::new(typespace, &ret_type);
    let rows = seed
        .deserialize(bsatn::Deserializer::new(&mut &bytes[..]))
        .map_err(|e| DatastoreError::from(ViewError::DeserializeReturn(e.to_string())))
        .map_err(DBError::from)?;

    rows.into_array()
        .map_err(|_| ViewError::SerializeRow)
        .map_err(DatastoreError::from)
        .map_err(DBError::from)?
        .into_iter()
        .map(|product| {
            product
                .into_product()
                .map_err(|_| ViewError::SerializeRow)
                .map_err(DatastoreError::from)
                .map_err(DBError::from)
        })
        .collect()
}

pub(crate) fn run_query_for_view(
    tx: &mut MutTxId,
    the_query: &str,
    expected_row_type: &ProductType,
    call_info: &ViewCallInfo,
    database_identity: Identity,
) -> anyhow::Result<Vec<ProductValue>> {
    if the_query.trim().is_empty() {
        return Ok(Vec::new());
    }

    // Views bypass RLS, since views should enforce their own access control procedurally.
    let auth = AuthCtx::for_current(database_identity);
    let schema_view = SchemaViewer::new(&*tx, &auth);

    // Compile to subscription plans.
    let (plans, has_params) = SubscriptionPlan::compile(the_query, &schema_view, &auth)?;
    ensure!(
        !has_params,
        "parameterized SQL is not supported for view materialization yet"
    );

    // Validate shape and disallow views-on-views.
    for plan in &plans {
        // This SQL originates in module code, not an authenticated external
        // query. Check every source, including non-returned join inputs, before
        // any plan executes. The checked env accessor is the only module path.
        ensure!(
            !plan
                .table_ids()
                .any(spacetimedb_datastore::system_tables::is_module_restricted_table),
            "module SQL views cannot read a module-restricted table"
        );
        let Some(source_schema) = plan.return_table() else {
            bail!("query does not return plain table rows");
        };
        if plan.reads_from_view(true) || plan.reads_from_view(false) {
            bail!("view definition cannot read from other views");
        }
        if source_schema.row_type != *expected_row_type {
            bail!(
                "query returns `{}` but view expects `{}`",
                fmt_algebraic_type(&AlgebraicType::Product(source_schema.row_type.clone())),
                fmt_algebraic_type(&AlgebraicType::Product(expected_row_type.clone())),
            );
        }
    }

    let mut metrics = ExecutionMetrics::default();
    let mut rows = Vec::new();

    let params = ExecutionParams::from_auth(&auth);

    for plan in plans {
        // Record the plan's reads, so only writes that affect them refresh this view.
        tx.with_view_reads(call_info, |rtx| {
            plan.base_plan().execute(rtx, &params, &mut metrics, &mut |row| {
                rows.push(row.to_product_value());
                Ok(())
            })
        })?;
    }

    Ok(rows)
}

#[derive(Default)]
pub struct ExecutionTimings {
    pub total_duration: Duration,
    pub wasm_instance_env_call_times: CallTimes,
}

impl ExecutionTimings {
    /// Not a `const` because there doesn't seem to be any way to `const` construct an `enum_map::EnumMap`,
    /// which `CallTimes` uses.
    pub fn zero() -> Self {
        Self {
            total_duration: Duration::ZERO,
            wasm_instance_env_call_times: CallTimes::new(),
        }
    }
}

/// The result that `__call_reducer__` produces during normal non-trap execution.
pub type ReducerResult = Result<Option<Bytes>, Box<str>>;

#[derive(Default)]
pub struct ExecutionStats {
    pub energy: EnergyStats,
    pub timings: ExecutionTimings,
}

impl ExecutionStats {
    fn execution_budget_used(&self) -> FunctionBudget {
        self.energy.used()
    }

    fn abi_duration(&self) -> Duration {
        self.timings.wasm_instance_env_call_times.sum()
    }

    fn total_duration(&self) -> Duration {
        self.timings.total_duration
    }
}

pub enum ExecutionError {
    User(Box<str>),
    Recoverable(anyhow::Error),
    Trap(anyhow::Error),
}

#[derive(derive_more::AsRef)]
pub struct ExecutionResult<T, E> {
    #[as_ref]
    pub stats: ExecutionStats,
    pub call_result: Result<T, E>,
}

pub type ReducerExecuteResult = ExecutionResult<Option<Bytes>, ExecutionError>;

impl<T, E> ExecutionResult<T, E> {
    pub fn map_result<X, Y>(self, f: impl FnOnce(Result<T, E>) -> Result<X, Y>) -> ExecutionResult<X, Y> {
        let Self { stats, call_result } = self;
        let call_result = f(call_result);
        ExecutionResult { stats, call_result }
    }
}

// The original version of views used a different return format (it returned the rows directly).
// The newer version uses ViewReturnData to represent the different formats.
pub enum ViewReturnData {
    // This view returns a Vec of rows (bsatn encoded).
    Rows(Bytes),
    // This view returns a ViewResultHeader, potentially followed by more data.
    HeaderFirst(Bytes),
}

// A view result after processing the return header.
pub enum ViewResult {
    // The rows are encoded as a bsatn array of products.
    Rows(Bytes),
    RawSql(String),
}

impl ViewResult {
    pub fn from_return_data(data: ViewReturnData) -> Result<Self, anyhow::Error> {
        match data {
            ViewReturnData::Rows(bytes) => Ok(ViewResult::Rows(bytes)),
            ViewReturnData::HeaderFirst(bytes) => {
                let mut reader = &bytes[..];
                let header = {
                    let deserializer = bsatn::Deserializer::new(&mut reader);
                    ViewResultHeader::deserialize(deserializer)
                        .context("failed to deserialize ViewResultHeader from view return data")?
                };
                match header {
                    ViewResultHeader::RawSql(query) => Ok(ViewResult::RawSql(query)),
                    ViewResultHeader::RowData => {
                        let at = bytes.len() - reader.remaining();
                        let remaining_bytes = bytes.slice(at..);
                        Ok(ViewResult::Rows(remaining_bytes))
                    }
                }
            }
        }
    }
}

pub type ViewExecuteResult = ExecutionResult<ViewReturnData, ExecutionError>;

pub type ProcedureExecuteResult = ExecutionResult<Bytes, anyhow::Error>;

pub type HttpHandlerExecuteResult = ExecutionResult<(Bytes, Bytes), anyhow::Error>;

pub type MigrationExecuteResult = ExecutionResult<(), ExecutionError>;

pub struct WasmModuleHostActor<T: WasmModule> {
    module: T::InstancePre,
    common: ModuleCommon,
    func_names: Arc<FuncNames>,
}

#[derive(thiserror::Error, Debug)]
pub enum InitializationError {
    #[error(transparent)]
    Validation(#[from] ValidationError),
    #[error(transparent)]
    ModuleValidation(#[from] spacetimedb_schema::error::ValidationErrors),
    #[error("setup function returned an error: {0}")]
    Setup(Box<str>),
    #[error("wasm trap while calling {func:?}")]
    RuntimeError {
        #[source]
        err: anyhow::Error,
        func: String,
    },
    #[error(transparent)]
    Instantiation(anyhow::Error),
    #[error("error getting module description: {0}")]
    Describe(#[from] DescribeError),
}

impl From<TypeRefError> for InitializationError {
    fn from(err: TypeRefError) -> Self {
        ValidationError::from(err).into()
    }
}

#[derive(thiserror::Error, Debug)]
pub enum DescribeError {
    #[error("bad signature for descriptor function: {0}")]
    Signature(anyhow::Error),
    #[error("error when preparing descriptor function: {0}")]
    Setup(anyhow::Error),
    #[error("error decoding module description: {0}")]
    Decode(#[from] DecodeError),
    #[error(transparent)]
    RuntimeError(anyhow::Error),
}

impl<T: WasmModule> WasmModuleHostActor<T> {
    pub fn new(
        mcc: ModuleCreationContext,
        module: T,
    ) -> Result<(Self, WasmModuleInstance<T::Instance>), InitializationError> {
        log::trace!(
            "Making new WASM module host actor for database {} with module {}",
            mcc.replica_ctx.database_identity,
            mcc.program_hash,
        );

        let func_names = {
            FuncNames::check_required(|name| module.get_export(name))?;
            let mut func_names = FuncNames::default();
            module.for_each_export(|sym, ty| func_names.update_from_general(sym, ty))?;
            func_names.preinits.sort_unstable();
            func_names
        };
        let uninit_instance = module.instantiate_pre()?;
        let instance_env = InstanceEnv::new(mcc.replica_ctx.clone(), mcc.scheduler.clone(), mcc.idc_sender.clone());
        let mut instance = uninit_instance.instantiate(instance_env, &func_names)?;

        let desc = instance.extract_descriptions()?;

        // Validate and create a common module rom the raw definition.
        let common = build_common_module_from_raw(mcc, desc)?;

        let func_names = Arc::new(func_names);
        let module = WasmModuleHostActor {
            module: uninit_instance,
            func_names,
            common,
        };
        let initial_instance = module.make_from_instance(instance);

        Ok((module, initial_instance))
    }

    pub fn with_runtime_module<U: WasmModule>(&self, module: U) -> Result<WasmModuleHostActor<U>, InitializationError> {
        let module = module.instantiate_pre()?;
        Ok(WasmModuleHostActor {
            module,
            common: self.common.clone(),
            func_names: self.func_names.clone(),
        })
    }
}

impl<T: WasmModule> WasmModuleHostActor<T> {
    fn make_from_instance(&self, mut instance: T::Instance) -> WasmModuleInstance<T::Instance> {
        let common = InstanceCommon::new(&self.common);
        instance.set_module_def(common.info().module_def.clone(), common.info().module_hash);
        WasmModuleInstance {
            instance,
            common,
            trapped: false,
        }
    }
}

impl<T: WasmModule> WasmModuleHostActor<T> {
    pub fn replica_ctx(&self) -> &Arc<ReplicaContext> {
        self.common.replica_ctx()
    }

    pub fn scheduler(&self) -> &Scheduler {
        self.common.scheduler()
    }

    pub fn idc_sender(&self) -> crate::host::idc_actor::IdcActorSender {
        self.common.idc_sender()
    }

    pub fn info(&self) -> Arc<ModuleInfo> {
        self.common.info()
    }

    pub fn create_instance(&self) -> WasmModuleInstance<T::Instance> {
        let common = &self.common;
        let env = InstanceEnv::new(
            common.replica_ctx().clone(),
            common.scheduler().clone(),
            common.idc_sender(),
        );
        // this shouldn't fail, since we already called module.create_instance()
        // before and it didn't error, and ideally they should be deterministic
        let mut instance = self
            .module
            .instantiate(env, &self.func_names)
            .expect("failed to initialize instance");
        let _ = instance.extract_descriptions();
        self.make_from_instance(instance)
    }
}

pub struct WasmModuleInstance<T: WasmInstance> {
    instance: T,
    common: InstanceCommon,
    trapped: bool,
}

impl<T: WasmInstance> std::fmt::Debug for WasmModuleInstance<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WasmInstanceActor").finish()
    }
}

impl<T: WasmInstance> WasmModuleInstance<T> {
    pub fn trapped(&self) -> bool {
        self.trapped
    }

    pub fn update_database(
        &mut self,
        program: Program,
        old_module_info: Arc<ModuleInfo>,
        policy: MigrationPolicy,
        environment: std::collections::BTreeMap<String, String>,
    ) -> anyhow::Result<UpdateDatabaseResult> {
        self.common
            .update_database(program, old_module_info, policy, environment, &mut self.instance)
    }

    pub fn update_environment(
        &mut self,
        environment: std::collections::BTreeMap<String, String>,
    ) -> anyhow::Result<UpdateEnvironmentResult> {
        self.common.update_environment(environment, &mut self.instance)
    }

    pub fn insert_uploaded_file(
        &mut self,
        row: spacetimedb_datastore::system_tables::StFileRow,
        upload: Option<spacetimedb_datastore::system_tables::StUploadRow>,
        uploader: Identity,
    ) -> anyhow::Result<crate::host::module_host::UploadedFileRecorded> {
        let (res, trapped) = self
            .common
            .insert_uploaded_file(row, upload, uploader, &mut self.instance);
        self.trapped = trapped;
        res
    }

    pub fn call_reducer(&mut self, params: CallReducerParams) -> ReducerCallResult {
        let (res, trapped) = self.call_reducer_with_tx(None, params);
        self.trapped = trapped;
        res
    }

    /// Like [`Self::call_reducer`], but also returns the offset of the reducer's transaction.
    pub fn call_reducer_with_offset(&mut self, params: CallReducerParams) -> ReducerCallResultWithTxOffset {
        let (res, trapped) = self.call_reducer_with_tx_offset(None, params);
        self.trapped = trapped;
        res
    }

    pub(in crate::host) fn call_idc_reducer(
        &mut self,
        params: CallReducerParams,
        delivery: IdcMessageParams,
        on_success: ReducerSuccessAction,
    ) -> Result<IdcReducerCallOutcome, IdcDeliveryFailure> {
        let (result, trapped) = crate::callgrind_flag::invoke_allowing_callgrind(|| {
            self.common
                .call_idc_reducer(params, delivery, &mut self.instance, on_success)
        });
        self.trapped = trapped;
        result
    }

    pub fn clear_all_clients(&self) -> anyhow::Result<()> {
        self.common.clear_all_clients()
    }

    pub fn call_identity_connected(
        &mut self,
        caller_auth: ConnectionAuthCtx,
        caller_connection_id: ConnectionId,
    ) -> Result<(), ClientConnectedError> {
        let module = &self.common.info.clone();
        let call_reducer = |tx, params| self.call_reducer_with_tx(tx, params);
        let mut trapped = false;
        let res = call_identity_connected(caller_auth, caller_connection_id, module, call_reducer, &mut trapped);
        self.trapped = trapped;
        res
    }

    pub fn call_allow_file_delete(
        &mut self,
        caller_identity: Identity,
        caller_connection_id: ConnectionId,
        file_ref: FileRef,
    ) -> Result<FileDeleteOutcome, ReducerCallError> {
        let module = &self.common.info.clone();
        let call_reducer = |tx, params| self.call_reducer_with_tx(tx, params);
        let mut trapped = false;
        let res = call_allow_file_delete(
            caller_identity,
            caller_connection_id,
            file_ref,
            module,
            call_reducer,
            &mut trapped,
        );
        self.trapped = trapped;
        res
    }

    pub fn call_identity_disconnected(
        &mut self,
        caller_identity: Identity,
        caller_connection_id: ConnectionId,
    ) -> Result<(), ReducerCallError> {
        let module = &self.common.info.clone();
        let call_reducer = |tx, params| self.call_reducer_with_tx(tx, params);
        let mut trapped = false;
        let res = ModuleHost::call_identity_disconnected_inner(
            caller_identity,
            caller_connection_id,
            module,
            call_reducer,
            &mut trapped,
        );
        self.trapped = trapped;
        res
    }

    pub fn disconnect_client(&mut self, client_id: ClientActorId) -> Result<(), ReducerCallError> {
        let module = &self.common.info.clone();
        let call_reducer = |tx, params| self.call_reducer_with_tx(tx, params);
        let mut trapped = false;
        let res = ModuleHost::disconnect_client_inner(client_id, module, call_reducer, &mut trapped);
        self.trapped = trapped;
        res
    }

    pub fn init_database(
        &mut self,
        program: Program,
        environment: std::collections::BTreeMap<String, String>,
    ) -> anyhow::Result<InitDatabaseResult> {
        let module_def = &self.common.info.clone().module_def;
        let replica_ctx = &self.instance.replica_ctx().clone();
        let call_reducer = |tx, params| self.call_reducer_with_tx_offset(tx, params);
        let (res, trapped) = init_database(replica_ctx, module_def, program, environment, call_reducer);
        self.trapped = trapped;
        res
    }

    pub async fn call_procedure(&mut self, params: CallProcedureParams) -> CallProcedureReturn {
        let (res, trapped) = self.common.call_procedure(params, &mut self.instance).await;
        self.trapped = trapped;
        res
    }

    pub async fn call_http_handler(
        &mut self,
        params: CallHttpHandlerParams,
    ) -> Result<(st_http::Response, Bytes), HttpHandlerCallError> {
        let (res, trapped) = self.common.call_http_handler(params, &mut self.instance).await;
        self.trapped = trapped;
        res
    }

    pub(in crate::host) async fn call_scheduled_procedure(
        &mut self,
        params: ScheduledFunctionParams,
    ) -> CallScheduledFunctionResult {
        let (res, trapped) = self.common.call_scheduled_procedure(params, &mut self.instance).await;
        self.trapped = trapped;
        res
    }

    pub(in crate::host) fn call_scheduled_reducer(
        &mut self,
        params: ScheduledFunctionParams,
    ) -> CallScheduledFunctionResult {
        let (res, trapped) = self.common.call_scheduled_reducer(params, &mut self.instance);
        self.trapped = trapped;
        res
    }

    pub(in crate::host) fn run_idc_callback_and_cleanup(
        &mut self,
        msg: crate::host::idc_actor::DeliveredMessage,
    ) -> anyhow::Result<()> {
        let (result, trapped) = self.common.run_idc_callback_and_cleanup(msg, &mut self.instance);
        self.trapped = trapped;
        result
    }
}

impl<T: WasmInstance> WasmModuleInstance<T> {
    #[tracing::instrument(level = "trace", skip_all)]
    fn call_reducer_with_tx(&mut self, tx: Option<MutTxId>, params: CallReducerParams) -> (ReducerCallResult, bool) {
        let (res, trapped) = self.call_reducer_with_tx_offset(tx, params);
        (res.result, trapped)
    }

    #[tracing::instrument(level = "trace", skip_all)]
    fn call_reducer_with_tx_offset(
        &mut self,
        tx: Option<MutTxId>,
        params: CallReducerParams,
    ) -> (ReducerCallResultWithTxOffset, bool) {
        crate::callgrind_flag::invoke_allowing_callgrind(|| {
            self.common.call_reducer_with_tx(tx, params, &mut self.instance)
        })
    }

    pub fn call_view(&mut self, cmd: ViewCommand) -> ViewCommandResult {
        let (res, trapped) = self.common.handle_cmd(cmd, &mut self.instance);
        self.trapped = trapped;
        res
    }

    pub(in crate::host) fn call_sql(&mut self, cmd: SqlCommand) -> SqlCommandResult {
        let (res, trapped) = self.common.handle_sql_cmd(cmd, &mut self.instance);
        self.trapped = trapped;
        res
    }
}

/// Client disconnection and materialized-view refresh are independent effects.
/// A breaking migration does not remove surviving cached view instances.
struct UpdateEffects {
    refresh_views: bool,
    disconnect_clients: bool,
}

impl UpdateEffects {
    fn after_migration(result: crate::db::update::UpdateResult, tx: &MutTxId) -> Result<Self, DatastoreError> {
        use crate::db::update::UpdateResult;
        Ok(Self {
            refresh_views: matches!(
                result,
                UpdateResult::EvaluateSubscribedViews | UpdateResult::RequiresClientDisconnect
            ) || tx.views_for_refresh()?.next().is_some(),
            disconnect_clients: matches!(result, UpdateResult::RequiresClientDisconnect),
        })
    }

    fn committed(
        &self,
        tx_offset: TransactionOffset,
        durable_offset: Option<crate::host::module_host::DurableOffset>,
    ) -> UpdateDatabaseResult {
        if self.disconnect_clients {
            UpdateDatabaseResult::UpdatePerformedWithClientDisconnect {
                tx_offset,
                durable_offset,
            }
        } else {
            UpdateDatabaseResult::UpdatePerformed {
                tx_offset,
                durable_offset,
            }
        }
    }
}

pub struct InstanceCommon {
    info: Arc<ModuleInfo>,
    energy_monitor: Arc<dyn EnergyMonitor>,
    vm_metrics: AllVmMetrics,
}

impl InstanceCommon {
    pub(crate) fn new(module: &ModuleCommon) -> Self {
        let info = module.info();
        let vm_metrics = AllVmMetrics::new(&info);

        Self {
            info: module.info(),
            vm_metrics,
            energy_monitor: module.energy_monitor(),
        }
    }

    pub(crate) fn info(&self) -> Arc<ModuleInfo> {
        self.info.clone()
    }

    #[tracing::instrument(level = "trace", skip_all)]
    pub(crate) fn update_database<I: WasmInstance>(
        &mut self,
        program: Program,
        old_module_info: Arc<ModuleInfo>,
        policy: MigrationPolicy,
        environment: std::collections::BTreeMap<String, String>,
        inst: &mut I,
    ) -> Result<UpdateDatabaseResult, anyhow::Error> {
        if program.hash == old_module_info.module_hash {
            return self.update_environment(environment, inst).map(Into::into);
        }
        let replica_ctx = inst.replica_ctx().clone();
        let system_logger = replica_ctx.logger.system_logger();
        let stdb = &replica_ctx.relational_db();

        let timestamp = Timestamp::now();

        let plan: MigratePlan = match policy.try_migrate(
            self.info.database_identity,
            old_module_info.module_hash,
            &old_module_info.module_def,
            self.info.module_hash,
            &self.info.module_def,
        ) {
            Ok(plan) => plan,
            Err(e) => {
                return match e {
                    MigrationPolicyError::AutoMigrateFailure(e) => Ok(UpdateDatabaseResult::AutoMigrateError(e.into())),
                    _ => Ok(UpdateDatabaseResult::ErrorExecutingMigration(
                        anyhow::Error::from(e).into(),
                    )),
                }
            }
        };

        let program_hash = program.hash;
        let host_type = HostType::from(program.kind);
        let tx = stdb.begin_mut_tx(IsolationLevel::Serializable, Workload::Internal);
        let (mut tx, _) = stdb.with_auto_rollback(tx, |tx| -> anyhow::Result<()> {
            use spacetimedb_datastore::system_tables::{StModuleFields, ST_MODULE_ID};
            let row = tx
                .iter(ST_MODULE_ID)?
                .next()
                .context("database program is not initialized")?
                .context("failed to load database program")?;
            let current_hash =
                spacetimedb_datastore::system_tables::read_hash_from_col(&row, StModuleFields::ProgramHash)?;
            anyhow::ensure!(
                current_hash == old_module_info.module_hash,
                "database program changed before publication"
            );
            crate::db::environment::replace(stdb, tx, self.info.module_def.environment(), &environment)?;
            stdb.update_program(tx, program)?;
            Ok(())
        })?;
        system_logger.info(&format!("Updated program to {program_hash}"));

        let auth_ctx = AuthCtx::for_current(replica_ctx.database.owner_identity);
        let res = crate::db::update::update_database(stdb, &mut tx, auth_ctx, plan, system_logger);
        let res = match res {
            Ok(update::UpdateStep::Done(res)) => Ok(res),
            Err(e) => Err(e.into()),
            Ok(update::UpdateStep::RunManual(inflight)) => {
                let mut tx_slot = inst.tx_slot();
                let op = MigrationOp {
                    name: inflight.migration_name(),
                    id: inflight.migration_id(),
                    hash: inflight.migration_hash(),
                    timestamp,
                };
                let res;
                (tx, res) = tx_slot.set(tx, || inst.call_migration(op, FunctionBudget::DEFAULT_BUDGET));
                match res.call_result {
                    Ok(()) => inflight
                        .finish(stdb, &mut tx, system_logger)
                        .map_err(MigrationExecutionError::Other),
                    Err(e) => Err(match e {
                        ExecutionError::User(user) => MigrationExecutionError::User(user.into()),
                        ExecutionError::Recoverable(error) | ExecutionError::Trap(error) => error.into(),
                    }),
                }
            }
        };

        match res {
            Err(e) => {
                // TODO: Review log level after migration/user errors can be distinguished from internal database failures.
                match &e {
                    MigrationExecutionError::Other(e) => {
                        log::warn!("Database update failed: {:#} @ {}", e, stdb.database_identity());
                        system_logger.warn(&format!("Database update failed: {e:#}"));
                    }
                    MigrationExecutionError::User(e) => {
                        system_logger.warn(&format!("Database update failed: {e}"));
                    }
                }
                let (_, tx_metrics, reducer) = stdb.rollback_mut_tx(tx);
                stdb.report_mut_tx_metrics(reducer, tx_metrics, None);
                Ok(UpdateDatabaseResult::ErrorExecutingMigration(e))
            }
            Ok(res) => {
                let succeed = |info: Arc<ModuleInfo>,
                               execution_budget_used: FunctionBudget,
                               host_execution_duration: Duration,
                               tx: MutTxId|
                 -> Result<TransactionOffset, DBError> {
                    let event = ModuleEvent {
                        timestamp,
                        caller_identity: info.owner_identity,
                        caller_connection_id: None,
                        function_call: ModuleFunctionCall::update(),
                        status: EventStatus::Committed(DatabaseUpdate::default()),
                        reducer_return_value: None,
                        execution_budget_used,
                        host_execution_duration,
                        request_id: None,
                        timer: None,
                    };
                    let CommitAndBroadcastEventSuccess { tx_offset, .. } =
                        commit_and_broadcast_event(&info.subscriptions, None, event, tx)?;

                    system_logger.info("Database updated");
                    log::info!("Database updated, {} host-type={}", stdb.database_identity(), host_type);
                    Ok(tx_offset)
                };
                let durable_offset = stdb.durable_tx_offset();

                let effects = match UpdateEffects::after_migration(res, &tx) {
                    Ok(effects) => effects,
                    Err(e) => {
                        let (_, tx_metrics, reducer) = stdb.rollback_mut_tx(tx);
                        stdb.report_mut_tx_metrics(reducer, tx_metrics, None);
                        return Ok(UpdateDatabaseResult::ErrorExecutingMigration(
                            anyhow::Error::from(e).into(),
                        ));
                    }
                };
                let res = if effects.refresh_views {
                    // Resolve surviving materializations through the new module,
                    // even when this migration also requires client disconnection.
                    let view_calls = match self.subscribed_view_calls(&tx) {
                        Ok(view_calls) => view_calls,
                        Err(e) => {
                            let (_, tx_metrics, reducer) = stdb.rollback_mut_tx(tx);
                            stdb.report_mut_tx_metrics(reducer, tx_metrics, None);
                            return Ok(UpdateDatabaseResult::ErrorExecutingMigration(e.into()));
                        }
                    };
                    let (out, _, trapped) = self.execute_view_calls(tx, view_calls, inst);
                    tx = out.tx;
                    if trapped || out.outcome != ViewOutcome::Success {
                        let msg = match trapped {
                            true => "Trapped while evaluating views during database update".to_string(),
                            false => format!(
                                "Views evaluation did not complete successfully during database update: {:?}",
                                out.outcome
                            ),
                        };

                        let (_, tx_metrics, reducer) = stdb.rollback_mut_tx(tx);
                        stdb.report_mut_tx_metrics(reducer, tx_metrics, None);
                        UpdateDatabaseResult::ErrorExecutingMigration(anyhow::anyhow!(msg).into())
                    } else {
                        let tx_offset = succeed(self.info.clone(), out.execution_budget_used, out.total_duration, tx)?;
                        effects.committed(tx_offset, durable_offset)
                    }
                } else {
                    let tx_offset = succeed(self.info.clone(), FunctionBudget::ZERO, Duration::ZERO, tx)?;
                    effects.committed(tx_offset, durable_offset)
                };

                Ok(res)
            }
        }
    }

    /// Apply an environment publication using the installed module instance. No
    /// initialization, migration, program replacement, or scheduler restart occurs.
    pub(crate) fn update_environment<I: WasmInstance>(
        &mut self,
        environment: std::collections::BTreeMap<String, String>,
        inst: &mut I,
    ) -> anyhow::Result<UpdateEnvironmentResult> {
        let replica_ctx = inst.replica_ctx().clone();
        let db = replica_ctx.relational_db();
        let tx = db.begin_mut_tx(IsolationLevel::Serializable, Workload::Internal);
        let (tx, _) = db.with_auto_rollback(tx, |tx| -> anyhow::Result<()> {
            use spacetimedb_datastore::system_tables::{read_hash_from_col, StModuleFields, ST_MODULE_ID};
            let row = tx
                .iter(ST_MODULE_ID)?
                .next()
                .context("database program is not initialized")?
                .context("failed to load database program")?;
            anyhow::ensure!(
                read_hash_from_col(&row, StModuleFields::ProgramHash)? == self.info.module_hash,
                "database program changed before publication"
            );
            crate::db::environment::replace(db, tx, self.info.module_def.environment(), &environment)?;
            Ok(())
        })?;
        let view_calls = match self.subscribed_view_calls(&tx) {
            Ok(view_calls) => view_calls,
            Err(e) => {
                let (_, tx_metrics, reducer) = db.rollback_mut_tx(tx);
                db.report_mut_tx_metrics(reducer, tx_metrics, None);
                return Ok(UpdateEnvironmentResult::ErrorExecutingMigration(e));
            }
        };
        let (out, _, trapped) = self.execute_view_calls(tx, view_calls, inst);
        if trapped || out.outcome != ViewOutcome::Success {
            let (_, metrics, reducer) = db.rollback_mut_tx(out.tx);
            db.report_mut_tx_metrics(reducer, metrics, None);
            return Ok(UpdateEnvironmentResult::ErrorExecutingMigration(anyhow::anyhow!(
                "view evaluation failed during environment publication"
            )));
        }
        let event = ModuleEvent {
            timestamp: Timestamp::now(),
            caller_identity: self.info.owner_identity,
            caller_connection_id: None,
            function_call: ModuleFunctionCall::update(),
            status: EventStatus::Committed(DatabaseUpdate::default()),
            reducer_return_value: None,
            execution_budget_used: out.execution_budget_used,
            host_execution_duration: out.total_duration,
            request_id: None,
            timer: None,
        };
        let durable_offset = db.durable_tx_offset();
        let CommitAndBroadcastEventSuccess { tx_offset, .. } =
            commit_and_broadcast_event(&self.info.subscriptions, None, event, out.tx)?;
        Ok(UpdateEnvironmentResult::UpdatePerformed {
            tx_offset,
            durable_offset,
        })
    }

    /// Collect the materialized view instance tracked in view lifecycle state.
    fn subscribed_view_calls(&self, tx: &MutTxId) -> anyhow::Result<Vec<CallViewParams>> {
        collect_subscribed_view_calls(tx, &self.info.module_def, self.info.owner_identity)
    }

    /// Commits the `st_file` row of a file `uploader` uploaded, and its idempotency record if it has one,
    /// refreshing the views that read files.
    ///
    /// Returns whether a view trapped, as reducer calls do.
    pub(crate) fn insert_uploaded_file<I: WasmInstance>(
        &mut self,
        row: spacetimedb_datastore::system_tables::StFileRow,
        upload: Option<spacetimedb_datastore::system_tables::StUploadRow>,
        uploader: Identity,
        inst: &mut I,
    ) -> (anyhow::Result<crate::host::module_host::UploadedFileRecorded>, bool) {
        use crate::host::module_host::UploadedFileRecorded;
        let replica_ctx = inst.replica_ctx().clone();
        let db = replica_ctx.relational_db();
        let timestamp = Timestamp::now();
        let tx = db.begin_mut_tx(IsolationLevel::Serializable, Workload::Internal);
        let inserted = db.with_auto_rollback(
            tx,
            |tx| -> Result<Option<spacetimedb_lib::FileId>, crate::error::DBError> {
                if let Some(upload) = &upload
                    && let Some(file_id) = crate::db::files::record_upload(db, tx, upload, timestamp)?
                {
                    return Ok(Some(file_id));
                }
                crate::db::files::insert_file_row(tx, &row)?;
                Ok(None)
            },
        );
        let tx = match inserted {
            Ok((tx, None)) => tx,
            Ok((tx, Some(file_id))) => {
                // Another attempt with the same key won the race; this one records nothing.
                let (_, metrics, reducer) = db.rollback_mut_tx(tx);
                db.report_mut_tx_metrics(reducer, metrics, None);
                return (Ok(UploadedFileRecorded::KeyAlreadyCompleted { file_id }), false);
            }
            Err(e) => return (Err(e.into()), false),
        };
        // Refresh only the views whose reads this transaction touched, as reducer commits do.
        let (out, _, trapped) = self.call_views_with_tx(tx, uploader, inst, timestamp);
        let failure = match (&out.outcome, trapped) {
            (ViewOutcome::Success, false) => None,
            (ViewOutcome::Failed(message), _) => Some(message.clone()),
            (ViewOutcome::BudgetExceeded, _) => Some("a view ran out of energy".to_owned()),
            (ViewOutcome::Success, true) => Some("a view trapped".to_owned()),
        };
        if let Some(message) = failure {
            let (_, metrics, reducer) = db.rollback_mut_tx(out.tx);
            db.report_mut_tx_metrics(reducer, metrics, None);
            return (Ok(UploadedFileRecorded::ViewFailed { message }), trapped);
        }
        let event = ModuleEvent {
            timestamp,
            caller_identity: uploader,
            caller_connection_id: None,
            function_call: ModuleFunctionCall::update(),
            status: EventStatus::Committed(DatabaseUpdate::default()),
            reducer_return_value: None,
            execution_budget_used: out.execution_budget_used,
            host_execution_duration: out.total_duration,
            request_id: None,
            timer: None,
        };
        let durable_offset = db.durable_tx_offset();
        let tx_offset = match commit_and_broadcast_event(&self.info.subscriptions, None, event, out.tx) {
            Ok(CommitAndBroadcastEventSuccess { tx_offset, .. }) => tx_offset,
            Err(e) => return (Err(e.into()), false),
        };
        (
            Ok(UploadedFileRecorded::Inserted {
                tx_offset,
                durable_offset,
            }),
            false,
        )
    }

    pub(crate) async fn call_procedure<I: WasmInstance>(
        &mut self,
        params: CallProcedureParams,
        inst: &mut I,
    ) -> (CallProcedureReturn, bool) {
        // Resolve authority and type refs from the same canonical flattened ID.
        // A ProcedureDef's local name alone does not identify its host scope.
        let (op, procedure_def, owning_def) =
            ProcedureOp::for_module(&self.info.module_def, &params).expect("validated procedure id should resolve");
        let procedure_name = op.name.clone();
        let CallProcedureParams {
            timestamp,
            caller_identity,
            timer,
            ..
        } = params;

        // TODO(observability): Add tracing spans, energy, metrics?
        // These will require further thinking once we implement procedure suspend/resume,
        // and so are not worth doing yet.

        let energy_fingerprint = FunctionFingerprint {
            module_hash: self.info.module_hash,
            module_identity: self.info.owner_identity,
            caller_identity,
            function_name: &procedure_def.name,
        };

        // TODO(procedure-energy): replace with call to separate function `procedure_budget`.
        let budget = self.energy_monitor.reducer_budget(&energy_fingerprint);

        let (result, tx_offset) = inst.call_procedure(op, budget).await;

        let ProcedureExecuteResult {
            stats:
                ExecutionStats {
                    // TODO(procedure-energy): Do something with timing and energy.
                    ..
                },
            call_result,
        } = result;

        let trapped = call_result.is_err();

        let result = match call_result {
            Err(err) => {
                inst.log_traceback("procedure", &procedure_def.name, &err);

                WORKER_METRICS
                    .wasm_instance_errors
                    .with_label_values(&self.info.database_identity, &self.info.module_hash, &procedure_name)
                    .inc();

                // TODO(procedure-energy):
                // if energy.remaining.get() == 0 {
                //     return Err(ProcedureCallError::OutOfEnergy);
                // } else
                {
                    Err(ProcedureCallError::InternalError(format!("{err:#}")))
                }
            }
            Ok(return_val) => {
                let return_type = &procedure_def.return_type;
                let seed = spacetimedb_sats::WithTypespace::new(owning_def.typespace(), return_type);
                seed.deserialize(bsatn::Deserializer::new(&mut &return_val[..]))
                    .map_err(|err| ProcedureCallError::InternalError(format!("{err}")))
                    .map(|return_val| ProcedureCallResult {
                        return_val,
                        execution_duration: timer.map(|timer| timer.elapsed()).unwrap_or_default(),
                        start_timestamp: timestamp,
                    })
            }
        };

        (CallProcedureReturn { result, tx_offset }, trapped)
    }

    pub(crate) async fn call_http_handler<I: WasmInstance>(
        &mut self,
        params: CallHttpHandlerParams,
        inst: &mut I,
    ) -> (Result<(st_http::Response, Bytes), HttpHandlerCallError>, bool) {
        let CallHttpHandlerParams {
            timestamp,
            caller_auth,
            handler_id,
            request,
            request_body,
        } = params;

        let Some(handler_def) = self.info.module_def.get_http_handler_by_id(handler_id) else {
            return (Err(HttpHandlerCallError::NoSuchHandler), false);
        };
        let handler_name = &handler_def.name;

        let request_bytes = match bsatn::to_vec(&request) {
            Ok(bytes) => bytes.into(),
            Err(err) => {
                return (
                    Err(HttpHandlerCallError::InternalError(format!(
                        "failed to serialize request: {err}"
                    ))),
                    false,
                )
            }
        };

        let op = HttpHandlerOp {
            id: handler_id,
            name: handler_name.clone().into(),
            caller_identity: caller_auth.identity,
            caller_jwt_payload: caller_auth.jwt_payload.unwrap_or_default(),
            timestamp,
            request_bytes,
            request_body_bytes: request_body,
        };

        let energy_fingerprint = FunctionFingerprint {
            module_hash: self.info.module_hash,
            module_identity: self.info.owner_identity,
            caller_identity: self.info.owner_identity,
            function_name: handler_name,
        };

        let budget = self.energy_monitor.reducer_budget(&energy_fingerprint);

        let (result, _tx_offset) = inst.call_http_handler(op, budget).await;

        let HttpHandlerExecuteResult {
            stats:
                ExecutionStats {
                    // TODO(http-handler-energy): Do something with timing and energy.
                    ..
                },
            call_result,
        } = result;

        let trapped = call_result.is_err();

        let result = match call_result {
            Err(err) => {
                inst.log_traceback("http handler", handler_name, &err);
                WORKER_METRICS
                    .wasm_instance_errors
                    .with_label_values(&self.info.database_identity, &self.info.module_hash, handler_name)
                    .inc();
                Err(HttpHandlerCallError::InternalError(format!("{err}")))
            }
            Ok((response_bytes, response_body)) => bsatn::from_slice::<st_http::Response>(&response_bytes[..])
                .map(|response| (response, response_body))
                .map_err(|err| HttpHandlerCallError::InternalError(format!("{err}"))),
        };

        (result, trapped)
    }

    /// Execute a reducer.
    ///
    /// If `Some` [`MutTxId`] is supplied, the reducer is called within the
    /// context of this transaction. Otherwise, a fresh transaction is started.
    ///
    /// **Note** that the transaction is committed or rolled back by this method
    /// depending on the outcome of the reducer call.
    //
    // TODO(kim): This should probably change in the future. The reason it is
    // not straightforward is that the returned [`UpdateStatus`] is constructed
    // from transaction data in the [`UpdateStatus::Committed`] (i.e. success)
    // case.
    //
    /// The method also performs various measurements and records energy usage,
    /// as well as broadcasting a [`ModuleEvent`] containing information about
    /// the outcome of the call.
    ///
    /// The `bool` in the return type signifies whether there was an "outer error".
    /// For WASM, this should be interpreted as a trap occurring.
    pub(crate) fn call_reducer_with_tx<I: WasmInstance>(
        &mut self,
        tx: Option<MutTxId>,
        params: CallReducerParams,
        inst: &mut I,
    ) -> (ReducerCallResultWithTxOffset, bool) {
        self.call_reducer_with_tx_inner(tx, params, inst, None::<ReducerSuccessAction>)
    }

    pub(crate) fn call_reducer_with_success_action<I: WasmInstance>(
        &mut self,
        tx: Option<MutTxId>,
        params: CallReducerParams,
        inst: &mut I,
        on_success: impl FnOnce(&mut MutTxId, &Option<Bytes>) -> anyhow::Result<()>,
    ) -> (ReducerCallResultWithTxOffset, bool) {
        self.call_reducer_with_tx_inner(tx, params, inst, Some(on_success))
    }

    /// Execute the next IDC delivery or return its previously recorded outcome.
    /// Failed execution is rolled back before recording its outcome in a new transaction.
    /// The boolean reports an execution trap, even if recording the failure also fails.
    pub(in crate::host) fn call_idc_reducer<I: WasmInstance>(
        &mut self,
        params: CallReducerParams,
        delivery: IdcMessageParams,
        inst: &mut I,
        on_success: ReducerSuccessAction,
    ) -> (Result<IdcReducerCallOutcome, IdcDeliveryFailure>, bool) {
        let db = inst.replica_ctx().relational_db();
        let workload = Workload::Reducer(ReducerContext {
            name: self.info.module_def.reducer_by_id(params.reducer_id).name.clone(),
            caller_identity: params.caller_identity,
            caller_connection_id: params.caller_connection_id,
            timestamp: params.timestamp,
            arg_bsatn: params.args.get_bsatn().clone(),
        });
        let tx = db.begin_mut_tx(IsolationLevel::Serializable, workload);
        let tx = match ModuleHost::check_idc_delivery(db, tx, delivery) {
            Ok(ControlFlow::Continue(tx)) => tx,
            Ok(ControlFlow::Break(outcome)) => return (Ok(outcome), false),
            Err(error) => return (Err(error), false),
        };

        // Keep the sequence check, reducer writes, and success hook in one transaction.
        let (attempt, trapped) = self.call_reducer_with_success_action(Some(tx), params, inst, on_success);
        let (status, payload) = match &attempt.result.outcome {
            ReducerOutcome::Committed => return (Ok(IdcReducerCallOutcome::Recorded(attempt)), trapped),
            ReducerOutcome::Failed(error) => (StInboundMsgResultStatus::Err, Bytes::copy_from_slice(error.as_bytes())),
            ReducerOutcome::BudgetExceeded => (
                StInboundMsgResultStatus::BudgetExceeded,
                Bytes::from_static(b"Module energy budget exhausted."),
            ),
        };

        // Execution rolled back. Record the failure in a new transaction, checking
        // for a competing outcome before writing. Recorded always means a persisted outcome.
        let db = inst.replica_ctx().relational_db();
        let recorded = ModuleHost::record_idc_terminal_error(db, delivery, status, payload);
        let outcome = recorded.map(|outcome| match outcome {
            IdcReducerCallOutcome::Recorded(recorded) => {
                // Use this attempt's result and metrics with the failure commit's offset.
                IdcReducerCallOutcome::Recorded(ReducerCallResultWithTxOffset {
                    result: attempt.result,
                    tx_offset: recorded.tx_offset,
                })
            }
            // Another request won after rollback. Return its outcome unchanged.
            other => other,
        });
        (outcome, trapped)
    }

    fn call_reducer_with_tx_inner<I: WasmInstance>(
        &mut self,
        tx: Option<MutTxId>,
        params: CallReducerParams,
        inst: &mut I,
        on_success: Option<impl FnOnce(&mut MutTxId, &Option<Bytes>) -> anyhow::Result<()>>,
    ) -> (ReducerCallResultWithTxOffset, bool) {
        let CallReducerParams {
            timestamp,
            caller_identity,
            caller_connection_id,
            client,
            request_id,
            reducer_id,
            args,
            timer,
        } = params;
        let caller_connection_id_opt = (caller_connection_id != ConnectionId::ZERO).then_some(caller_connection_id);

        let replica_ctx = inst.replica_ctx();
        let stdb = replica_ctx.relational_db();
        let info = self.info.clone();
        let reducer_def = info.module_def.reducer_by_id(reducer_id);
        let reducer_name = &reducer_def.name;

        // Do some `with_label_values`.
        // TODO(perf, centril): consider caching this.
        let _outer_span = start_call_function_span(reducer_name, &caller_identity, caller_connection_id_opt);

        let op = ReducerOp {
            id: reducer_id,
            name: reducer_name,
            caller_identity: &caller_identity,
            caller_connection_id: &caller_connection_id,
            timestamp,
            args: &args,
        };

        let workload = Workload::Reducer(ReducerContext::from(op.clone()));
        let tx = tx.unwrap_or_else(|| stdb.begin_mut_tx(IsolationLevel::Serializable, workload));
        let mut tx_slot = inst.tx_slot();

        let vm_metrics = self.vm_metrics.get_for_reducer_id(reducer_id);
        let _guard = vm_metrics.timer_guard_for_reducer_plus_query(tx.timer);

        let (mut tx, result) = tx_slot.set(tx, || {
            self.call_function(caller_identity, reducer_name, |budget| inst.call_reducer(op, budget))
        });

        // Report execution metrics on each reducer call.
        vm_metrics.report(&result.stats);

        // An outer error occurred.
        // This signifies a logic error in the module rather than a properly
        // handled bad argument from the caller of a reducer.
        // For WASM, this will be interpreted as a trap
        // and that the instance must be discarded.
        // However, that does not necessarily apply to e.g., V8.
        let trapped = matches!(result.call_result, Err(ExecutionError::Trap(_)));

        let (mut status, mut reducer_return_value) = match result.call_result {
            Err(ExecutionError::Recoverable(err) | ExecutionError::Trap(err)) => {
                inst.log_traceback("reducer", reducer_name, &err);

                (
                    self.handle_outer_error(inst.replica_ctx(), &result.stats, reducer_name, &err),
                    None,
                )
            }
            Err(ExecutionError::User(err)) => {
                log_reducer_error(
                    inst.replica_ctx(),
                    timestamp,
                    reducer_name,
                    &err,
                    &self.info.module_hash,
                );
                (EventStatus::FailedUser(err.into()), None)
            }
            // We haven't actually committed yet - `commit_and_broadcast_event` will commit
            // for us and replace this with the actual database update.
            Ok(return_value) => {
                // If this is an OnDisconnect lifecycle event, remove the client from st_clients.
                // We handle OnConnect events before running the reducer.
                let res = match reducer_def.lifecycle {
                    Some(Lifecycle::OnDisconnect) => {
                        tx.delete_st_client(caller_identity, caller_connection_id, info.database_identity)
                    }
                    _ => Ok(()),
                };
                match res {
                    Ok(()) => (EventStatus::Committed(DatabaseUpdate::default()), return_value),
                    Err(err) => {
                        let err = err.to_string();
                        log_reducer_error(
                            inst.replica_ctx(),
                            timestamp,
                            reducer_name,
                            &err,
                            &self.info.module_hash,
                        );
                        (EventStatus::FailedInternal(err), None)
                    }
                }
            }
        };

        // Views must see the hook's writes as well as the reducer's. A failure in
        // either the hook or view execution rolls back all of these changes.
        if matches!(status, EventStatus::Committed(_))
            && let Some(on_success) = on_success
            && let Err(err) = on_success(&mut tx, &reducer_return_value)
        {
            status = EventStatus::FailedInternal(err.to_string());
        }

        // Only re-evaluate and update views if the reducer and success hook succeeded.
        let (out, n_views_evaluated, trapped) = if !trapped && matches!(status, EventStatus::Committed(_)) {
            self.call_views_with_tx(tx, caller_identity, inst, timestamp)
        } else {
            (ViewCallResult::default(tx), 0, trapped)
        };

        // Account for view execution in reducer reporting metrics

        vm_metrics.report_view_refreshed(n_views_evaluated);

        let status = match out.outcome {
            ViewOutcome::BudgetExceeded => EventStatus::OutOfEnergy,
            ViewOutcome::Failed(err) => EventStatus::FailedInternal(err),
            ViewOutcome::Success => status,
        };
        if !matches!(status, EventStatus::Committed(_)) {
            reducer_return_value = None;
        }

        let execution_budget_used = result.stats.execution_budget_used();
        let total_duration = result.stats.total_duration();

        let event = ModuleEvent {
            timestamp,
            caller_identity,
            caller_connection_id: caller_connection_id_opt,
            function_call: ModuleFunctionCall {
                reducer: Some(reducer_name.clone()),
                reducer_id,
                args,
            },
            status,
            reducer_return_value,
            execution_budget_used,
            // Note: this is not counting view work.
            host_execution_duration: total_duration,
            request_id,
            timer,
        };
        let (outcome, tx_offset) = match commit_and_broadcast_event(&info.subscriptions, client, event, out.tx) {
            Ok(committed) => (ReducerOutcome::from(&committed.event.status), committed.tx_offset),
            Err(error) => {
                // Failed commits have no offset, but the result type requires a receiver.
                // Dropping the sender closes the channel. Failed calls skip the durability wait.
                // TODO: Make ReducerCallResultWithTxOffset::tx_offset optional so failed
                // commits can return None instead of creating a closed channel.
                let (sender, receiver) = tokio::sync::oneshot::channel();
                drop(sender);
                (
                    ReducerOutcome::from(&EventStatus::FailedInternal(
                        memory_budget_error_message(&error).unwrap_or_else(|| error.to_string()),
                    )),
                    receiver,
                )
            }
        };

        let res = ReducerCallResult {
            outcome,
            execution_budget_used,
            execution_duration: total_duration,
        };

        (ReducerCallResultWithTxOffset { result: res, tx_offset }, trapped)
    }

    fn handle_outer_error(
        &mut self,
        replica_ctx: &ReplicaContext,
        stats: &ExecutionStats,
        function_name: &str,
        error: &anyhow::Error,
    ) -> EventStatus {
        WORKER_METRICS
            .wasm_instance_errors
            .with_label_values(&self.info.database_identity, &self.info.module_hash, function_name)
            .inc();

        if stats.energy.remaining.get() == 0 {
            let message = format!(
                "aborted after {:.2?}: reached the maximum CPU usage allowed per call",
                stats.timings.total_duration
            );
            let record = database_logger::Record {
                ts: InstanceEnv::now_for_logging(),
                function: Some(function_name),
                ..database_logger::Record::injected(&message)
            };
            replica_ctx.logger.write(database_logger::LogLevel::Error, &record, &());
            EventStatus::OutOfEnergy
        } else {
            EventStatus::FailedInternal(
                memory_budget_error_message(error.as_ref())
                    .unwrap_or_else(|| "The instance encountered a fatal error.".into()),
            )
        }
    }

    /// Calls a function (reducer, view) and performs energy monitoring.
    fn call_function<F, R: AsRef<ExecutionStats>>(
        &mut self,
        caller_identity: Identity,
        function_name: &str,
        vm_call_function: F,
    ) -> R
    where
        F: FnOnce(FunctionBudget) -> R,
    {
        let energy_fingerprint = FunctionFingerprint {
            module_hash: self.info.module_hash,
            module_identity: self.info.owner_identity,
            caller_identity,
            function_name,
        };
        let budget = self.energy_monitor.reducer_budget(&energy_fingerprint);

        let function_span = start_run_function_span(budget);

        let result = vm_call_function(budget);

        let stats: &ExecutionStats = result.as_ref();
        let execution_budget_used = stats.energy.used();
        let timings = &stats.timings;

        self.energy_monitor
            .record_reducer(&energy_fingerprint, execution_budget_used, timings.total_duration);

        maybe_log_long_running_function(function_name, timings.total_duration);

        function_span
            .record("timings.total_duration", tracing::field::debug(timings.total_duration))
            .record("energy.used", tracing::field::debug(execution_budget_used));

        result
    }

    pub(crate) fn handle_cmd<I: WasmInstance>(&mut self, cmds: ViewCommand, inst: &mut I) -> (ViewCommandResult, bool) {
        let info = self.info.clone();
        let error_target = cmds.error_target();
        let mut inst = RefInstance {
            instance: inst,
            common: self,
        };
        let (res, trapped) = match cmds {
            ViewCommand::AddSingleSubscription {
                sender,
                auth,
                request,
                _timer: timer,
            } => match info
                .subscriptions
                .add_single_subscription_with_instance(&mut inst, sender, auth, request, timer, None)
            {
                Ok((metrics, trapped)) => (Ok(metrics), trapped),
                Err(err) => (Err(err), false),
            },
            ViewCommand::AddLegacySubscription {
                sender,
                auth,
                subscribe,
                _timer: timer,
            } => match info
                .subscriptions
                .add_legacy_subscriber_with_instance(&mut inst, sender, auth, subscribe, timer, None)
            {
                Ok((metrics, trapped)) => (Ok(Some(metrics)), trapped),
                Err(err) => (Err(err), false),
            },
            ViewCommand::AddSubscriptionV2 {
                sender,
                auth,
                request,
                _timer: timer,
            } => match info
                .subscriptions
                .add_v2_subscription_with_instance(&mut inst, sender, auth, request, timer, None)
            {
                Ok((metrics, trapped)) => (Ok(metrics), trapped),
                Err(err) => (Err(err), false),
            },
            ViewCommand::AddBatchSubscription {
                sender,
                auth,
                request,
                _timer: timer,
            } => match info
                .subscriptions
                .add_batch_subscription_with_instance(&mut inst, sender, auth, request, timer, None)
            {
                Ok((metrics, trapped)) => (Ok(metrics), trapped),
                Err(err) => (Err(err), false),
            },
            ViewCommand::RemoveSingleSubscription {
                sender,
                auth,
                request,
                timer,
            } => (
                info.subscriptions
                    .remove_single_subscription(sender, auth, request, timer),
                false,
            ),
            ViewCommand::RemoveSubscriptionV2 {
                sender,
                auth,
                request,
                timer,
            } => match info
                .subscriptions
                .remove_v2_subscription_with_instance(&mut inst, sender, auth, request, timer, None)
            {
                Ok((metrics, trapped)) => (Ok(metrics), trapped),
                Err(err) => (Err(err), false),
            },
            ViewCommand::RemoveMultiSubscription {
                sender,
                auth,
                request,
                timer,
            } => (
                info.subscriptions
                    .remove_multi_subscription(sender, auth, request, timer),
                false,
            ),
            ViewCommand::AddMultiSubscription {
                sender,
                auth,
                request,
                _timer: timer,
            } => match info
                .subscriptions
                .add_multi_subscription_with_instance(&mut inst, sender, auth, request, timer, None)
            {
                Ok((metrics, trapped)) => (Ok(metrics), trapped),
                Err(err) => (Err(err), false),
            },
        };
        if let Err(err) = &res {
            error_target.send(&info.subscriptions, err);
        }
        (res, trapped)
    }

    pub(in crate::host) fn handle_sql_cmd<I: WasmInstance>(
        &mut self,
        cmd: SqlCommand,
        inst: &mut I,
    ) -> (SqlCommandResult, bool) {
        let mut inst = RefInstance {
            instance: inst,
            common: self,
        };
        let SqlCommand {
            db,
            sql_text,
            auth,
            subs,
        } = cmd;
        let mut head = vec![];
        let res = run_with_instance(&mut inst, db, sql_text, auth, subs, &mut head);

        match res {
            Ok((result, trapped)) => (
                SqlCommandResult {
                    result: Ok(result),
                    head,
                },
                trapped,
            ),
            Err(err) => (SqlCommandResult { result: Err(err), head }, false),
        }
    }

    /// Executes a view and materializes its result,
    /// deleting any previously materialized rows.
    ///
    /// Similar to [`Self::call_reducer_with_tx`], but for views.
    /// However, unlike [`Self::call_reducer_with_tx`],
    /// it mutates a previously allocated [`MutTxId`] and returns it.
    /// It does not commit the transaction.
    pub(crate) fn call_view_with_tx<I: WasmInstance>(
        &mut self,
        tx: MutTxId,
        params: CallViewParams,
        inst: &mut I,
    ) -> (ViewCallResult, bool) {
        let compute_start = std::time::Instant::now();
        let CallViewParams {
            view_name,
            view_id,
            table_id,
            fn_ptr,
            caller,
            sender,
            args,
            view_call,
            row_type,
            timestamp,
            view_typespace,
        } = params;

        let _outer_span = start_call_function_span(&view_name, &caller, None);

        let mut tx_slot = inst.tx_slot();
        let (mut tx, result) = tx_slot.set(tx, || {
            self.call_function(caller, &view_name, |budget| match sender {
                Some(sender) => inst.call_view(
                    ViewOp {
                        name: &view_name,
                        view_id,
                        table_id,
                        fn_ptr,
                        sender: &sender,
                        args: &args,
                        view_call: &view_call,
                        timestamp,
                    },
                    budget,
                ),
                None => inst.call_view_anon(
                    AnonymousViewOp {
                        name: &view_name,
                        view_id,
                        table_id,
                        fn_ptr,
                        args: &args,
                        view_call: &view_call,
                        timestamp,
                    },
                    budget,
                ),
            })
        });

        // Report execution metrics on each view call.
        self.vm_metrics
            .get_for_view_id(view_id, &self.info.database_identity, &view_name)
            .report(&result.stats);

        let trapped = matches!(result.call_result, Err(ExecutionError::Trap(_)));

        let outcome: ViewOutcome = match (result.call_result, sender) {
            (Err(ExecutionError::Recoverable(err) | ExecutionError::Trap(err)), _) => {
                inst.log_traceback("view", &view_name, &err);
                self.handle_outer_error(inst.replica_ctx(), &result.stats, &view_name, &err)
                    .into()
            }
            // TODO: maybe do something else with user errors?
            (Err(ExecutionError::User(err)), _) => {
                let err = anyhow::anyhow!(err);
                inst.log_traceback("view", &view_name, &err);
                self.handle_outer_error(inst.replica_ctx(), &result.stats, &view_name, &err)
                    .into()
            }
            (Ok(raw), _) => {
                // This is wrapped in a closure to simplify error handling.
                let outcome: Result<ViewOutcome, anyhow::Error> = (|| {
                    let result = ViewResult::from_return_data(raw).context("Error parsing view result")?;
                    let row_product_type = view_typespace
                        .resolve(row_type)
                        .resolve_refs()?
                        .into_product()
                        .map_err(|_| anyhow!("Error resolving row type for view"))?;

                    let rows = match result {
                        ViewResult::Rows(bytes) => deserialize_view_rows(row_type, bytes, &view_typespace)
                            .context("Error deserializing rows returned by view".to_string())?,
                        ViewResult::RawSql(query) => self
                            .run_query_for_view(&mut tx, &query, &row_product_type, &view_call)
                            .context("Error executing raw SQL returned by view".to_string())?,
                    };

                    let replica_ctx = inst.replica_ctx();
                    let stdb = replica_ctx.relational_db();
                    stdb.materialize_view_call(&mut tx, table_id, view_call, rows)
                        .context("Error materializing view")?;

                    Ok(ViewOutcome::Success)
                })();
                match outcome {
                    Ok(outcome) => outcome,
                    Err(err) => {
                        // TODO: Review log level after guest view errors can be distinguished from materialization failures.
                        log::warn!("Error materializing view `{view_name}`: {err:?}");
                        ViewOutcome::Failed(format!("Error materializing view `{view_name}`: {err}"))
                    }
                }
            }
        };

        let total_time = compute_start.elapsed();
        // Report execution metrics on each view call.
        self.vm_metrics
            //.get_for_view_id(view_id, &self.info.database_identity, &view_name)
            .get_for_view_id2(view_id, &self.info.database_identity, &view_name)
            .report(&ViewExecutionStats {
                call_duration: result.stats.total_duration(),
                total_duration: total_time,
            });

        let res = ViewCallResult {
            outcome,
            tx,
            execution_budget_used: result.stats.execution_budget_used(),
            total_duration: total_time,
            abi_duration: result.stats.abi_duration(),
            call_duration: result.stats.total_duration(),
        };

        (res, trapped)
    }

    /// Compiles and runs a query that was returned from a view.
    /// This tracks read dependencies for the view.
    /// Note that this doesn't modify the resulting rows in any way.
    fn run_query_for_view(
        &self,
        tx: &mut MutTxId,
        the_query: &str,
        expected_row_type: &ProductType,
        call_info: &ViewCallInfo,
    ) -> anyhow::Result<Vec<ProductValue>> {
        run_query_for_view(tx, the_query, expected_row_type, call_info, self.info.database_identity)
    }
    /// A [`MutTxId`] knows which views must be updated (re-evaluated).
    /// This method re-evaluates them and updates their backing tables.
    /// Returns an overall result, the number of views evaluated, and whether any call trapped.
    /// The caller should use the number of views evaluated to increment the metric `view_calls_triggered`.
    pub(crate) fn call_views_with_tx<I: WasmInstance>(
        &mut self,
        tx: MutTxId,
        caller: Identity,
        inst: &mut I,
        timestamp: Timestamp,
    ) -> (ViewCallResult, u32, bool) {
        let mut instance = RefInstance {
            common: self,
            instance: inst,
        };
        ModuleHost::call_views_with_tx_at(tx, &mut instance, caller, timestamp)
    }

    /// Refresh views for an internal transaction, then commit and broadcast its changes.
    /// A failed refresh rolls back the transaction. The boolean reports whether the instance trapped.
    pub(crate) fn refresh_views_then_commit_and_broadcast(
        &mut self,
        tx: MutTxId,
        inst: &mut impl WasmInstance,
    ) -> (anyhow::Result<()>, bool) {
        let timestamp = Timestamp::now();
        let (view_result, _n_evaluated, trapped) =
            self.call_views_with_tx(tx, self.info.database_identity, inst, timestamp);
        let mut status = match view_result.outcome {
            ViewOutcome::Success => EventStatus::Committed(DatabaseUpdate::default()),
            ViewOutcome::Failed(err) => EventStatus::FailedInternal(err),
            ViewOutcome::BudgetExceeded => EventStatus::OutOfEnergy,
        };
        if trapped && matches!(status, EventStatus::Committed(_)) {
            status = EventStatus::FailedInternal("The instance encountered a fatal error.".into());
        }

        // The commit helper returns Ok after rolling back a failed event.
        // Preserve the view failure so callers do not mistake rollback for a successful commit.
        let outcome = match &status {
            EventStatus::Committed(_) => Ok(()),
            status => Err(anyhow!("view refresh failed: {status:?}")),
        };
        let event = ModuleEvent {
            timestamp,
            caller_identity: self.info.database_identity,
            caller_connection_id: None,
            function_call: ModuleFunctionCall::default(),
            status,
            reducer_return_value: None,
            // No reducer ran for this internal transaction.
            execution_budget_used: FunctionBudget::ZERO,
            host_execution_duration: Duration::ZERO,
            request_id: None,
            timer: None,
        };

        let result = self
            .info
            .subscriptions
            .commit_and_broadcast_event(None, event, view_result.tx)
            .map(|_| ())
            .map_err(anyhow::Error::from)
            .and(outcome);
        (result, trapped)
    }

    /// Executes view calls and accumulate results.
    /// Returns early if any call traps or fails.
    fn execute_view_calls<I: WasmInstance>(
        &mut self,
        tx: MutTxId,
        view_calls: Vec<CallViewParams>,
        inst: &mut I,
    ) -> (ViewCallResult, u32, bool) {
        let mut out = ViewCallResult::default(tx);
        let mut trapped = false;
        let mut num_views_evaluated = 0;

        for params in view_calls {
            num_views_evaluated += 1;
            let (result, call_trapped) = self.call_view_with_tx(out.tx, params, inst);

            out.tx = result.tx;
            out.outcome = result.outcome;
            out.execution_budget_used += result.execution_budget_used;
            out.total_duration += result.total_duration;
            out.abi_duration += result.abi_duration;

            trapped = trapped || call_trapped;

            // Terminate early if execution failed
            if trapped || !matches!(out.outcome, ViewOutcome::Success) {
                break;
            }
        }

        (out, num_views_evaluated, trapped)
    }

    /// Empty the system tables tracking clients without running any lifecycle reducers.
    pub(crate) fn clear_all_clients(&self) -> anyhow::Result<()> {
        self.info.relational_db().clear_all_clients().map_err(Into::into)
    }

    pub(crate) async fn call_scheduled_procedure<I: WasmInstance>(
        &mut self,
        params: ScheduledFunctionParams,
        inst: &mut I,
    ) -> (CallScheduledFunctionResult, bool) {
        crate::host::scheduler::call_scheduled_procedure(&self.info.clone(), params, self, inst).await
    }

    pub(crate) fn call_scheduled_reducer<I: WasmInstance>(
        &mut self,
        params: ScheduledFunctionParams,
        inst: &mut I,
    ) -> (CallScheduledFunctionResult, bool) {
        crate::host::scheduler::call_scheduled_reducer(&self.info.clone(), params, self, inst)
    }

    pub(in crate::host) fn run_idc_callback_and_cleanup<I: WasmInstance>(
        &mut self,
        msg: crate::host::idc_actor::DeliveredMessage,
        inst: &mut I,
    ) -> (anyhow::Result<()>, bool) {
        crate::host::idc_actor::run_callback_and_cleanup(&self.info.clone(), msg, self, inst)
    }
}

fn collect_subscribed_view_calls(
    tx: &MutTxId,
    module_def: &ModuleDef,
    owner_identity: Identity,
) -> Result<Vec<CallViewParams>, anyhow::Error> {
    let mut view_calls = Vec::new();

    for (prefix, owning_def, view) in module_def.all_views_with_prefix() {
        let ViewDef {
            name: local_name,
            is_anonymous,
            product_type_ref,
            ..
        } = view;

        // Full namespaced canonical name: matches both the st_view registration
        // (create_view / create_view_with_prefix) and `view_by_name_with_global_fn_ptr`.
        let view_name = prefix.join(local_name.clone());

        let (global_fn_ptr, _, _) = module_def
            .view_by_name_with_global_fn_ptr(&view_name)
            .ok_or_else(|| anyhow::anyhow!("view {} not found in module_def", view_name))?;

        let st_view = tx
            .view_from_name(&view_name)?
            .ok_or_else(|| anyhow::anyhow!("view {} not found in database", view_name))?;

        let view_id = st_view.view_id;
        let table_id = st_view
            .table_id
            .ok_or_else(|| anyhow::anyhow!("view {} does not have a backing table in database", view_name))?;
        let subs = tx.materialized_view_instances_for_view(view_id);
        let view_typespace = Arc::new(owning_def.typespace().clone());

        if *is_anonymous {
            if subs.is_empty() {
                continue;
            }
            // Each anonymous instance is keyed by its args, so each needs its own call.
            for (view_call, sub) in subs {
                let ViewInstanceArgs::Anonymous { args } = sub else {
                    continue;
                };
                view_calls.push(CallViewParams {
                    view_name: view_name.clone(),
                    view_id,
                    table_id,
                    fn_ptr: global_fn_ptr,
                    caller: owner_identity,
                    sender: None,
                    args: FunctionArgs::from_view_args(&args).into_tuple_for_def(owning_def, view)?,
                    view_call,
                    row_type: *product_type_ref,
                    timestamp: Timestamp::now(),
                    view_typespace: view_typespace.clone(),
                });
            }
            continue;
        }

        for (view_call, sub) in subs {
            let ViewInstanceArgs::Sender { sender: identity, args } = sub else {
                continue;
            };
            view_calls.push(CallViewParams {
                view_name: view_name.clone(),
                view_id,
                table_id,
                fn_ptr: global_fn_ptr,
                caller: owner_identity,
                sender: Some(identity),
                args: FunctionArgs::from_view_args(&args).into_tuple_for_def(owning_def, view)?,
                view_call,
                row_type: *product_type_ref,
                timestamp: Timestamp::now(),
                view_typespace: view_typespace.clone(),
            });
        }
    }

    Ok(view_calls)
}

/// Pre-fetched VM metrics counters for all reducers and views in a module.
/// Anonymous views have lazily fetched metrics counters.
struct AllVmMetrics {
    // We use a `Vec` here as the number of reducers + views
    // will likely be lower than e.g., 128, which would take up a page (4096 / 32).
    // TODO(perf, centril): Define a `VecMapWithFallback<N>`
    // that falls back to `HashMap` when exceeding `N` entries.
    // This could be useful elsewhere for e.g., TableId => X maps and similar.
    reducer_counters: Vec<VmMetrics>,
    num_reducers: u32,

    view_metrics: HashMap<ViewId, ViewMetrics>,
}

impl AllVmMetrics {
    /// Pre-fetch all vm metrics counters for the module in `info`.
    fn new(info: &ModuleInfo) -> Self {
        // These are the reducers:
        let def = &info.module_def;
        let reducers = def.reducer_ids_and_defs();
        let num_reducers = reducers.len() as u32;
        let reducers = reducers.into_iter().map(|(_, def)| def.name());

        // Pre-fetch the metrics for both:
        let reducer_counters = reducers
            .map(|name| VmMetrics::new(&info.database_identity, name))
            .collect();

        // View metrics will be lazily fetched, as they are not always called.
        Self {
            reducer_counters,
            num_reducers,
            view_metrics: HashMap::new(),
        }
    }

    #[inline]
    fn get_for_index(&self, index: u32) -> Option<VmMetrics> {
        self.reducer_counters.get(index as usize).cloned()
    }

    /// Returns the vm metrics counters for `id`,
    /// or panics if `id` was not pre-fetched in [`AllVmMetrics::new`].
    #[inline]
    fn get_for_reducer_id(&self, id: ReducerId) -> VmMetrics {
        self.get_for_index(id.0)
            .expect("all counters for reducers should've been pre-fetched")
    }

    // Returns the view metrics for `id`.
    fn get_for_view_id2(&mut self, id: ViewId, identity: &Identity, name: &str) -> ViewMetrics {
        self.view_metrics
            .entry(id)
            .or_insert_with(|| ViewMetrics::new(identity, name))
            .clone()
    }

    /// Returns the vm metrics counters for `id`,
    /// or panics if `id` was not pre-fetched in [`AllVmMetrics::new`].
    ///
    /// TODO: delete these. This version is using reducer stats, which is very confusing.
    /// I'm leaving this in place for now because I need to figure out if this matters for
    /// billing or the website dashboard. (jsdt 2026-07-15)
    #[inline]
    fn get_for_view_id(&self, id: ViewId, identity: &Identity, name: &str) -> VmMetrics {
        // Cosunters for the first view starts after counters for the last reducer.
        self.get_for_index(self.num_reducers + id.0)
            // For anonymous views, the `id` doesn't have pre-fetched counters available.
            // Reducers shouldn't have to pay for adding an `Option` layer in the map,
            // which would be necessary due to `id`s being random here,
            // so just create `VmMetrics` on the fly instead.
            // TODO(perf, centril): We could ostensibly add another map for anonymous views,
            // but this doesn't seem to be a pressing performance concern at the moment.
            .unwrap_or_else(|| VmMetrics::new(identity, name))
    }
}

#[derive(Clone)]
struct ViewMetrics {
    // Counts the time calling the user-defined function.
    call_duration_usec: IntCounter,
    // Includes the time spent calling the user-defined function and materializing the results.
    total_duration_usec: IntCounter,
    // Number of times the view was called.
    total_calls: IntCounter,
}

struct ViewExecutionStats {
    call_duration: Duration,
    total_duration: Duration,
}

impl ViewMetrics {
    fn new(identity: &Identity, name: &str) -> Self {
        let call_duration_usec = DB_METRICS.view_call_duration_usec.with_label_values(identity, name);
        let total_duration_usec = DB_METRICS.view_total_duration_usec.with_label_values(identity, name);
        let total_calls = DB_METRICS.view_calls.with_label_values(identity, name);

        Self {
            call_duration_usec,
            total_duration_usec,
            total_calls,
        }
    }

    fn report(&self, stats: &ViewExecutionStats) {
        self.call_duration_usec.inc_by(stats.call_duration.as_micros() as u64);
        self.total_duration_usec.inc_by(stats.total_duration.as_micros() as u64);
        self.total_calls.inc();
    }
}

/// VM-related metrics for reducer execution.
#[derive(Clone)]
struct VmMetrics {
    /// The time spent executing a reducer + plus evaluating its subscription queries.
    reducer_plus_query_duration: Histogram,
    /// The total VM fuel used.
    reducer_fuel_used: IntCounter,
    /// The total runtime of reducer calls.
    reducer_duration_usec: IntCounter,
    /// The total time spent in reducer ABI calls.
    reducer_abi_time_usec: IntCounter,
    /// The number of view refreshes triggered by this reducer.
    views_refreshed: IntCounter,
}

impl VmMetrics {
    /// Returns new metrics counters for `database_identity` and `reducer_name`.
    fn new(database_identity: &Identity, reducer_name: &str) -> Self {
        let reducer_plus_query_duration = WORKER_METRICS
            .reducer_plus_query_duration
            .with_label_values(database_identity, reducer_name);
        let reducer_fuel_used = DB_METRICS
            .reducer_wasmtime_fuel_used
            .with_label_values(database_identity, reducer_name);
        let reducer_duration_usec = DB_METRICS
            .reducer_duration_usec
            .with_label_values(database_identity, reducer_name);
        let reducer_abi_time_usec = DB_METRICS
            .reducer_abi_time_usec
            .with_label_values(database_identity, reducer_name);
        let views_refreshed = DB_METRICS
            .view_calls_triggered_by_reducer
            .with_label_values(database_identity, reducer_name);
        Self {
            reducer_plus_query_duration,
            reducer_fuel_used,
            reducer_duration_usec,
            reducer_abi_time_usec,
            views_refreshed,
        }
    }

    /// Returns a timer guard for `reducer_plus_query_duration`.
    fn timer_guard_for_reducer_plus_query(&self, start: Instant) -> TimerGuard {
        self.reducer_plus_query_duration.clone().with_timer(start)
    }

    fn report_execution_budget_used(&self, execution_budget_used: FunctionBudget) {
        self.reducer_fuel_used.inc_by(execution_budget_used.get());
    }

    fn report_total_duration(&self, duration: Duration) {
        self.reducer_duration_usec.inc_by(duration.as_micros() as u64);
    }

    fn report_abi_duration(&self, duration: Duration) {
        self.reducer_abi_time_usec.inc_by(duration.as_micros() as u64);
    }

    fn report_view_refreshed(&self, num_views_evaluated: u32) {
        self.views_refreshed.inc_by(num_views_evaluated as u64);
    }

    /// Reports some VM metrics.
    fn report(&self, stats: &ExecutionStats) {
        let execution_budget_used = stats.energy.used();
        let reducer_duration = stats.timings.total_duration;
        let abi_time = stats.timings.wasm_instance_env_call_times.sum();
        self.report_execution_budget_used(execution_budget_used);
        self.report_total_duration(reducer_duration);
        self.report_abi_duration(abi_time);
    }
}

/// Starts the `call_function` span.
fn start_call_function_span(
    function_name: &str,
    caller_identity: &Identity,
    caller_connection_id_opt: Option<ConnectionId>,
) -> EnteredSpan {
    tracing::trace_span!("call_function",
        function_name,
        %caller_identity,
        caller_connection_id = caller_connection_id_opt.map(tracing::field::debug),
    )
    .entered()
}

/// Starts the `run_function` span.
fn start_run_function_span(budget: FunctionBudget) -> EnteredSpan {
    tracing::trace_span!(
        "run_function",
        timings.total_duration = tracing::field::Empty,
        energy.budget = budget.get(),
        energy.used = tracing::field::Empty,
    )
    .entered()
}

/// Logs a tracing message if a reducer doesn't finish in a single frame at 60 FPS.
fn maybe_log_long_running_function(reducer_name: &str, total_duration: Duration) {
    const FRAME_LEN_60FPS: Duration = Duration::from_secs(1).checked_div(60).unwrap();
    if total_duration > FRAME_LEN_60FPS {
        tracing::debug!(
            message = "Long running reducer finished executing",
            reducer_name,
            ?total_duration,
        );
    }
}

/// Logs an error `message` for `reducer` at `timestamp` into `replica_ctx`.
fn log_reducer_error(
    replica_ctx: &ReplicaContext,
    timestamp: Timestamp,
    reducer: &str,
    message: &str,
    module_hash: &Hash,
) {
    use database_logger::Record;

    WORKER_METRICS
        .sender_errors
        .with_label_values(&replica_ctx.database_identity, module_hash, reducer)
        .inc();

    let record = Record {
        ts: chrono::DateTime::from_timestamp_micros(timestamp.to_micros_since_unix_epoch()).unwrap(),
        function: Some(reducer),
        ..Record::injected(message)
    };
    replica_ctx.logger.write(database_logger::LogLevel::Error, &record, &());
}

/*
/// Detects lifecycle events for connecting/disconnecting a new client
/// and inserts/removes into `st_clients` depending on which.
fn lifecyle_modifications_to_tx(
    lifecycle: Option<Lifecycle>,
    caller_id: Identity,
    caller_conn_id: ConnectionId,
    db_id: Identity,
    tx: &mut MutTxId,
) -> Result<(), Box<str>> {
    match lifecycle {
        Some(Lifecycle::OnConnect) => tx.insert_st_client(caller_id, caller_conn_id),
        Some(Lifecycle::OnDisconnect) => tx.delete_st_client(caller_id, caller_conn_id, db_id),
        _ => Ok(()),
    }
    .map_err(|e| e.to_string().into())
}
*/

pub trait InstanceOp {
    /// The full namespaced name of the function being called.
    fn name(&self) -> &NamespacedIdentifier;
    fn args(&self) -> bytes::Bytes;
    fn timestamp(&self) -> Timestamp;
    fn call_type(&self) -> FuncCallType;
}

/// Describes a view call in a cheaply shareable way.
#[derive(Clone, Debug)]
pub struct ViewOp<'a> {
    pub name: &'a NamespacedIdentifier,
    pub view_id: ViewId,
    pub table_id: TableId,
    pub fn_ptr: ViewFnPtr,
    pub args: &'a ArgsTuple,
    pub sender: &'a Identity,
    pub view_call: &'a ViewCallInfo,
    pub timestamp: Timestamp,
}

impl InstanceOp for ViewOp<'_> {
    fn name(&self) -> &NamespacedIdentifier {
        self.name
    }

    fn args(&self) -> bytes::Bytes {
        self.args.get_bsatn().clone()
    }

    fn timestamp(&self) -> Timestamp {
        self.timestamp
    }

    fn call_type(&self) -> FuncCallType {
        FuncCallType::View(self.view_call.clone())
    }
}

/// Describes an anonymous view call in a cheaply shareable way.
#[derive(Clone, Debug)]
pub struct AnonymousViewOp<'a> {
    pub name: &'a NamespacedIdentifier,
    pub view_id: ViewId,
    pub table_id: TableId,
    pub fn_ptr: ViewFnPtr,
    pub args: &'a ArgsTuple,
    pub view_call: &'a ViewCallInfo,
    pub timestamp: Timestamp,
}

impl InstanceOp for AnonymousViewOp<'_> {
    fn name(&self) -> &NamespacedIdentifier {
        self.name
    }

    fn args(&self) -> bytes::Bytes {
        self.args.get_bsatn().clone()
    }

    fn timestamp(&self) -> Timestamp {
        self.timestamp
    }

    fn call_type(&self) -> FuncCallType {
        FuncCallType::View(self.view_call.clone())
    }
}

/// Describes a reducer call in a cheaply shareable way.
#[derive(Clone, Debug)]
pub struct ReducerOp<'a> {
    pub id: ReducerId,
    pub name: &'a ReducerName,
    pub caller_identity: &'a Identity,
    pub caller_connection_id: &'a ConnectionId,
    pub timestamp: Timestamp,
    /// The arguments passed to the reducer.
    pub args: &'a ArgsTuple,
}

impl InstanceOp for ReducerOp<'_> {
    fn name(&self) -> &NamespacedIdentifier {
        self.name.as_namespaced()
    }
    fn args(&self) -> bytes::Bytes {
        self.args.get_bsatn().clone()
    }
    fn timestamp(&self) -> Timestamp {
        self.timestamp
    }
    fn call_type(&self) -> FuncCallType {
        FuncCallType::Reducer
    }
}

impl From<ReducerOp<'_>> for execution_context::ReducerContext {
    fn from(
        ReducerOp {
            id: _,
            name,
            caller_identity,
            caller_connection_id,
            timestamp,
            args,
        }: ReducerOp<'_>,
    ) -> Self {
        Self {
            name: name.clone(),
            caller_identity: *caller_identity,
            caller_connection_id: *caller_connection_id,
            timestamp,
            arg_bsatn: args.get_bsatn().clone(),
        }
    }
}

/// Describes a procedure call in a cheaply shareable way.
#[derive(Clone, Debug)]
pub struct ProcedureOp {
    pub id: ProcedureId,
    pub name: NamespacedIdentifier,
    pub caller_identity: Identity,
    pub caller_connection_id: ConnectionId,
    pub timestamp: Timestamp,
    pub arg_bytes: Bytes,
    pub confirmed_reads: bool,
}

impl ProcedureOp {
    fn for_module<'a>(
        module: &'a ModuleDef,
        params: &CallProcedureParams,
    ) -> Option<(Self, &'a spacetimedb_schema::def::ProcedureDef, &'a ModuleDef)> {
        let (name, def, owning) = module.get_procedure_by_id_with_module(params.procedure_id)?;
        Some((
            Self {
                id: params.procedure_id,
                name,
                caller_identity: params.caller_identity,
                caller_connection_id: params.caller_connection_id,
                timestamp: params.timestamp,
                arg_bytes: params.args.get_bsatn().clone(),
                confirmed_reads: params.confirmed_reads,
            },
            def,
            owning,
        ))
    }
}

impl InstanceOp for ProcedureOp {
    fn name(&self) -> &NamespacedIdentifier {
        &self.name
    }
    fn args(&self) -> bytes::Bytes {
        self.arg_bytes.clone()
    }
    fn timestamp(&self) -> Timestamp {
        self.timestamp
    }
    fn call_type(&self) -> FuncCallType {
        FuncCallType::Procedure
    }
}

/// Describes an HTTP handler call in a cheaply shareable way.
#[derive(Clone, Debug)]
pub struct HttpHandlerOp {
    pub id: HttpHandlerId,
    pub name: NamespacedIdentifier,
    pub caller_identity: Identity,
    pub caller_jwt_payload: Box<str>,
    pub timestamp: Timestamp,
    pub request_bytes: Bytes,
    pub request_body_bytes: Bytes,
}

impl InstanceOp for HttpHandlerOp {
    fn name(&self) -> &NamespacedIdentifier {
        &self.name
    }
    fn args(&self) -> bytes::Bytes {
        self.request_bytes.clone()
    }
    fn timestamp(&self) -> Timestamp {
        self.timestamp
    }
    fn call_type(&self) -> FuncCallType {
        FuncCallType::Procedure
    }
}

/// Describes a migration call in a cheaply shareable way.
#[derive(Clone, Debug)]
pub struct MigrationOp<'a> {
    pub id: MigrationId,
    pub hash: Hash,
    pub timestamp: Timestamp,
    pub name: &'a NamespacedIdentifier,
}

impl InstanceOp for MigrationOp<'_> {
    fn name(&self) -> &NamespacedIdentifier {
        self.name
    }

    fn args(&self) -> bytes::Bytes {
        bytes::Bytes::new()
    }

    fn timestamp(&self) -> Timestamp {
        self.timestamp
    }

    fn call_type(&self) -> FuncCallType {
        FuncCallType::Reducer
    }
}

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use super::collect_subscribed_view_calls;
    use crate::db::relational_db::tests_utils::{begin_mut_tx, TestDB};
    use crate::host::FunctionArgs;
    use spacetimedb_datastore::locking_tx_datastore::{ViewCallInfo, ViewInstanceArgs};
    use spacetimedb_lib::db::raw_def::v9::RawModuleDefV9Builder;
    use spacetimedb_lib::{AlgebraicType, Identity, ProductType, ProductValue};
    use spacetimedb_sats::product;
    use spacetimedb_sats::raw_identifier::RawIdentifier;
    use spacetimedb_schema::def::ModuleDef;

    #[test]
    fn disconnecting_migration_refreshes_views_without_writes() -> anyhow::Result<()> {
        use super::UpdateEffects;
        use crate::db::update::UpdateResult;

        let db = TestDB::in_memory()?;
        let tx = begin_mut_tx(&db);
        let effects = UpdateEffects::after_migration(UpdateResult::RequiresClientDisconnect, &tx)?;

        assert!(effects.disconnect_clients);
        assert!(effects.refresh_views);
        let _ = db.rollback_mut_tx(tx);
        Ok(())
    }

    #[test]
    fn breaking_migration_preserves_disconnect_and_refreshes_surviving_environment_view() -> anyhow::Result<()> {
        use super::UpdateEffects;
        use crate::db::{environment, update};
        use crate::host::UpdateDatabaseResult;
        use spacetimedb_datastore::execution_context::Workload;
        use spacetimedb_datastore::locking_tx_datastore::FuncCallType;
        use spacetimedb_datastore::system_tables::{ModuleKind, ST_ENV_ID};
        use spacetimedb_datastore::traits::Program;
        use spacetimedb_lib::db::raw_def::{
            v10::{RawEnvVarTypeV10, RawEnvironmentDeclarationV10, RawModuleDefV10Builder, RawModuleDefV10Section},
            v9::TableAccess,
        };
        use spacetimedb_lib::identity::AuthCtx;
        use spacetimedb_schema::auto_migrate::ponder_migrate;
        use std::collections::BTreeMap;

        struct TestLogger;
        impl update::UpdateLogger for TestLogger {
            fn info(&self, _: &str) {}
        }
        fn module(include_obsolete_table: bool) -> ModuleDef {
            let mut builder = RawModuleDefV10Builder::new();
            let row = builder.add_algebraic_type(
                [],
                "EnvironmentViewRow",
                AlgebraicType::Product(ProductType::from_iter([("value", AlgebraicType::String)])),
                true,
            );
            builder.add_view(
                "environment_view",
                0,
                true,
                true,
                ProductType::unit(),
                AlgebraicType::array(AlgebraicType::Ref(row)),
            );
            if include_obsolete_table {
                builder
                    .build_table_with_new_type("obsolete", ProductType::from_iter([("id", AlgebraicType::U64)]), true)
                    .with_access(TableAccess::Public)
                    .finish();
            }
            let mut raw = builder.finish();
            raw.sections.push(RawModuleDefV10Section::Environment(vec![
                RawEnvironmentDeclarationV10 {
                    name: "TOKEN".into(),
                    ty: RawEnvVarTypeV10::String,
                    optional: false,
                },
            ]));
            raw.try_into().expect("valid ENV view module")
        }

        let db = TestDB::in_memory()?;
        let old = module(true);
        let new = module(false);
        let before = BTreeMap::from([("TOKEN".into(), "before".into())]);
        let after = BTreeMap::from([("TOKEN".into(), "after".into())]);
        let mut tx = begin_mut_tx(&db);
        db.update_program(
            &mut tx,
            Program::from_bytes(ModuleKind::WASM, b"old-program".as_slice()),
        )?;
        for table in old.tables() {
            update::create_table_from_def(&db, &mut tx, &old, table)?;
        }
        let (view_id, _) = db.create_view(&mut tx, &old, old.view("environment_view").unwrap())?;
        let call = ViewCallInfo::anonymous(view_id);
        // Ordinary SQL materialization has no live subscriber to disconnect.
        tx.update_view_timestamp(
            call.clone(),
            ViewInstanceArgs::Anonymous {
                args: ProductValue::default(),
            },
        )?;
        tx.record_table_scan(&FuncCallType::View(call.clone()), ST_ENV_ID);
        environment::replace(&db, &mut tx, old.environment(), &before)?;
        db.commit_tx(tx)?;

        let mut tx = begin_mut_tx(&db);
        environment::replace(&db, &mut tx, new.environment(), &after)?;
        db.update_program(
            &mut tx,
            Program::from_bytes(ModuleKind::WASM, b"new-program".as_slice()),
        )?;
        let plan = ponder_migrate(&old, &new)?;
        assert!(
            plan.breaks_client(),
            "removing the unrelated table must require disconnection"
        );
        let update::UpdateStep::Done(result) =
            update::update_database(&db, &mut tx, AuthCtx::for_testing(), plan, &TestLogger)?
        else {
            panic!("expected UpdateStep::Done")
        };
        assert_matches!(result, update::UpdateResult::RequiresClientDisconnect);
        assert!(tx.views_for_refresh()?.any(|dirty| *dirty == call));
        let effects = UpdateEffects::after_migration(result, &tx)?;
        assert!(effects.refresh_views);
        assert!(effects.disconnect_clients);
        let calls = collect_subscribed_view_calls(&tx, &new, Identity::ZERO)?;
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].view_id, view_id);
        assert_eq!(&*calls[0].view_name, "environment_view");
        assert!(tx.active_subscribers_for_view(view_id).is_empty());
        let (_send, receive) = tokio::sync::oneshot::channel();
        assert!(matches!(
            effects.committed(receive, None),
            UpdateDatabaseResult::UpdatePerformedWithClientDisconnect { .. }
        ));

        // The failed-view branch can roll back the same complete migration tx.
        let _ = db.rollback_mut_tx(tx);
        db.with_read_only(Workload::ForTests, |tx| {
            assert_eq!(environment::snapshot(tx).unwrap(), before);
        });
        let tx = begin_mut_tx(&db);
        assert!(db.table_id_from_name_mut(&tx, "obsolete")?.is_some());
        let _ = db.rollback_mut_tx(tx);
        Ok(())
    }

    #[test]
    fn module_sql_views_cannot_read_environment_directly_or_through_a_join() -> anyhow::Result<()> {
        use super::run_query_for_view;
        use crate::db::environment;
        use spacetimedb_lib::environment::{EnvVarType, EnvironmentDeclaration, EnvironmentSchema};
        use spacetimedb_primitives::ViewId;
        use spacetimedb_sats::product;
        use std::collections::BTreeMap;

        let db = TestDB::in_memory()?;
        let visible = db.create_table_for_test(
            "visible",
            &[("key", AlgebraicType::String), ("value", AlgebraicType::String)],
            &[0.into()],
        )?;
        let mut tx = begin_mut_tx(&db);
        tx.insert_via_serialize_bsatn(visible, &product!("TOKEN", "ordinary-value"))?;
        let schema = EnvironmentSchema::new(vec![EnvironmentDeclaration {
            name: "TOKEN".into(),
            ty: EnvVarType::String,
            optional: false,
        }])?;
        environment::replace(
            &db,
            &mut tx,
            &schema,
            &BTreeMap::from([("TOKEN".into(), "private-value".into())]),
        )?;
        let row_type = ProductType::from_iter([("key", AlgebraicType::String), ("value", AlgebraicType::String)]);
        let call = ViewCallInfo::anonymous(ViewId(99));
        let run = |tx: &mut _, query| run_query_for_view(tx, query, &row_type, &call, db.database_identity());
        assert_eq!(
            run(&mut tx, "SELECT * FROM visible")?,
            vec![product!("TOKEN", "ordinary-value")]
        );
        for query in [
            "SELECT * FROM st_env",
            "SELECT e.* FROM st_env AS e",
            "SELECT v.* FROM visible AS v JOIN st_env AS e ON v.key = e.key",
            "SELECT e.* FROM visible AS v JOIN st_env AS e ON v.key = e.key",
        ] {
            let error = run(&mut tx, query).expect_err("module SQL must use the checked environment accessor");
            assert!(
                error.to_string().contains("module-restricted table"),
                "unexpected query failure for {query}: {error:#}"
            );
            assert!(!error.to_string().contains("private-value"));
        }
        let _ = db.rollback_mut_tx(tx);
        Ok(())
    }

    /// Read sets recorded for query-builder views: which writes make a materialized view call stale.
    mod query_view_read_sets {
        use super::*;
        use crate::host::wasm_common::module_host_actor::run_query_for_view;
        use spacetimedb_lib::db::auth::StAccess;
        use spacetimedb_primitives::{col_list, TableId, ViewId};
        use spacetimedb_sats::{product, ProductValue};
        use std::collections::HashSet;

        struct Fixture {
            db: TestDB,
            membership: TableId,
            item: TableId,
            team: TableId,
        }

        /// `membership(owner, grp)` indexed on `owner`, `item(id, grp)` indexed on `grp`,
        /// and `team(id)` with a unique index on `id`.
        /// Owner 1 is in group 1 and owner 2 in group 2, and each group has one item.
        fn setup() -> anyhow::Result<Fixture> {
            let db = TestDB::in_memory()?;
            let membership = db.create_table_for_test(
                "membership",
                &[("owner", AlgebraicType::U32), ("grp", AlgebraicType::U32)],
                &[0.into()],
            )?;
            let item = db.create_table_for_test(
                "item",
                &[("id", AlgebraicType::U32), ("grp", AlgebraicType::U32)],
                &[1.into()],
            )?;
            let team = db.create_table_for_test_with_the_works(
                "team",
                &[("id", AlgebraicType::U32)],
                &[col_list![0]],
                &[col_list![0]],
                StAccess::Public,
            )?;
            let mut tx = begin_mut_tx(&db);
            for row in [product![1u32, 1u32], product![2u32, 2u32]] {
                tx.insert_via_serialize_bsatn(membership, &row)?;
            }
            for row in [product![10u32, 1u32], product![20u32, 2u32]] {
                tx.insert_via_serialize_bsatn(item, &row)?;
            }
            db.commit_tx(tx)?;
            Ok(Fixture {
                db,
                membership,
                item,
                team,
            })
        }

        fn call(n: u8) -> ViewCallInfo {
            ViewCallInfo::sender(ViewId(1), Identity::from_byte_array([n; 32]))
        }

        fn item_row_type() -> ProductType {
            ProductType::from_iter([("id", AlgebraicType::U32), ("grp", AlgebraicType::U32)])
        }

        fn commit_insert(f: &Fixture, table_id: TableId, row: ProductValue) -> anyhow::Result<()> {
            let mut tx = begin_mut_tx(&f.db);
            tx.insert_via_serialize_bsatn(table_id, &row)?;
            f.db.commit_tx(tx)?;
            Ok(())
        }

        /// Runs `query` for `call` and commits its read set, as a view refresh does.
        fn materialize(
            f: &Fixture,
            call: &ViewCallInfo,
            query: &str,
            row_type: &ProductType,
        ) -> anyhow::Result<Vec<ProductValue>> {
            let mut tx = begin_mut_tx(&f.db);
            let rows = run_query_for_view(&mut tx, query, row_type, call, f.db.database_identity())?;
            tx.replace_view_read_set(call.clone());
            f.db.commit_tx(tx)?;
            Ok(rows)
        }

        fn materialize_my_items(f: &Fixture, owner: u8) -> anyhow::Result<(ViewCallInfo, Vec<ProductValue>)> {
            let call = call(owner);
            let query =
                format!("SELECT i.* FROM membership AS m JOIN item AS i ON m.grp = i.grp WHERE m.owner = {owner}");
            let rows = materialize(f, &call, &query, &item_row_type())?;
            Ok((call, rows))
        }

        /// Returns the view calls that inserting `row` makes stale, then rolls the insert back.
        fn stale_after_insert(
            f: &Fixture,
            table_id: TableId,
            row: ProductValue,
        ) -> anyhow::Result<HashSet<ViewCallInfo>> {
            let mut tx = begin_mut_tx(&f.db);
            tx.insert_via_serialize_bsatn(table_id, &row)?;
            let stale = tx.views_for_refresh()?.cloned().collect();
            let _ = f.db.rollback_mut_tx(tx);
            Ok(stale)
        }

        #[test]
        fn writes_refresh_only_the_view_calls_that_read_them() -> anyhow::Result<()> {
            let f = setup()?;
            let (a, rows) = materialize_my_items(&f, 1)?;
            assert_eq!(rows, vec![product![10u32, 1u32]]);
            let (b, _) = materialize_my_items(&f, 2)?;

            assert_eq!(
                stale_after_insert(&f, f.item, product![11u32, 1u32])?,
                HashSet::from([a.clone()])
            );
            assert_eq!(stale_after_insert(&f, f.item, product![30u32, 3u32])?, HashSet::new());

            // Joining group 2 makes `a` stale, and once refreshed, `a` also reads group 2.
            assert_eq!(
                stale_after_insert(&f, f.membership, product![1u32, 2u32])?,
                HashSet::from([a.clone()])
            );
            commit_insert(&f, f.membership, product![1u32, 2u32])?;
            materialize_my_items(&f, 1)?;
            assert_eq!(
                stale_after_insert(&f, f.item, product![21u32, 2u32])?,
                HashSet::from([a, b])
            );
            Ok(())
        }

        #[test]
        fn views_that_start_empty_refresh_when_their_first_row_arrives() -> anyhow::Result<()> {
            let f = setup()?;

            // Owner 3 has no memberships.
            let (no_memberships, rows) = materialize_my_items(&f, 3)?;
            assert!(rows.is_empty());
            assert_eq!(
                stale_after_insert(&f, f.membership, product![3u32, 1u32])?,
                HashSet::from([no_memberships])
            );

            // Owner 4 is in group 7, which has no items.
            commit_insert(&f, f.membership, product![4u32, 7u32])?;
            let (no_items, rows) = materialize_my_items(&f, 4)?;
            assert!(rows.is_empty());
            assert_eq!(
                stale_after_insert(&f, f.item, product![70u32, 7u32])?,
                HashSet::from([no_items])
            );

            // A probe of a unique index that finds no team.
            let no_team = call(5);
            let query = "SELECT t.* FROM membership AS m JOIN team AS t ON m.grp = t.id WHERE m.owner = 1";
            let team_row_type = ProductType::from_iter([("id", AlgebraicType::U32)]);
            assert!(materialize(&f, &no_team, query, &team_row_type)?.is_empty());
            assert_eq!(
                stale_after_insert(&f, f.team, product![1u32])?,
                HashSet::from([no_team])
            );
            Ok(())
        }

        #[test]
        fn leaving_a_group_stops_refreshes_from_it() -> anyhow::Result<()> {
            let f = setup()?;
            materialize_my_items(&f, 1)?;

            let mut tx = begin_mut_tx(&f.db);
            f.db.delete_by_rel(&mut tx, f.membership, [product![1u32, 1u32]]);
            f.db.commit_tx(tx)?;
            let (_, rows) = materialize_my_items(&f, 1)?;
            assert!(rows.is_empty());

            assert_eq!(stale_after_insert(&f, f.item, product![11u32, 1u32])?, HashSet::new());
            Ok(())
        }

        #[test]
        fn filters_without_an_index_depend_on_the_whole_table() -> anyhow::Result<()> {
            let f = setup()?;
            let a = call(1);
            materialize(&f, &a, "SELECT * FROM item WHERE id = 10", &item_row_type())?;

            assert_eq!(
                stale_after_insert(&f, f.item, product![99u32, 9u32])?,
                HashSet::from([a])
            );
            Ok(())
        }
    }

    #[test]
    fn procedure_operations_resolve_root_and_nested_host_scope_and_typespace() {
        use super::{CallProcedureParams, InstanceOp, ProcedureOp};
        use crate::host::ArgsTuple;
        use spacetimedb_lib::db::raw_def::v10::{
            RawModuleDefV10, RawModuleDefV10Builder, RawModuleDefV10Section, RawSubmoduleV10,
        };
        use spacetimedb_lib::de::DeserializeSeed;
        use spacetimedb_lib::Timestamp;
        use spacetimedb_primitives::ProcedureId;
        use spacetimedb_sats::{bsatn, AlgebraicValue, ProductValue, WithTypespace};

        fn module(value_type: AlgebraicType) -> RawModuleDefV10 {
            let mut builder = RawModuleDefV10Builder::new();
            let result_type = builder.add_algebraic_type(
                [],
                "ResultRow",
                AlgebraicType::Product(ProductType::from_iter([("value", value_type)])),
                true,
            );
            builder.add_procedure("read_env", ProductType::unit(), AlgebraicType::Ref(result_type));
            builder.finish()
        }

        let mut child = module(AlgebraicType::String);
        child
            .sections
            .push(RawModuleDefV10Section::Submodules(vec![RawSubmoduleV10 {
                namespace: "nested".into(),
                module: module(AlgebraicType::Bool),
            }]));
        let mut root = module(AlgebraicType::U64);
        root.sections
            .push(RawModuleDefV10Section::Submodules(vec![RawSubmoduleV10 {
                namespace: "lib".into(),
                module: child,
            }]));
        let module: ModuleDef = root.try_into().expect("valid nested module");
        for (index, expected_name) in ["read_env", "lib.read_env", "lib.nested.read_env"]
            .into_iter()
            .enumerate()
        {
            let params = CallProcedureParams::from_system(
                Timestamp::UNIX_EPOCH,
                Identity::ZERO,
                ProcedureId::from(index),
                ArgsTuple::nullary(),
            );
            let (op, def, owning) = ProcedureOp::for_module(&module, &params).unwrap();
            assert_eq!(&**op.name(), expected_name);
            assert_eq!(op.name().is_namespaced(), index != 0);
            assert_eq!(op.id, params.procedure_id);
            assert_eq!(&*def.name, "read_env", "declaration names remain local");
            if index == 2 {
                let expected = AlgebraicValue::Product(ProductValue::from_iter([AlgebraicValue::Bool(true)]));
                let bytes = bsatn::to_vec(&expected).unwrap();
                let decoded = WithTypespace::new(owning.typespace(), &def.return_type)
                    .deserialize(bsatn::Deserializer::new(&mut &bytes[..]))
                    .unwrap();
                assert_eq!(
                    decoded, expected,
                    "nested type refs must not use the root U64 typespace"
                );
            }
        }
        assert!(module
            .get_procedure_by_id_with_module(ProcedureId::from(3usize))
            .is_none());
    }

    fn module_def_for_view(name: &str, is_anonymous: bool) -> ModuleDef {
        module_def_for_view_with_params(name, is_anonymous, ProductType::unit())
    }

    fn module_def_for_view_with_params(name: &str, is_anonymous: bool, params: ProductType) -> ModuleDef {
        let mut builder = RawModuleDefV9Builder::new();
        let name = RawIdentifier::new(name);
        let type_ref = builder.add_algebraic_type(
            [],
            name.clone(),
            AlgebraicType::Product(ProductType::from_iter([("x", AlgebraicType::U8)])),
            true,
        );

        builder.add_view(
            name.clone(),
            0,
            true,
            is_anonymous,
            params,
            AlgebraicType::array(AlgebraicType::Ref(type_ref)),
        );

        builder.finish().try_into().expect("test module def should be valid")
    }

    /// Regression test for evaluating anonymous views.
    ///
    /// Anonymous views have one shared materialization,
    /// so we should only re-evaluate once even if there are multiple subscribers.
    #[test]
    fn test_dedup_anonymous_view_calls() -> anyhow::Result<()> {
        let stdb = TestDB::in_memory()?;
        let module_def = module_def_for_view("anonymous_view", true);
        let view_def = module_def.view("anonymous_view").expect("view should exist");

        let mut tx = begin_mut_tx(&stdb);
        let (view_id, _table_id) = stdb.create_view(&mut tx, &module_def, view_def)?;
        tx.subscribe_view(
            ViewCallInfo::anonymous(view_id),
            ViewInstanceArgs::Anonymous {
                args: ProductValue::default(),
            },
            Identity::ZERO,
        )?;
        tx.subscribe_view(
            ViewCallInfo::anonymous(view_id),
            ViewInstanceArgs::Anonymous {
                args: ProductValue::default(),
            },
            Identity::ONE,
        )?;

        // Two subscriber rows exist, but anonymous views should still be reevaluated once
        // because they share a single materialization.
        let calls = collect_subscribed_view_calls(&tx, &module_def, Identity::ZERO)?;

        assert_eq!(
            calls.len(),
            1,
            "anonymous views should only be reevaluated once even with multiple subscriber rows"
        );
        assert_eq!(calls[0].view_id, view_id);
        assert_eq!(calls[0].sender, None);
        Ok(())
    }

    /// Regression test for evaluating sender-scoped views.
    ///
    /// These views have separate materializations per sender,
    /// so reevaluation must emit one call per subscribed sender.
    #[test]
    fn test_distinct_sender_scoped_view_calls() -> anyhow::Result<()> {
        let stdb = TestDB::in_memory()?;
        let module_def = module_def_for_view("sender_view", false);
        let view_def = module_def.view("sender_view").expect("view should exist");

        let mut tx = begin_mut_tx(&stdb);
        let (view_id, _table_id) = stdb.create_view(&mut tx, &module_def, view_def)?;
        tx.subscribe_view(
            ViewCallInfo::sender(view_id, Identity::ZERO),
            ViewInstanceArgs::Sender {
                sender: Identity::ZERO,
                args: ProductValue::default(),
            },
            Identity::ZERO,
        )?;
        tx.subscribe_view(
            ViewCallInfo::sender(view_id, Identity::ONE),
            ViewInstanceArgs::Sender {
                sender: Identity::ONE,
                args: ProductValue::default(),
            },
            Identity::ONE,
        )?;

        // Sender-backed views keep one materialization per sender, so reevaluation must
        // preserve both callers.
        let calls = collect_subscribed_view_calls(&tx, &module_def, Identity::ZERO)?;
        let senders: Vec<_> = calls.iter().filter_map(|call| call.sender).collect();

        assert_eq!(calls.len(), 2, "sender views should still reevaluate once per sender");
        assert!(senders.contains(&Identity::ZERO));
        assert!(senders.contains(&Identity::ONE));
        Ok(())
    }

    /// Anonymous views with different args have separate materializations,
    /// so reevaluation must emit one call per instance, each with its own args.
    #[test]
    fn test_distinct_anonymous_view_calls_by_args() -> anyhow::Result<()> {
        let stdb = TestDB::in_memory()?;
        let module_def = module_def_for_view_with_params(
            "anonymous_view",
            true,
            ProductType::from_iter([("id", AlgebraicType::U32)]),
        );
        let view_def = module_def.view("anonymous_view").expect("view should exist");

        let mut tx = begin_mut_tx(&stdb);
        let (view_id, _table_id) = stdb.create_view(&mut tx, &module_def, view_def)?;
        let mut keys = Vec::new();
        for arg in [42u32, 43u32] {
            let args = ViewInstanceArgs::Anonymous { args: product![arg] };
            let key = ViewCallInfo::from_args(view_id, &args);
            keys.push((product![arg], key.clone()));
            tx.subscribe_view(key, args, Identity::ZERO)?;
        }

        let calls = collect_subscribed_view_calls(&tx, &module_def, Identity::ZERO)?;
        let mut evaluated: Vec<_> = calls
            .iter()
            .map(|call| (call.args.tuple().clone(), call.view_call.clone()))
            .collect();
        evaluated.sort_by(|a, b| a.0.cmp(&b.0));

        // Each instance is evaluated with its own args, under the key it is stored under.
        assert_eq!(evaluated, keys);
        assert!(calls.iter().all(|call| call.sender.is_none()));
        Ok(())
    }

    /// Stored view args are passed as BSATN and decoded against the view's params,
    /// reproducing the stored values for every type a SQL literal can express.
    #[test]
    fn test_view_args_bsatn_round_trip() -> anyhow::Result<()> {
        use spacetimedb_lib::{ConnectionId, Timestamp, Uuid};
        use spacetimedb_sats::{i256, u256, AlgebraicValue};

        let params = ProductType::from_iter([
            ("bool", AlgebraicType::Bool),
            ("i8", AlgebraicType::I8),
            ("u8", AlgebraicType::U8),
            ("i16", AlgebraicType::I16),
            ("u16", AlgebraicType::U16),
            ("i32", AlgebraicType::I32),
            ("u32", AlgebraicType::U32),
            ("i64", AlgebraicType::I64),
            ("u64", AlgebraicType::U64),
            ("i128", AlgebraicType::I128),
            ("u128", AlgebraicType::U128),
            ("i256", AlgebraicType::I256),
            ("u256", AlgebraicType::U256),
            // Float params are disallowed for now, see `ValidationError::ViewFloatParam`.
            // ("f32", AlgebraicType::F32),
            // ("f64", AlgebraicType::F64),
            ("string", AlgebraicType::String),
            ("bytes", AlgebraicType::bytes()),
            ("identity", AlgebraicType::identity()),
            ("connection_id", AlgebraicType::connection_id()),
            ("timestamp", AlgebraicType::timestamp()),
            ("uuid", AlgebraicType::uuid()),
        ]);
        let stored = ProductValue::from_iter([
            AlgebraicValue::Bool(true),
            AlgebraicValue::I8(-8),
            AlgebraicValue::U8(8),
            AlgebraicValue::I16(-16),
            AlgebraicValue::U16(16),
            AlgebraicValue::I32(-32),
            AlgebraicValue::U32(32),
            AlgebraicValue::I64(-64),
            AlgebraicValue::U64(64),
            AlgebraicValue::I128((-128).into()),
            AlgebraicValue::U128(128.into()),
            AlgebraicValue::I256(Box::new(i256::new(-256))),
            AlgebraicValue::U256(Box::new(u256::new(256))),
            // Float params are disallowed for now, see `ValidationError::ViewFloatParam`.
            // AlgebraicValue::F32(1.5f32.into()),
            // AlgebraicValue::F64(2.5f64.into()),
            AlgebraicValue::String("hello".into()),
            AlgebraicValue::Bytes([1u8, 2, 3].into()),
            Identity::ONE.into(),
            ConnectionId::from_u128(7).into(),
            Timestamp::UNIX_EPOCH.into(),
            Uuid::from_u128(9).into(),
        ]);

        for is_anonymous in [true, false] {
            let module_def = module_def_for_view_with_params("v", is_anonymous, params.clone());
            let view_def = module_def.view("v").expect("view should exist");

            let decoded = FunctionArgs::from_view_args(&stored).into_tuple_for_def(&module_def, view_def)?;
            assert_eq!(decoded.tuple(), &stored);

            // Args that don't match the params fail to decode instead of reaching the guest.
            assert!(FunctionArgs::from_view_args(&product![1u32])
                .into_tuple_for_def(&module_def, view_def)
                .is_err());
        }
        Ok(())
    }
}
