use anyhow::Context;
use bytes::Bytes;
use bytestring::ByteString;
use derive_more::Display;
use enum_map::Enum;
use once_cell::sync::OnceCell;
use spacetimedb_lib::bsatn;
use spacetimedb_lib::de::{serde::SeedWrapper, DeserializeSeed};
use spacetimedb_lib::ProductValue;
use spacetimedb_schema::def::deserialize::{ArgsSeed, FunctionDef};
use spacetimedb_schema::def::ModuleDef;

pub mod ai_gateway;
mod disk_storage;
mod host_controller;
mod idc;
pub mod idc_actor;
mod module_common;
#[allow(clippy::too_many_arguments)]
pub mod module_host;
pub mod scheduler;
pub mod wasmtime;

// Visible for integration testing.
pub mod instance_env;
pub mod v8; // only pub for testing
mod wasm_common;

pub use disk_storage::DiskStorage;
pub use host_controller::{
    extract_schema, BootstrapCompletion, CallProcedureReturn, CallResult, ExternalDurability, ExternalStorage,
    HostController, HostRuntimeConfig, InitialEnvironmentSource, MigratePlanResult, ModuleHostWithBootstrap,
    ProcedureCallResult, ProgramStorage, ReducerCallResult, ReducerCallResultWithTxOffset, ReducerOutcome,
};
pub use idc_actor::IdcConfig;
pub use module_host::{
    IdcDeliveryFailure, IdcReducerCallOutcome, InitDatabaseResult, ModuleHost, NoSuchModule, ProcedureCallError,
    ReducerCallError, UpdateDatabaseResult,
};
pub use scheduler::Scheduler;

/// Encoded arguments to a database function.
///
/// A database function is either a reducer or a procedure.
#[derive(Debug, Clone)]
pub enum FunctionArgs {
    Json(ByteString),
    Bsatn(Bytes),
    Nullary,
}

impl FunctionArgs {
    /// Encodes a view instance's stored args,
    /// so they are decoded and type-checked against the view's params like any other args.
    pub(crate) fn from_view_args(args: &ProductValue) -> Self {
        Self::Bsatn(bsatn::to_vec(args).expect("view args should encode").into())
    }

    fn into_tuple_for_def<Def: FunctionDef>(
        self,
        module: &ModuleDef,
        def: &Def,
    ) -> Result<ArgsTuple, InvalidFunctionArguments> {
        self.into_tuple(module.arg_seed_for(def))
    }

    fn into_tuple<Def: FunctionDef>(self, seed: ArgsSeed<'_, Def>) -> Result<ArgsTuple, InvalidFunctionArguments> {
        self._into_tuple(seed).map_err(|err| InvalidFunctionArguments {
            err,
            function_name: seed.name().clone().into(),
        })
    }
    fn _into_tuple<Def: FunctionDef>(self, seed: ArgsSeed<'_, Def>) -> anyhow::Result<ArgsTuple> {
        Ok(match self {
            FunctionArgs::Json(json) => ArgsTuple {
                tuple: from_json_seed(&json, SeedWrapper(seed))?,
                bsatn: OnceCell::new(),
                json: OnceCell::with_value(json),
            },
            FunctionArgs::Bsatn(bytes) => ArgsTuple {
                tuple: seed.deserialize(bsatn::Deserializer::new(&mut &bytes[..]))?,
                bsatn: OnceCell::with_value(bytes),
                json: OnceCell::new(),
            },
            FunctionArgs::Nullary => {
                anyhow::ensure!(seed.params().elements.is_empty(), "failed to typecheck args");
                ArgsTuple::nullary()
            }
        })
    }
}

#[derive(Debug, Clone)]
pub struct ArgsTuple {
    tuple: ProductValue,
    bsatn: OnceCell<Bytes>,
    json: OnceCell<ByteString>,
}

impl ArgsTuple {
    pub fn nullary() -> Self {
        ArgsTuple {
            tuple: spacetimedb_sats::product![],
            bsatn: OnceCell::with_value(Bytes::new()),
            json: OnceCell::with_value(ByteString::from_static("[]")),
        }
    }

    #[cfg(test)]
    pub(crate) fn tuple(&self) -> &ProductValue {
        &self.tuple
    }

    pub fn get_bsatn(&self) -> &Bytes {
        self.bsatn.get_or_init(|| bsatn::to_vec(&self.tuple).unwrap().into())
    }
    pub fn get_json(&self) -> &ByteString {
        use spacetimedb_sats::ser::serde::SerializeWrapper;
        self.json.get_or_init(|| {
            serde_json::to_string(SerializeWrapper::from_ref(&self.tuple))
                .unwrap()
                .into()
        })
    }
}

impl Default for ArgsTuple {
    fn default() -> Self {
        Self::nullary()
    }
}

// TODO(noa): replace imports from this module with imports straight from primitives.
pub use spacetimedb_primitives::ReducerId;
use spacetimedb_schema::identifier::NamespacedIdentifier;

/// Inner error type for [`InvalidReducerArguments`] and [`InvalidProcedureArguments`].
#[derive(thiserror::Error, Debug)]
#[error("invalid arguments for function {function_name}: {err}")]
pub struct InvalidFunctionArguments {
    #[source]
    err: anyhow::Error,
    /// Qualified for a function in a submodule.
    function_name: NamespacedIdentifier,
}

/// Newtype over [`InvalidFunctionArguments`] which renders with the word "reducer".
#[derive(thiserror::Error, Debug)]
#[error("invalid arguments for reducer {}: {}", .0.function_name, .0.err)]
pub struct InvalidReducerArguments(
    #[from]
    #[source]
    InvalidFunctionArguments,
);

/// Newtype over [`InvalidFunctionArguments`] which renders with the word "procedure".
#[derive(thiserror::Error, Debug)]
#[error("invalid arguments for procedure {}: {}", .0.function_name, .0.err)]
pub struct InvalidProcedureArguments(
    #[from]
    #[source]
    InvalidFunctionArguments,
);

/// Newtype over [`InvalidFunctionArguments`] which renders with the word "view".
#[derive(thiserror::Error, Debug)]
#[error("invalid arguments for view {}: {}", .0.function_name, .0.err)]
pub struct InvalidViewArguments(
    #[from]
    #[source]
    InvalidFunctionArguments,
);

fn from_json_seed<'de, T: serde::de::DeserializeSeed<'de>>(s: &'de str, seed: T) -> anyhow::Result<T::Value> {
    let mut de = serde_json::Deserializer::from_str(s);
    let mut track = serde_path_to_error::Track::new();
    let out = seed
        .deserialize(serde_path_to_error::Deserializer::new(&mut de, &mut track))
        .context(track.path())?;
    de.end()?;
    Ok(out)
}

/// Tags for each call that a `WasmInstanceEnv` can make.
#[derive(Debug, Display, Enum, Clone, Copy, strum::AsRefStr)]
pub enum AbiCall {
    TableIdFromName,
    IndexIdFromName,
    DatastoreTableRowCount,
    DatastoreTableScanBsatn,
    DatastoreIndexScanPointBsatn,
    DatastoreIndexScanRangeBsatn,
    RowIterBsatnAdvance,
    RowIterBsatnClose,
    DatastoreInsertBsatn,
    DatastoreUpdateBsatn,
    DatastoreDeleteByIndexScanPointBsatn,
    DatastoreDeleteByIndexScanRangeBsatn,
    DatastoreDeleteAllByEqBsatn,
    DatastoreClear,
    BytesSourceRead,
    BytesSourceRemainingLength,
    BytesSinkWrite,
    ConsoleLog,
    ConsoleTimerStart,
    ConsoleTimerEnd,
    Identity,
    JwtLength,
    GetJwt,
    EnvGet,
    FileCreate,
    FileCopy,
    FileDelete,
    FileMetadata,
    FileReference,

    VolatileNonatomicScheduleImmediate,

    ProcedureSleepUntil,
    ProcedureStartMutTransaction,
    ProcedureCommitMutTransaction,
    ProcedureAbortMutTransaction,
    ProcedureHttpRequest,
    ProcedureHttpStreamOpen,
    ProcedureHttpStreamRead,
    ProcedureHttpStreamClose,
}
