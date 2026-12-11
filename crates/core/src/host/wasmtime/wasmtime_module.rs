use std::sync::Arc;

use self::module_host_actor::ReducerOp;

use super::wasm_instance_env::WasmInstanceEnv;
use super::{Mem, WasmtimeFuel, EPOCH_TICKS_PER_SECOND};
use crate::energy::FunctionBudget;
use crate::host::instance_env::{InstanceEnv, TxSlot};
use crate::host::module_common::run_describer;
use crate::host::wasm_common::module_host_actor::{
    AnonymousViewOp, DescribeError, ExecutionError, ExecutionStats, InitializationError, MigrationOp, ViewOp,
    ViewReturnData,
};
use crate::host::wasm_common::*;
use crate::replica_context::ReplicaContext;
use crate::subscription::module_subscription_manager::TransactionOffset;
use crate::util::string_from_utf8_lossy_owned;
use futures_util::FutureExt;
use spacetimedb_lib::{bsatn, ConnectionId, Identity, RawModuleDef};
use spacetimedb_primitives::errno::HOST_CALL_FAILURE;
use spacetimedb_schema::def::ModuleDef;
use spacetimedb_schema::identifier::NamespacedIdentifier;
use wasmtime::{
    AsContext, AsContextMut, Caller, ExternType, Instance, InstancePre, Linker, Store, TypedFunc, WasmBacktrace,
    WasmParams, WasmResults,
};

fn log_traceback(func_type: &str, func: &str, e: &anyhow::Error) {
    log::info!("{func_type} \"{func}\" runtime error: {e}");
    if let Some(bt) = e.downcast_ref::<WasmBacktrace>() {
        let frames_len = bt.frames().len();
        for (i, frame) in bt.frames().iter().enumerate() {
            log::info!(
                "  Frame #{}: {}",
                frames_len - i,
                rustc_demangle::demangle(frame.func_name().unwrap_or("<unknown>"))
            );
        }
    }
}

#[derive(Clone)]
pub struct WasmtimeModule {
    module: InstancePre<WasmInstanceEnv>,
}

#[derive(Clone)]
pub struct WasmtimeAsyncModule {
    module: InstancePre<WasmInstanceEnv>,
}

impl WasmtimeModule {
    pub(super) fn new(module: InstancePre<WasmInstanceEnv>) -> Self {
        WasmtimeModule { module }
    }

    pub const IMPLEMENTED_ABI: abi::VersionTuple = abi::VersionTuple::new(10, 7);

    pub(super) fn link_imports(linker: &mut Linker<WasmInstanceEnv>) -> anyhow::Result<()> {
        link_imports(linker, AsyncImportMode::SyncStub)
    }
}

impl WasmtimeAsyncModule {
    pub(super) fn new(module: InstancePre<WasmInstanceEnv>) -> Self {
        WasmtimeAsyncModule { module }
    }

    pub(super) fn link_imports(linker: &mut Linker<WasmInstanceEnv>) -> anyhow::Result<()> {
        link_imports(linker, AsyncImportMode::Async)
    }
}

#[derive(Copy, Clone)]
enum AsyncImportMode {
    SyncStub,
    Async,
}

fn link_imports(linker: &mut Linker<WasmInstanceEnv>, async_import_mode: AsyncImportMode) -> anyhow::Result<()> {
    const { assert!(WasmtimeModule::IMPLEMENTED_ABI.major == spacetimedb_lib::MODULE_ABI_MAJOR_VERSION) };
    // `abi_funcs!` separates the ABI into normal sync imports and async-only imports.
    // Sync imports are linked the same way for both Wasmtime modules. Async-only imports
    // are linked as real `func_wrap_async` imports for procedure instances, but as sync
    // stubs for main-lane instances so accidental use fails with a clear module error.
    macro_rules! link_functions {
        ($($module:literal :: $func:ident,)*) => {
            #[allow(deprecated)]
            linker$(.func_wrap($module, stringify!($func), WasmInstanceEnv::$func)?)*;
        }
    }
    macro_rules! link_async_functions {
        ($($module:literal :: $func:ident,)*) => {
            $(
                match async_import_mode {
                    AsyncImportMode::SyncStub => {
                        link_sync_stub_for_async_function(linker, $module, stringify!($func))?;
                    }
                    AsyncImportMode::Async => {
                        #[allow(deprecated)]
                        linker.func_wrap_async($module, stringify!($func), WasmInstanceEnv::$func)?;
                    }
                }
            )*
        }
    }
    abi_funcs!(link_functions, link_async_functions);
    Ok(())
}

fn link_sync_stub_for_async_function(
    linker: &mut Linker<WasmInstanceEnv>,
    module: &'static str,
    name: &'static str,
) -> anyhow::Result<()> {
    match name {
        "procedure_commit_mut_tx" => {
            // Preserve the ordinary commit error for accidental use in a reducer.
            linker.func_wrap(module, name, WasmInstanceEnv::procedure_commit_mut_tx_sync)?;
        }
        "procedure_sleep_until" => {
            linker.func_wrap(module, name, procedure_sleep_until_sync_stub)?;
        }
        "procedure_http_request" => {
            linker.func_wrap(module, name, procedure_http_request_sync_stub)?;
        }
        _ => anyhow::bail!("missing sync Wasmtime stub for async ABI import `{module}::{name}`"),
    }
    Ok(())
}

fn procedure_sleep_until_sync_stub(_: Caller<'_, WasmInstanceEnv>, _: i64) -> wasmtime::Result<i64> {
    wasmtime::bail!("procedure_sleep_until is only available in async instances")
}

fn procedure_http_request_sync_stub(
    _: Caller<'_, WasmInstanceEnv>,
    _: u32,
    _: u32,
    _: u32,
    _: u32,
    _: u32,
) -> wasmtime::Result<u32> {
    wasmtime::bail!("procedure_http_request is only available in async instances")
}

macro_rules! impl_wasmtime_module {
    ($module:ty) => {
        impl module_host_actor::WasmModule for $module {
            type Instance = WasmtimeInstance;
            type InstancePre = Self;
            type ExternType = ExternType;

            fn get_export(&self, s: &str) -> Option<Self::ExternType> {
                self.module
                    .module()
                    .exports()
                    .find(|exp| exp.name() == s)
                    .map(|exp| exp.ty())
            }

            fn for_each_export<E>(&self, mut f: impl FnMut(&str, &Self::ExternType) -> Result<(), E>) -> Result<(), E> {
                self.module
                    .module()
                    .exports()
                    .try_for_each(|exp| f(exp.name(), &exp.ty()))
            }

            fn instantiate_pre(&self) -> Result<Self::InstancePre, InitializationError> {
                Ok(self.clone())
            }
        }
    };
}

impl_wasmtime_module!(WasmtimeModule);
impl_wasmtime_module!(WasmtimeAsyncModule);

fn handle_error_sink_code(code: i32, error: Vec<u8>) -> Result<(), ExecutionError> {
    handle_result_sink_code(code, error).map(drop)
}

pub(super) enum ViewResultSinkError {
    User(String),
    UnexpectedCode(i32),
}

/// Handle the return code from a function using a result sink.
///
/// On success, returns the result bytes.
/// On failure, returns the error message.
fn handle_result_sink_code(code: i32, result: Vec<u8>) -> Result<Vec<u8>, ExecutionError> {
    match code {
        0 => Ok(result),
        CALL_FAILURE => Err(ExecutionError::User(string_from_utf8_lossy_owned(result).into())),
        _ => Err(ExecutionError::Recoverable(anyhow::anyhow!("unknown return code"))),
    }
}

/// Handle the return code from a view function using a result sink.
/// For views, we treat the return code 2 as a successful return using the header format.
fn handle_view_result_sink_code(code: i32, result: Vec<u8>) -> Result<ViewReturnData, ExecutionError> {
    decode_view_result_sink_code(code, result).map_err(|err| match err {
        ViewResultSinkError::User(err) => ExecutionError::User(err.into()),
        ViewResultSinkError::UnexpectedCode(_) => ExecutionError::Recoverable(anyhow::anyhow!("unknown return code")),
    })
}

pub(super) fn decode_view_result_sink_code(code: i32, result: Vec<u8>) -> Result<ViewReturnData, ViewResultSinkError> {
    match code {
        0 => Ok(ViewReturnData::Rows(result.into())),
        2 => Ok(ViewReturnData::HeaderFirst(result.into())),
        CALL_FAILURE => Err(ViewResultSinkError::User(string_from_utf8_lossy_owned(result))),
        _ => Err(ViewResultSinkError::UnexpectedCode(code)),
    }
}

const CALL_FAILURE: i32 = HOST_CALL_FAILURE.get() as i32;

/// Invoke `typed_func` and assert that it doesn't yield.
///
/// Main-lane instances are created with sync Wasmtime support and use [`TypedFunc::call`].
/// Procedure instances are created with async Wasmtime support, but some procedure-side helper
/// calls still must complete without yielding while holding internal transaction state. Those use
/// [`TypedFunc::call_async`] with [`FutureExt::now_or_never`] to enforce immediate completion.
pub(super) fn call_sync_typed_func<Args, Ret>(
    typed_func: &TypedFunc<Args, Ret>,
    mut ctx: impl AsContextMut<Data = WasmInstanceEnv>,
    args: Args,
    supports_async: bool,
) -> anyhow::Result<Ret>
where
    Args: WasmParams + Sync,
    Ret: WasmResults + Sync,
{
    if supports_async {
        let fut = typed_func.call_async(ctx.as_context_mut(), args);
        fut.now_or_never()
            .expect("`call_async` of supposedly synchronous WASM function returned `Poll::Pending`")
            .map_err(Into::into)
    } else {
        typed_func.call(ctx.as_context_mut(), args).map_err(Into::into)
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn call_view_export(
    mut ctx: impl AsContextMut<Data = WasmInstanceEnv>,
    call_view: Option<CallViewType>,
    call_view_anon: Option<CallViewAnonType>,
    view_name: &NamespacedIdentifier,
    fn_ptr: u32,
    sender: Option<Identity>,
    args_source: u32,
    result_sink: u32,
    supports_async: bool,
) -> anyhow::Result<i32> {
    if let Some(sender) = sender {
        let [sender_0, sender_1, sender_2, sender_3] = prepare_identity_for_call(sender);
        let call_view = call_view.ok_or_else(|| {
            anyhow::anyhow!(
                "Module defines view {} but does not export `{}`",
                view_name,
                CALL_VIEW_DUNDER
            )
        })?;

        call_sync_typed_func(
            &call_view,
            ctx.as_context_mut(),
            (fn_ptr, sender_0, sender_1, sender_2, sender_3, args_source, result_sink),
            supports_async,
        )
    } else {
        let call_view_anon = call_view_anon.ok_or_else(|| {
            anyhow::anyhow!(
                "Module defines anonymous view {} but does not export `{}`",
                view_name,
                CALL_VIEW_ANON_DUNDER,
            )
        })?;

        call_sync_typed_func(
            &call_view_anon,
            ctx.as_context_mut(),
            (fn_ptr, args_source, result_sink),
            supports_async,
        )
    }
}

impl module_host_actor::WasmInstancePre for WasmtimeModule {
    type Instance = WasmtimeInstance;

    fn instantiate(&self, env: InstanceEnv, func_names: &FuncNames) -> Result<Self::Instance, InitializationError> {
        instantiate_wasmtime_instance(
            &self.module,
            env,
            func_names,
            false,
            // Instantiate an async-disabled wasmtime instance
            instantiate_sync,
        )
    }
}

impl module_host_actor::WasmInstancePre for WasmtimeAsyncModule {
    type Instance = WasmtimeInstance;

    fn instantiate(&self, env: InstanceEnv, func_names: &FuncNames) -> Result<Self::Instance, InitializationError> {
        instantiate_wasmtime_instance(
            &self.module,
            env,
            func_names,
            true,
            // Instantiate an async-enabled wasmtime instance
            instantiate_async,
        )
    }
}

fn instantiate_sync(
    module: &InstancePre<WasmInstanceEnv>,
    store: &mut Store<WasmInstanceEnv>,
) -> Result<Instance, InitializationError> {
    module
        .instantiate(store)
        .map_err(|e| InitializationError::Instantiation(e.into()))
}

fn instantiate_async(
    module: &InstancePre<WasmInstanceEnv>,
    store: &mut Store<WasmInstanceEnv>,
) -> Result<Instance, InitializationError> {
    let instance_fut = module.instantiate_async(store);
    instance_fut
        .now_or_never()
        .expect("`instantiate_async` did not immediately return `Ready`")
        .map_err(|e| InitializationError::Instantiation(e.into()))
}

fn instantiate_wasmtime_instance(
    module: &InstancePre<WasmInstanceEnv>,
    env: InstanceEnv,
    func_names: &FuncNames,
    supports_async: bool,
    instantiate: impl FnOnce(
        &InstancePre<WasmInstanceEnv>,
        &mut Store<WasmInstanceEnv>,
    ) -> Result<Instance, InitializationError>,
) -> Result<WasmtimeInstance, InitializationError> {
    let env = WasmInstanceEnv::new(env);
    let mut store = Store::new(module.module().engine(), env);

    // Since Wasmtime 48, instantiation checks fuel and the epoch deadline, so both must be set
    // first: a new store has no fuel, and its deadline has already passed.
    store.epoch_deadline_callback(|store| {
        let env = store.data();
        let database = env.instance_env().replica_ctx.database_identity;
        let funcall = env.log_record_function().unwrap_or_default();
        let dur = env.funcall_start().elapsed();
        // TODO(procedure-timing): This measurement is not super meaningful for procedures,
        // which may (will) suspend execution and therefore may not have been continuously running since `env.funcall_start`.
        tracing::warn!(funcall, ?database, "Wasm has been running for {dur:?}");
        Ok(wasmtime::UpdateDeadline::Continue(EPOCH_TICKS_PER_SECOND))
    });

    // Note: this budget is just for instantiation and initializers
    set_store_fuel(&mut store, FunctionBudget::DEFAULT_BUDGET.into());
    store.set_epoch_deadline(EPOCH_TICKS_PER_SECOND);

    let instance = instantiate(module, &mut store)?;

    let mem = Mem::extract(&instance, &mut store).unwrap();
    store.data_mut().instantiate(mem);

    // NativeAOT-LLVM modules are WASI reactors that export `_initialize`
    // to set up the native runtime. This must be called before any other exports.
    // Traditional .NET 8 WASI modules export `_start` instead (which is not called here).
    if let Ok(init) = instance.get_typed_func::<(), ()>(&mut store, "_initialize") {
        call_sync_typed_func(&init, &mut store, (), supports_async).map_err(|err| {
            InitializationError::RuntimeError {
                err,
                func: "_initialize".to_owned(),
            }
        })?;
    }

    for preinit in &func_names.preinits {
        let func = instance.get_typed_func::<(), ()>(&mut store, preinit).unwrap();
        call_sync_typed_func(&func, &mut store, (), supports_async).map_err(|err| {
            InitializationError::RuntimeError {
                err,
                func: preinit.clone(),
            }
        })?;
    }

    if let Ok(init) = instance.get_typed_func::<u32, i32>(&mut store, SETUP_DUNDER) {
        let setup_error = store.data_mut().create_bytes_sink();
        let res = call_sync_typed_func(&init, &mut store, setup_error, supports_async);
        let error = store.data_mut().take_bytes_sink(setup_error);

        let res = res
            .map_err(ExecutionError::Trap)
            .and_then(|code| handle_error_sink_code(code, error));

        res.map_err(|e| match e {
            ExecutionError::User(err) => InitializationError::Setup(err),
            ExecutionError::Recoverable(err) | ExecutionError::Trap(err) => {
                let func = SETUP_DUNDER.to_owned();
                InitializationError::RuntimeError { err, func }
            }
        })?
    }

    let call_reducer = instance
        .get_typed_func(&mut store, CALL_REDUCER_DUNDER)
        .expect("no call_reducer");

    let call_procedure = get_call_procedure(&mut store, &instance);
    let call_view = get_call_view(&mut store, &instance);
    let call_view_anon = get_call_view_anon(&mut store, &instance);
    store
        .data_mut()
        .set_call_view_exports(call_view.clone(), call_view_anon.clone());
    let call_http_handler = get_call_http_handler(&mut store, &instance);
    let call_migration = get_call_migration(&mut store, &instance);

    Ok(WasmtimeInstance {
        store,
        instance,
        call_reducer,
        call_procedure,
        call_view,
        call_view_anon,
        call_http_handler,
        call_migration,
        supports_async,
    })
}

/// Look up the `instance`'s export named by [`CALL_PROCEDURE_DUNDER`].
///
/// Return `None` if the `instance` has no such export.
/// Modules from before the introduction of procedures will not have a `__call_procedure__` export,
/// which is fine because they also won't define any procedures.
///
/// Panics if the `instance` has an export at the expected name,
/// but it is not a function or is a function of an inappropriate type.
/// For new modules, this will be caught during publish.
/// Old modules from before the introduction of procedures might have an export at that name,
/// but it follows the double-underscore pattern of reserved names,
/// so we're fine to break those modules.
fn get_call_procedure(store: &mut Store<WasmInstanceEnv>, instance: &Instance) -> Option<CallProcedureType> {
    // Wasmtime uses `anyhow` for error reporting, vexing library users the world over.
    // This means we can't distinguish between the failure modes of `Instance::get_typed_func`.
    // Instead, we type out the body of that method ourselves,
    // but with error handling appropriate to our needs.
    let export = instance.get_export(store.as_context_mut(), CALL_PROCEDURE_DUNDER)?;

    Some(
        export
            .into_func()
            .unwrap_or_else(|| panic!("{CALL_PROCEDURE_DUNDER} export is not a function"))
            .typed(store)
            .unwrap_or_else(|err| panic!("{CALL_PROCEDURE_DUNDER} export is a function with incorrect type: {err}")),
    )
}

/// Look up the `instance`'s export named by [`CALL_VIEW_DUNDER`].
///
/// Similar to [`get_call_procedure`], but for views.
fn get_call_view(store: &mut Store<WasmInstanceEnv>, instance: &Instance) -> Option<CallViewType> {
    let export = instance.get_export(store.as_context_mut(), CALL_VIEW_DUNDER)?;
    Some(
        export
            .into_func()
            .unwrap_or_else(|| panic!("{CALL_VIEW_DUNDER} export is not a function"))
            .typed(store)
            .unwrap_or_else(|err| panic!("{CALL_VIEW_DUNDER} export is a function with incorrect type: {err}")),
    )
}

/// Look up the `instance`'s export named by [`CALL_VIEW_ANON_DUNDER`].
///
/// Similar to [`get_call_procedure`], but for anonymous views.
fn get_call_view_anon(store: &mut Store<WasmInstanceEnv>, instance: &Instance) -> Option<CallViewAnonType> {
    let export = instance.get_export(store.as_context_mut(), CALL_VIEW_ANON_DUNDER)?;
    Some(
        export
            .into_func()
            .unwrap_or_else(|| panic!("{CALL_VIEW_ANON_DUNDER} export is not a function"))
            .typed(store)
            .unwrap_or_else(|err| panic!("{CALL_VIEW_ANON_DUNDER} export is a function with incorrect type: {err}")),
    )
}

/// Look up the `instance`'s export named by [`CALL_HTTP_HANDLER_DUNDER`].
///
/// Similar to [`get_call_procedure`], but for HTTP handlers.
fn get_call_http_handler(store: &mut Store<WasmInstanceEnv>, instance: &Instance) -> Option<CallHttpHandlerType> {
    let export = instance.get_export(store.as_context_mut(), CALL_HTTP_HANDLER_DUNDER)?;
    let func = export
        .into_func()
        .unwrap_or_else(|| panic!("{CALL_HTTP_HANDLER_DUNDER} export is not a function"));
    Some(match func.typed(&*store) {
        Ok(func) => CallHttpHandlerType::WithSender(func),
        Err(_) => CallHttpHandlerType::WithoutSender(func.typed(store).unwrap_or_else(|err| {
            panic!("{CALL_HTTP_HANDLER_DUNDER} export is a function with incorrect type: {err}")
        })),
    })
}

/// Look up the `instance`'s export named by [`CALL_MIGRATION_DUNDER`].
///
/// Similar to [`get_call_migration`], but for HTTP handlers.
fn get_call_migration(store: &mut Store<WasmInstanceEnv>, instance: &Instance) -> Option<CallMigrationType> {
    let export = instance.get_export(store.as_context_mut(), CALL_MIGRATION_DUNDER)?;
    Some(
        export
            .into_func()
            .unwrap_or_else(|| panic!("{CALL_MIGRATION_DUNDER} export is not a function"))
            .typed(store)
            .unwrap_or_else(|err| panic!("{CALL_MIGRATION_DUNDER} export is a function with incorrect type: {err}")),
    )
}

// `__call_procedure__` takes the same arguments as `__call_reducer__`.
type CallProcedureType = CallReducerType;

/// The function signature of `__call_reducer__`
type CallReducerType = TypedFunc<
    (
        // ReducerId
        u32,
        // sender_0
        u64,
        // sender_1
        u64,
        // sender_2
        u64,
        // sender_3
        u64,
        // connection_id_0
        u64,
        // connection_id_1
        u64,
        // timestamp
        u64,
        // byte source id for args
        u32,
        // byte sink id for return
        u32,
    ),
    i32,
>;

/// The function signature of `__call_view__`
pub(super) type CallViewType = TypedFunc<
    (
        // ViewId
        u32,
        // sender_0
        u64,
        // sender_1
        u64,
        // sender_2
        u64,
        // sender_3
        u64,
        // byte source id for args
        u32,
        // byte sink id for return
        u32,
    ),
    i32,
>;

/// The function signature of `__call_view_anon__`
pub(super) type CallViewAnonType = TypedFunc<
    (
        // ViewId
        u32,
        // byte source id for args
        u32,
        // byte sink id for return
        u32,
    ),
    i32,
>;

/// The `__call_http_handler__` export, in either of its signatures.
pub(super) enum CallHttpHandlerType {
    WithSender(CallHttpHandlerWithSenderType),
    /// Modules built with libraries from before HTTP handlers had a sender export this signature.
    WithoutSender(CallHttpHandlerWithoutSenderType),
}

/// The function signature of `__call_http_handler__`
pub(super) type CallHttpHandlerWithSenderType = TypedFunc<
    (
        // HttpHandlerId
        u32,
        // sender_0
        u64,
        // sender_1
        u64,
        // sender_2
        u64,
        // sender_3
        u64,
        // byte source id for the sender's JWT payload
        u32,
        // timestamp
        u64,
        // byte source id for request metadata
        u32,
        // byte source id for request body
        u32,
        // byte sink id for response metadata
        u32,
        // byte sink id for response body
        u32,
    ),
    i32,
>;

/// The function signature of `__call_http_handler__` without a sender.
pub(super) type CallHttpHandlerWithoutSenderType = TypedFunc<
    (
        // HttpHandlerId
        u32,
        // timestamp
        u64,
        // byte source id for request metadata
        u32,
        // byte source id for request body
        u32,
        // byte sink id for response metadata
        u32,
        // byte sink id for response body
        u32,
    ),
    i32,
>;

/// The function signature of `__call_migration__`
pub(super) type CallMigrationType = TypedFunc<
    (
        // MigrationId
        u32,
        // byte source id for args
        u32,
        // byte sink id for return
        u32,
    ),
    i32,
>;

pub struct WasmtimeInstance {
    store: Store<WasmInstanceEnv>,
    instance: Instance,
    call_reducer: CallReducerType,
    call_procedure: Option<CallProcedureType>,
    call_view: Option<CallViewType>,
    call_view_anon: Option<CallViewAnonType>,
    call_http_handler: Option<CallHttpHandlerType>,
    call_migration: Option<CallMigrationType>,
    supports_async: bool,
}

impl module_host_actor::WasmInstance for WasmtimeInstance {
    fn extract_descriptions(&mut self) -> Result<RawModuleDef, DescribeError> {
        let describer_func_name = DESCRIBE_MODULE_DUNDER;

        let describer = self
            .instance
            .get_typed_func::<u32, ()>(&mut self.store, describer_func_name)
            .map_err(|e| DescribeError::Signature(e.into()))?;

        let sink = self.store.data_mut().create_bytes_sink();

        run_describer(log_traceback, || {
            call_sync_typed_func(&describer, &mut self.store, sink, self.supports_async)
        })?;

        // Fetch the bsatn returned by the describer call.
        let bytes = self.store.data_mut().take_bytes_sink(sink);

        let desc: RawModuleDef = bsatn::from_slice(&bytes).map_err(DescribeError::Decode)?;

        Ok(desc)
    }

    fn replica_ctx(&self) -> &Arc<ReplicaContext> {
        &self.store.data().instance_env().replica_ctx
    }

    fn tx_slot(&self) -> TxSlot {
        self.store.data().instance_env().tx.clone()
    }

    fn set_module_def(&mut self, module_def: Arc<ModuleDef>, module_hash: spacetimedb_lib::Hash) {
        self.store.data_mut().set_module_def(module_def, module_hash);
    }

    #[tracing::instrument(level = "trace", skip_all)]
    fn call_reducer(&mut self, op: ReducerOp<'_>, budget: FunctionBudget) -> module_host_actor::ReducerExecuteResult {
        let store = &mut self.store;

        prepare_store_for_call(store, budget);

        // Prepare sender identity and connection ID, as LITTLE-ENDIAN byte arrays.
        let [sender_0, sender_1, sender_2, sender_3] = prepare_identity_for_call(*op.caller_identity);
        let [conn_id_0, conn_id_1] = prepare_connection_id_for_call(*op.caller_connection_id);

        // Prepare arguments to the reducer + the error sink & start timings.
        let (args_source, errors_sink) = store.data_mut().start_funcall(&op);

        let call_result = call_sync_typed_func(
            &self.call_reducer,
            &mut *store,
            (
                op.id.0,
                sender_0,
                sender_1,
                sender_2,
                sender_3,
                conn_id_0,
                conn_id_1,
                op.timestamp.to_micros_since_unix_epoch() as u64,
                args_source.0,
                errors_sink,
            ),
            self.supports_async,
        );

        let (stats, error) = finish_opcall(store, budget, errors_sink);

        let call_result = call_result
            .map_err(ExecutionError::Trap)
            .and_then(|code| handle_error_sink_code(code, error))
            .map(|_| None);

        module_host_actor::ReducerExecuteResult { stats, call_result }
    }

    fn call_view(&mut self, op: ViewOp<'_>, budget: FunctionBudget) -> module_host_actor::ViewExecuteResult {
        let store = &mut self.store;
        prepare_store_for_call(store, budget);

        // Prepare arguments to the reducer + the error sink & start timings.
        let (args_source, errors_sink) = store.data_mut().start_funcall(&op);

        let call_result = call_view_export(
            &mut *store,
            self.call_view.clone(),
            self.call_view_anon.clone(),
            op.name,
            op.fn_ptr.0,
            Some(*op.sender),
            args_source.0,
            errors_sink,
            self.supports_async,
        );

        let (stats, result_bytes) = finish_opcall(store, budget, errors_sink);

        let call_result = call_result
            .map_err(ExecutionError::Trap)
            .and_then(|code| handle_view_result_sink_code(code, result_bytes));

        module_host_actor::ViewExecuteResult { stats, call_result }
    }

    fn call_view_anon(
        &mut self,
        op: AnonymousViewOp<'_>,
        budget: FunctionBudget,
    ) -> module_host_actor::ViewExecuteResult {
        let store = &mut self.store;
        prepare_store_for_call(store, budget);

        // Prepare arguments to the reducer + the error sink & start timings.
        let (args_source, errors_sink) = store.data_mut().start_funcall(&op);

        let call_result = call_view_export(
            &mut *store,
            self.call_view.clone(),
            self.call_view_anon.clone(),
            op.name,
            op.fn_ptr.0,
            None,
            args_source.0,
            errors_sink,
            self.supports_async,
        );

        let (stats, result_bytes) = finish_opcall(store, budget, errors_sink);

        let call_result = call_result
            .map_err(ExecutionError::Trap)
            .and_then(|code| handle_view_result_sink_code(code, result_bytes));

        module_host_actor::ViewExecuteResult { stats, call_result }
    }

    fn log_traceback(&self, func_type: &str, func: &str, trap: &anyhow::Error) {
        log_traceback(func_type, func, trap)
    }

    #[tracing::instrument(level = "trace", skip_all)]
    async fn call_procedure(
        &mut self,
        op: module_host_actor::ProcedureOp,
        budget: FunctionBudget,
    ) -> (module_host_actor::ProcedureExecuteResult, Option<TransactionOffset>) {
        let store = &mut self.store;
        assert!(self.supports_async, "procedures require an async Wasmtime instance");

        prepare_store_for_call(store, budget);

        // Prepare sender identity and connection ID, as LITTLE-ENDIAN byte arrays.
        let [sender_0, sender_1, sender_2, sender_3] = prepare_identity_for_call(op.caller_identity);
        let [conn_id_0, conn_id_1] = prepare_connection_id_for_call(op.caller_connection_id);

        // Prepare arguments to the reducer + the error sink & start timings.
        let (args_source, result_sink) = store.data_mut().start_funcall(&op);
        store.data_mut().set_procedure_confirmed_reads(op.confirmed_reads);

        let Some(call_procedure) = self.call_procedure.as_ref() else {
            let res = module_host_actor::ProcedureExecuteResult {
                stats: ExecutionStats::default(),
                call_result: Err(anyhow::anyhow!(
                    "Module defines procedure {} but does not export `{}`",
                    op.name,
                    CALL_PROCEDURE_DUNDER,
                )),
            };
            return (res, None);
        };
        let call_result = call_procedure
            .call_async(
                &mut *store,
                (
                    op.id.0,
                    sender_0,
                    sender_1,
                    sender_2,
                    sender_3,
                    conn_id_0,
                    conn_id_1,
                    op.timestamp.to_micros_since_unix_epoch() as u64,
                    args_source.0,
                    result_sink,
                ),
            )
            .await;

        // Close any ongoing anonymous transactions by aborting them,
        // in case of improper ABI use (start but no commit/abort).
        store.data_mut().terminate_dangling_anon_tx();

        // Close the timing span for this procedure and get the BSATN bytes of its result.
        let (stats, result_bytes) = finish_opcall(store, budget, result_sink);

        let call_result = call_result.map_err(anyhow::Error::from).and_then(|code| {
            (code == 0).then_some(result_bytes.into()).ok_or_else(|| {
                anyhow::anyhow!(
                    "{CALL_PROCEDURE_DUNDER} returned unexpected code {code}. Procedures should return code 0 or trap."
                )
            })
        });

        let res = module_host_actor::ProcedureExecuteResult { stats, call_result };

        // Take the last tx offset.
        // Only commits for anonymous transactions currently cause this to advance.
        let tx_offset = store.data_mut().take_procedure_tx_offset();

        (res, tx_offset)
    }

    #[tracing::instrument(level = "trace", skip_all)]
    async fn call_http_handler(
        &mut self,
        op: module_host_actor::HttpHandlerOp,
        budget: FunctionBudget,
    ) -> (module_host_actor::HttpHandlerExecuteResult, Option<TransactionOffset>) {
        let store = &mut self.store;
        prepare_store_for_call(store, budget);

        let (request_source, response_sink) = store.data_mut().start_funcall(&op);
        let request_body_source = store
            .data_mut()
            .create_extra_bytes_source(op.request_body_bytes)
            .expect("failed to register http handler request body");
        let response_body_sink = store.data_mut().create_bytes_sink();

        let Some(call_http_handler) = self.call_http_handler.as_ref() else {
            let res = module_host_actor::HttpHandlerExecuteResult {
                stats: ExecutionStats::default(),
                call_result: Err(anyhow::anyhow!(
                    "Module defines http handler {} but does not export `{}`",
                    op.name,
                    CALL_HTTP_HANDLER_DUNDER,
                )),
            };
            return (res, None);
        };

        let timestamp = op.timestamp.to_micros_since_unix_epoch() as u64;
        let call_result = match call_http_handler {
            CallHttpHandlerType::WithSender(call_http_handler) => {
                let [sender_0, sender_1, sender_2, sender_3] = prepare_identity_for_call(op.caller_identity);
                let sender_jwt_source = store
                    .data_mut()
                    .create_extra_bytes_source(op.caller_jwt_payload.into_boxed_bytes().into())
                    .expect("failed to register http handler sender jwt");
                call_http_handler
                    .call_async(
                        &mut *store,
                        (
                            op.id.0,
                            sender_0,
                            sender_1,
                            sender_2,
                            sender_3,
                            sender_jwt_source.0,
                            timestamp,
                            request_source.0,
                            request_body_source.0,
                            response_sink,
                            response_body_sink,
                        ),
                    )
                    .await
            }
            CallHttpHandlerType::WithoutSender(call_http_handler) => {
                call_http_handler
                    .call_async(
                        &mut *store,
                        (
                            op.id.0,
                            timestamp,
                            request_source.0,
                            request_body_source.0,
                            response_sink,
                            response_body_sink,
                        ),
                    )
                    .await
            }
        };

        store.data_mut().terminate_dangling_anon_tx();

        let (stats, result_bytes, response_body_bytes) =
            finish_http_handler_opcall(store, budget, response_sink, response_body_sink);

        let call_result = call_result.map_err(anyhow::Error::from).and_then(|code| {
            (code == 0)
                .then_some((result_bytes.into(), response_body_bytes.into()))
                .ok_or_else(|| {
                anyhow::anyhow!(
                    "{CALL_HTTP_HANDLER_DUNDER} returned unexpected code {code}. HTTP handlers should return code 0 or trap."
                )
                })
        });

        let res = module_host_actor::HttpHandlerExecuteResult { stats, call_result };

        let tx_offset = store.data_mut().take_procedure_tx_offset();

        (res, tx_offset)
    }

    fn call_migration(&mut self, op: MigrationOp, budget: FunctionBudget) -> module_host_actor::MigrationExecuteResult {
        let Some(call_migration) = &self.call_migration else {
            return module_host_actor::ExecutionResult {
                stats: ExecutionStats::default(),
                call_result: Err(ExecutionError::Trap(anyhow::anyhow!("no migration handler"))),
            };
        };

        let store = &mut self.store;
        prepare_store_for_call(store, budget);

        let (request_source, result_sink) = store.data_mut().start_funcall(&op);

        let call_result = call_migration.call(&mut *store, (op.id.0, request_source.0, result_sink));

        let (stats, result_bytes) = finish_opcall(store, budget, result_sink);

        let call_result = call_result
            .map_err(|e| ExecutionError::Trap(e.into()))
            .and_then(|code| handle_error_sink_code(code, result_bytes));

        module_host_actor::ExecutionResult { stats, call_result }
    }
}

fn set_store_fuel(store: &mut impl AsContextMut, fuel: WasmtimeFuel) {
    store.as_context_mut().set_fuel(fuel.0).unwrap();
}

fn get_store_fuel(store: &impl AsContext) -> WasmtimeFuel {
    WasmtimeFuel(store.as_context().get_fuel().unwrap())
}

fn prepare_store_for_call(store: &mut Store<WasmInstanceEnv>, budget: FunctionBudget) {
    // note that FunctionBudget being a u64 is load-bearing here - although we convert budget right back into
    // EnergyQuanta at the end of this function, from_energy_quanta clamps it to a u64 range.
    // otherwise, we'd return something like `used: i128::MAX - u64::MAX`, which is inaccurate.
    set_store_fuel(store, budget.into());

    // We enable epoch interruption only to log on long-running WASM functions.
    // Our epoch interrupt callback logs and then immediately resumes execution.
    store.set_epoch_deadline(EPOCH_TICKS_PER_SECOND);
}

/// Convert `caller_identity` to the format used by `__call_reducer__` and `__call_procedure__`,
/// i.e. an array of 4 `u64`s.
///
/// Callers should destructure this like:
/// ```ignore
/// # let identity = Identity::ZERO;
/// let [sender_0, sender_1, sender_2, sender_3] = prepare_identity_for_call(identity);
/// ```
fn prepare_identity_for_call(caller_identity: Identity) -> [u64; 4] {
    // Encode this as a LITTLE-ENDIAN byte array
    bytemuck::must_cast(caller_identity.to_byte_array())
}

/// Convert `caller_connection_id` to the format used by `__call_reducer` and `__call_procedure__`,
/// i.e. an array of 2 `u64`s.
///
/// Callers should destructure this like:
/// ```ignore
/// # let connection_id = ConnectionId::ZERO;
/// let [conn_id_0, conn_id_1] = prepare_connection_id_for_call(connection_id);
/// ```
///
fn prepare_connection_id_for_call(caller_connection_id: ConnectionId) -> [u64; 2] {
    // Encode this as a LITTLE-ENDIAN byte array
    bytemuck::must_cast(caller_connection_id.as_le_byte_array())
}

/// Finish the op call and calculate its [`ExecutionStats`].
fn finish_opcall(
    store: &mut Store<WasmInstanceEnv>,
    initial_budget: FunctionBudget,
    result_sink: u32,
) -> (ExecutionStats, Vec<u8>) {
    // Signal that this call is finished. This gets us the timings
    // associated with it, and clears all of the instance state
    // related to it.
    let (timings, ret_bytes) = store.data_mut().finish_funcall(result_sink);

    let remaining_fuel = get_store_fuel(store);
    let remaining: FunctionBudget = remaining_fuel.into();
    let energy = module_host_actor::EnergyStats {
        budget: initial_budget,
        remaining,
    };

    record_memory_size(store);

    let stats = ExecutionStats { energy, timings };
    (stats, ret_bytes)
}

fn record_memory_size(store: &mut Store<WasmInstanceEnv>) {
    let memory_usage = get_memory_size(store);
    store.data_mut().record_memory_size(memory_usage);
}

fn finish_http_handler_opcall(
    store: &mut Store<WasmInstanceEnv>,
    initial_budget: FunctionBudget,
    response_sink: u32,
    response_body_sink: u32,
) -> (ExecutionStats, Vec<u8>, Vec<u8>) {
    let response_body_bytes = store.data_mut().take_bytes_sink(response_body_sink);
    let (stats, response_bytes) = finish_opcall(store, initial_budget, response_sink);
    (stats, response_bytes, response_body_bytes)
}

fn get_memory_size(store: &Store<WasmInstanceEnv>) -> usize {
    store.data().get_mem().memory.data_size(store)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_fuel() {
        let mut store = wasmtime::Store::new(
            &wasmtime::Engine::new(wasmtime::Config::new().consume_fuel(true)).unwrap(),
            (),
        );
        let budget = FunctionBudget::DEFAULT_BUDGET;
        set_store_fuel(&mut store, budget.into());
        store.set_fuel(store.get_fuel().unwrap() - 10).unwrap();
        let remaining: FunctionBudget = get_store_fuel(&store).into();
        let used = budget - remaining;
        assert_eq!(used, FunctionBudget::new(10));
    }

    /// Build a minimal valid WebAssembly module importing `spacetime_10.7::procedure_random_bytes`,
    /// defining 1 page (64 KiB) of linear memory exported as `"memory"`, and exporting
    /// `call(out: i32, len: i32) -> i32` which forwards directly to the host import.
    fn build_procedure_random_bytes_wasm() -> Vec<u8> {
        fn push_section(out: &mut Vec<u8>, id: u8, payload: &[u8]) {
            assert!(payload.len() < 128);
            out.push(id);
            out.push(payload.len() as u8);
            out.extend_from_slice(payload);
        }
        fn push_str(out: &mut Vec<u8>, s: &str) {
            assert!(s.len() < 128);
            out.push(s.len() as u8);
            out.extend_from_slice(s.as_bytes());
        }

        let mut wasm = b"\x00asm\x01\x00\x00\x00".to_vec();

        // Section 1 (Type): type 0 = func (i32, i32) -> i32
        push_section(&mut wasm, 1, &[1, 0x60, 2, 0x7f, 0x7f, 1, 0x7f]);

        // Section 2 (Import): ("spacetime_10.7", "procedure_random_bytes") : func type 0
        let mut import = vec![1];
        push_str(&mut import, "spacetime_10.7");
        push_str(&mut import, "procedure_random_bytes");
        import.extend_from_slice(&[0x00, 0x00]);
        push_section(&mut wasm, 2, &import);

        // Section 3 (Function): func 1 has type 0
        push_section(&mut wasm, 3, &[1, 0]);

        // Section 5 (Memory): 1 page min (64 KiB), 1 page max
        push_section(&mut wasm, 5, &[1, 0x01, 1, 1]);

        // Section 7 (Export): "memory" -> mem 0, "call" -> func 1
        let mut exports = vec![2];
        push_str(&mut exports, "memory");
        exports.extend_from_slice(&[0x02, 0x00]);
        push_str(&mut exports, "call");
        exports.extend_from_slice(&[0x00, 0x01]);
        push_section(&mut wasm, 7, &exports);

        // Section 10 (Code): local.get 0; local.get 1; call 0; end
        let body = [0x00, 0x20, 0x00, 0x20, 0x01, 0x10, 0x00, 0x0b];
        let mut code = vec![1, body.len() as u8];
        code.extend_from_slice(&body);
        push_section(&mut wasm, 10, &code);

        wasm
    }

    #[test]
    fn procedure_random_bytes_wasmtime_entry_point() -> anyhow::Result<()> {
        use crate::host::instance_env::{
            test::{instance_env, relational_db},
            MAX_PROCEDURE_RANDOM_BYTES,
        };
        use spacetimedb_datastore::locking_tx_datastore::ViewCallInfo;
        use spacetimedb_lib::Timestamp;
        use spacetimedb_primitives::{errno, ViewId};
        use spacetimedb_schema::identifier::Identifier;

        let db = relational_db()?;
        let (env, _rt) = instance_env(db)?;

        let engine = wasmtime::Engine::default();
        let mut linker = Linker::new(&engine);
        WasmtimeModule::link_imports(&mut linker)?;

        let module = wasmtime::Module::new(&engine, build_procedure_random_bytes_wasm())?;
        let mut store = Store::new(&engine, WasmInstanceEnv::new(env));
        let instance = linker.instantiate(&mut store, &module)?;
        let mem = Mem::extract(&instance, &mut store).unwrap();
        let memory = mem.memory;
        store.data_mut().instantiate(mem);

        let call = instance.get_typed_func::<(u32, u32), u32>(&mut store, "call")?;

        // Outside any active function call: refused with HOST_CALL_FAILURE.
        assert_eq!(call.call(&mut store, (16, 32))?, errno::HOST_CALL_FAILURE.get() as u32);

        // Inside a reducer: refused with HOST_CALL_FAILURE.
        let (_, sink) = store.data_mut().start_funcall(
            NamespacedIdentifier::from(Identifier::new("test_reducer".into())?),
            bytes::Bytes::new(),
            Timestamp::UNIX_EPOCH,
            FuncCallType::Reducer,
        );
        assert_eq!(call.call(&mut store, (16, 32))?, errno::HOST_CALL_FAILURE.get() as u32);
        store.data_mut().finish_funcall(sink);

        // Inside a view: refused with HOST_CALL_FAILURE.
        let (_, sink) = store.data_mut().start_funcall(
            NamespacedIdentifier::from(Identifier::new("test_view".into())?),
            bytes::Bytes::new(),
            Timestamp::UNIX_EPOCH,
            FuncCallType::View(ViewCallInfo::anonymous(ViewId(1))),
        );
        assert_eq!(call.call(&mut store, (16, 32))?, errno::HOST_CALL_FAILURE.get() as u32);
        store.data_mut().finish_funcall(sink);

        // Inside a procedure: succeeds, fills linear memory, checks bounds and traps.
        let (_, sink) = store.data_mut().start_funcall(
            NamespacedIdentifier::from(Identifier::new("test_procedure".into())?),
            bytes::Bytes::new(),
            Timestamp::UNIX_EPOCH,
            FuncCallType::Procedure,
        );

        // Zero-length requests succeed even with a NULL pointer.
        assert_eq!(call.call(&mut store, (0, 0))?, 0);
        assert_eq!(call.call(&mut store, (16, 0))?, 0);

        // Valid 32-byte reads write distinct random bytes to guest memory.
        assert_eq!(call.call(&mut store, (16, 32))?, 0);
        let first = memory.data(&store)[16..48].to_vec();
        assert!(first.iter().any(|&b| b != 0));

        assert_eq!(call.call(&mut store, (16, 32))?, 0);
        let second = memory.data(&store)[16..48].to_vec();
        assert_ne!(first, second);

        // Oversized length returns NO_SPACE before dereferencing memory.
        assert_eq!(
            call.call(&mut store, (0, (MAX_PROCEDURE_RANDOM_BYTES + 1) as u32))?,
            errno::NO_SPACE.get() as u32
        );

        // NULL pointer with non-zero length traps via `deref_slice_mut`.
        assert!(call.call(&mut store, (0, 16)).is_err());

        // Out-of-bounds pointer traps via `deref_slice_mut`.
        assert!(call.call(&mut store, (65536, 16)).is_err());
        assert!(call.call(&mut store, (65530, 16)).is_err());

        store.data_mut().finish_funcall(sink);
        Ok(())
    }

    #[test]
    fn procedure_random_bytes_wasmtime_start_before_memory_init_does_not_panic() -> anyhow::Result<()> {
        use crate::host::instance_env::test::{instance_env, relational_db};
        use spacetimedb_lib::Timestamp;
        use spacetimedb_primitives::errno;
        use spacetimedb_schema::identifier::Identifier;

        fn push_section(out: &mut Vec<u8>, id: u8, payload: &[u8]) {
            assert!(payload.len() < 128);
            out.push(id);
            out.push(payload.len() as u8);
            out.extend_from_slice(payload);
        }
        fn push_str(out: &mut Vec<u8>, s: &str) {
            assert!(s.len() < 128);
            out.push(s.len() as u8);
            out.extend_from_slice(s.as_bytes());
        }

        // WASM module whose `start` function calls `spacetime_10.7::procedure_random_bytes(0, 16)`
        // during `linker.instantiate` BEFORE `store.data_mut().instantiate(mem)` runs.
        let mut wasm = b"\x00asm\x01\x00\x00\x00".to_vec();
        // Type section: 0=(i32,i32)->i32, 1=()->(), 2=()->i32
        push_section(
            &mut wasm,
            1,
            &[3, 0x60, 2, 0x7f, 0x7f, 1, 0x7f, 0x60, 0, 0, 0x60, 0, 1, 0x7f],
        );
        // Import section: func 0 = spacetime_10.7::procedure_random_bytes (type 0)
        let mut import = vec![1];
        push_str(&mut import, "spacetime_10.7");
        push_str(&mut import, "procedure_random_bytes");
        import.extend_from_slice(&[0x00, 0x00]);
        push_section(&mut wasm, 2, &import);
        // Function section: func 1 (start, type 1), func 2 (get_start_errno, type 2), func 3 (call, type 0)
        push_section(&mut wasm, 3, &[3, 1, 2, 0]);
        // Memory section: 1 page
        push_section(&mut wasm, 5, &[1, 0x01, 1, 1]);
        // Global section: 1 mutable i32 initialized to 0
        push_section(&mut wasm, 6, &[1, 0x7f, 0x01, 0x41, 0x00, 0x0b]);
        // Export section: memory, get_start_errno, call
        let mut exports = vec![3];
        push_str(&mut exports, "memory");
        exports.extend_from_slice(&[0x02, 0x00]);
        push_str(&mut exports, "get_start_errno");
        exports.extend_from_slice(&[0x00, 0x02]);
        push_str(&mut exports, "call");
        exports.extend_from_slice(&[0x00, 0x03]);
        push_section(&mut wasm, 7, &exports);
        // Start section: func 1
        push_section(&mut wasm, 8, &[1]);
        // Code section: start, get_start_errno, call
        let start_body = [0x00, 0x41, 0x00, 0x41, 0x10, 0x10, 0x00, 0x24, 0x00, 0x0b];
        let getter_body = [0x00, 0x23, 0x00, 0x0b];
        let call_body = [0x00, 0x20, 0x00, 0x20, 0x01, 0x10, 0x00, 0x0b];
        let mut code = vec![3];
        code.push(start_body.len() as u8);
        code.extend_from_slice(&start_body);
        code.push(getter_body.len() as u8);
        code.extend_from_slice(&getter_body);
        code.push(call_body.len() as u8);
        code.extend_from_slice(&call_body);
        push_section(&mut wasm, 10, &code);

        let db = relational_db()?;
        let (env, _rt) = instance_env(db)?;
        let engine = wasmtime::Engine::default();
        let mut linker = Linker::new(&engine);
        WasmtimeModule::link_imports(&mut linker)?;

        let module = wasmtime::Module::new(&engine, wasm)?;
        let mut store = Store::new(&engine, WasmInstanceEnv::new(env));

        // Instantiation runs the start function before `store.data_mut().instantiate(mem)` and must
        // refuse with HOST_CALL_FAILURE instead of panicking on uninitialized memory.
        let instance = linker.instantiate(&mut store, &module)?;
        let get_start_errno = instance.get_typed_func::<(), u32>(&mut store, "get_start_errno")?;
        assert_eq!(
            get_start_errno.call(&mut store, ())?,
            errno::HOST_CALL_FAILURE.get() as u32
        );

        // The host remains usable after instantiation and serves bytes once inside a procedure.
        let mem = Mem::extract(&instance, &mut store).unwrap();
        let memory = mem.memory;
        store.data_mut().instantiate(mem);
        let call = instance.get_typed_func::<(u32, u32), u32>(&mut store, "call")?;
        let (_, sink) = store.data_mut().start_funcall(
            NamespacedIdentifier::from(Identifier::new("test_procedure".into())?),
            bytes::Bytes::new(),
            Timestamp::now(),
            FuncCallType::Procedure,
        );
        assert_eq!(call.call(&mut store, (16, 32))?, 0);
        assert!(memory.data(&store)[16..48].iter().any(|&b| b != 0));
        store.data_mut().finish_funcall(sink);
        Ok(())
    }
}
