pub mod abi;
pub mod instrumentation;
pub mod module_host_actor;

use std::fmt;
use std::num::NonZeroU16;
use std::time::Instant;

use super::{scheduler::ScheduleError, AbiCall};
use crate::error::{DBError, DatastoreError, IndexError, NodesError};
use spacetimedb_primitives::errno;
use spacetimedb_sats::typespace::TypeRefError;
use spacetimedb_table::table::UniqueConstraintViolation;

pub const CALL_REDUCER_DUNDER: &str = "__call_reducer__";

pub const CALL_PROCEDURE_DUNDER: &str = "__call_procedure__";

pub const CALL_HTTP_HANDLER_DUNDER: &str = "__call_http_handler__";

pub const CALL_VIEW_DUNDER: &str = "__call_view__";

pub const CALL_VIEW_ANON_DUNDER: &str = "__call_view_anon__";

pub const CALL_MIGRATION_DUNDER: &str = "__call_migration__";

pub const DESCRIBE_MODULE_DUNDER: &str = "__describe_module__";

/// functions with this prefix run prior to __setup__, initializing global variables and the like
pub const PREINIT_DUNDER: &str = "__preinit__";
/// initializes the user code in the module. fallible
pub const SETUP_DUNDER: &str = "__setup__";

#[derive(Debug, Clone)]
#[allow(unused)]
pub enum WasmType {
    I32,
    I64,
    F32,
    F64,
    V128,
    #[allow(clippy::box_collection)]
    Ref(Box<String>),
}

impl fmt::Display for WasmType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            WasmType::I32 => "i32",
            WasmType::I64 => "i64",
            WasmType::F32 => "f32",
            WasmType::F64 => "f64",
            WasmType::V128 => "v128",
            WasmType::Ref(r) => r,
        })
    }
}

impl PartialEq<WasmType> for wasmtime::ValType {
    fn eq(&self, other: &WasmType) -> bool {
        matches!(
            (self, other),
            (Self::I32, WasmType::I32)
                | (Self::I64, WasmType::I64)
                | (Self::F32, WasmType::F32)
                | (Self::F64, WasmType::F64)
                | (Self::V128, WasmType::V128)
        )
    }
}
impl PartialEq<&WasmType> for wasmtime::ValType {
    fn eq(&self, other: &&WasmType) -> bool {
        self.eq(*other)
    }
}
impl From<wasmtime::ValType> for WasmType {
    fn from(ty: wasmtime::ValType) -> WasmType {
        match ty {
            wasmtime::ValType::I32 => WasmType::I32,
            wasmtime::ValType::I64 => WasmType::I64,
            wasmtime::ValType::F32 => WasmType::F32,
            wasmtime::ValType::F64 => WasmType::F64,
            wasmtime::ValType::V128 => WasmType::V128,
            wasmtime::ValType::Ref(ty) => WasmType::Ref(Box::new(ty.to_string())),
        }
    }
}

#[derive(Debug)]
pub struct FuncSig<T: AsRef<[WasmType]>> {
    params: T,
    results: T,
}
impl<T: AsRef<[WasmType]>> fmt::Display for FuncSig<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "(func")?;
        let (params, results) = (self.params.as_ref(), self.results.as_ref());
        if !params.is_empty() {
            write!(f, " (param")?;
            for p in params {
                write!(f, " {p}")?;
            }
            write!(f, ")")?;
        }
        if !results.is_empty() {
            write!(f, " (result")?;
            for r in results {
                write!(f, " {r}")?;
            }
            write!(f, ")")?;
        }
        write!(f, ")")
    }
}
type StaticFuncSig = FuncSig<&'static [WasmType]>;
type BoxFuncSig = FuncSig<Box<[WasmType]>>;
impl StaticFuncSig {
    const fn new(params: &'static [WasmType], results: &'static [WasmType]) -> Self {
        Self { params, results }
    }
}
impl<T: AsRef<[WasmType]>> PartialEq<FuncSig<T>> for wasmtime::ExternType {
    fn eq(&self, other: &FuncSig<T>) -> bool {
        self.func()
            .is_some_and(|f| f.params().eq(other.params.as_ref()) && f.results().eq(other.results.as_ref()))
    }
}
impl FuncSigLike for wasmtime::ExternType {
    fn to_func_sig(&self) -> Option<BoxFuncSig> {
        self.func().map(|f| FuncSig {
            params: f.params().map(Into::into).collect(),
            results: f.results().map(Into::into).collect(),
        })
    }
    fn is_memory(&self) -> bool {
        matches!(self, wasmtime::ExternType::Memory(_))
    }
}

pub trait FuncSigLike: PartialEq<StaticFuncSig> {
    fn to_func_sig(&self) -> Option<BoxFuncSig>;
    fn is_memory(&self) -> bool;
}

const PREINIT_SIG: StaticFuncSig = FuncSig::new(&[], &[]);
const INIT_SIG: StaticFuncSig = FuncSig::new(&[WasmType::I32], &[WasmType::I32]);
const DESCRIBE_MODULE_SIG: StaticFuncSig = FuncSig::new(&[WasmType::I32], &[]);
const CALL_REDUCER_SIG: StaticFuncSig = FuncSig::new(
    &[
        WasmType::I32, // Reducer ID
        // Sender's `Identity` broken into 4 u64s.
        // ----------------------------------------------------
        WasmType::I64, // `sender_0` contains bytes `[0 ..8 ]`.
        WasmType::I64, // `sender_1` contains bytes `[8 ..16]`.
        WasmType::I64, // `sender_1` contains bytes `[16..24]`.
        WasmType::I64, // `sender_1` contains bytes `[24..32]`.
        // ----------------------------------------------------
        // Caller's `ConnectionId` broken into 2 u64s.
        // ----------------------------------------------------
        WasmType::I64, // `conn_id_0` contains bytes `[0..8 ]`.
        WasmType::I64, // `conn_id_1` contains bytes `[8..16]`.
        // ----------------------------------------------------
        WasmType::I64, // Timestamp
        WasmType::I32, // Args source buffer
        WasmType::I32, // Errors sink buffer
    ],
    &[
        WasmType::I32, // Result code
    ],
);

#[derive(thiserror::Error, Debug)]
pub enum ValidationError {
    #[error("bad {kind} signature for {name:?}; expected {expected} got {actual}")]
    MismatchedSignature {
        kind: &'static str,
        name: Box<str>,
        expected: StaticFuncSig,
        actual: BoxFuncSig,
    },
    #[error("expected {name:?} export to be a {kind} with signature {expected}, but it wasn't a function at all")]
    NotAFunction {
        kind: &'static str,
        name: Box<str>,
        expected: StaticFuncSig,
    },
    #[error("there should be a memory export called \"memory\" but it does not exist")]
    NoMemory,
    #[error("there should be a function called {name:?} but it does not exist")]
    NoFunction { name: &'static str },
    #[error(transparent)]
    TypeRef(#[from] TypeRefError),
}

#[derive(Default)]
pub struct FuncNames {
    pub preinits: Vec<String>,
}
impl FuncNames {
    fn validate_signature<T>(
        kind: &'static str,
        ty: &T,
        name: &str,
        expected: StaticFuncSig,
    ) -> Result<(), ValidationError>
    where
        T: FuncSigLike,
    {
        if *ty == expected {
            Ok(())
        } else {
            let name = name.into();
            Err(match ty.to_func_sig() {
                Some(actual) => ValidationError::MismatchedSignature {
                    kind,
                    name,
                    expected,
                    actual,
                },
                None => ValidationError::NotAFunction { kind, name, expected },
            })
        }
    }
    pub fn update_from_general<T>(&mut self, sym: &str, ty: &T) -> Result<(), ValidationError>
    where
        T: FuncSigLike,
    {
        if sym == SETUP_DUNDER {
            Self::validate_signature("setup", ty, sym, INIT_SIG)?;
        } else if let Some(name) = sym.strip_prefix(PREINIT_DUNDER) {
            Self::validate_signature("preinit", ty, name, PREINIT_SIG)?;
            self.preinits.push(sym.to_owned());
        }
        Ok(())
    }
    pub fn check_required<F, T>(get_export: F) -> Result<(), ValidationError>
    where
        F: Fn(&str) -> Option<T>,
        T: FuncSigLike,
    {
        get_export("memory")
            .filter(|t| t.is_memory())
            .ok_or(ValidationError::NoMemory)?;

        let get_func = |name| get_export(name).ok_or(ValidationError::NoFunction { name });

        let sig = get_func(CALL_REDUCER_DUNDER)?;
        Self::validate_signature("call_reducer", &sig, CALL_REDUCER_DUNDER, CALL_REDUCER_SIG)?;

        let sig = get_func(DESCRIBE_MODULE_DUNDER)?;
        Self::validate_signature("describe_module", &sig, DESCRIBE_MODULE_DUNDER, DESCRIBE_MODULE_SIG)?;

        Ok(())
    }
}

#[derive(thiserror::Error, Debug)]
#[error(transparent)]
pub enum ModuleCreationError {
    WasmCompileError(anyhow::Error),
    Init(#[from] module_host_actor::InitializationError),
    Abi(#[from] abi::AbiVersionError),
}

pub trait ResourceIndex {
    type Resource;
    fn from_u32(i: u32) -> Self;
    fn to_u32(&self) -> u32;
}

macro_rules! decl_index {
    ($name:ident => $resource:ty) => {
        #[derive(Copy, Clone)]
        #[repr(transparent)]
        pub(super) struct $name(pub u32);

        impl ResourceIndex for $name {
            type Resource = $resource;
            fn from_u32(i: u32) -> Self {
                Self(i + 1)
            }
            fn to_u32(&self) -> u32 {
                self.0 - 1
            }
        }

        impl $name {
            // for WasmPointee to work in crate::host::wasmtime
            #[allow(unused)]
            #[doc(hidden)]
            pub(super) fn to_le_bytes(self) -> [u8; 4] {
                self.0.to_le_bytes()
            }
            #[allow(unused)]
            #[doc(hidden)]
            pub(super) fn from_le_bytes(b: [u8; 4]) -> Self {
                Self(u32::from_le_bytes(b))
            }
        }
    };
}

pub struct ResourceSlab<I: ResourceIndex> {
    slab: slab::Slab<I::Resource>,
}

impl<I: ResourceIndex> Default for ResourceSlab<I> {
    fn default() -> Self {
        Self {
            slab: slab::Slab::default(),
        }
    }
}

impl<I: ResourceIndex> ResourceSlab<I> {
    pub fn insert(&mut self, data: I::Resource) -> I {
        let idx = self.slab.insert(data) as u32;
        I::from_u32(idx)
    }

    pub fn len(&self) -> usize {
        self.slab.len()
    }

    pub fn clear(&mut self) {
        self.slab.clear();
    }

    pub fn get_mut(&mut self, handle: I) -> Option<&mut I::Resource> {
        self.slab.get_mut(handle.to_u32() as usize)
    }

    pub fn take(&mut self, handle: I) -> Option<I::Resource> {
        self.slab.try_remove(handle.to_u32() as usize)
    }
}

decl_index!(RowIterIdx => std::vec::IntoIter<Vec<u8>>);
pub(super) type RowIters = ResourceSlab<RowIterIdx>;

pub(crate) struct TimingSpan {
    pub start: Instant,
    pub name: String,
}

impl TimingSpan {
    pub fn new(name: String) -> Self {
        Self {
            start: Instant::now(),
            name,
        }
    }
}

decl_index!(TimingSpanIdx => TimingSpan);
pub(super) type TimingSpanSet = ResourceSlab<TimingSpanIdx>;

/// Converts a [`NodesError`] to an error code, if possible.
pub fn err_to_errno(err: NodesError) -> Result<(NonZeroU16, Option<String>), NodesError> {
    let errno = match err {
        NodesError::NotInTransaction => errno::NOT_IN_TRANSACTION,
        NodesError::NotInAnonTransaction => errno::TRANSACTION_NOT_ANONYMOUS,
        NodesError::WouldBlockTransaction(_) => errno::WOULD_BLOCK_TRANSACTION,
        NodesError::DecodeRow(_) => errno::BSATN_DECODE_ERROR,
        NodesError::DecodeValue(_) => errno::BSATN_DECODE_ERROR,
        NodesError::TableNotFound => errno::NO_SUCH_TABLE,
        NodesError::NoSuchHttpStream => errno::NO_SUCH_BYTES,
        NodesError::InvalidEnvironmentKey => errno::HOST_CALL_FAILURE,
        NodesError::EnvironmentSourceLimit => errno::NO_SPACE,
        NodesError::IndexNotFound => errno::NO_SUCH_INDEX,
        NodesError::IndexNotUnique => errno::INDEX_NOT_UNIQUE,
        NodesError::IndexRowNotFound => errno::NO_SUCH_ROW,
        NodesError::IndexCannotSeekRange => errno::WRONG_INDEX_ALGO,
        NodesError::ScheduleError(ScheduleError::DelayTooLong(_)) => errno::SCHEDULE_AT_DELAY_TOO_LONG,
        NodesError::HttpError(message) => return Ok((errno::HTTP_ERROR, Some(message))),
        NodesError::ReadOnlyTransaction => errno::TRANSACTION_IS_READ_ONLY,
        NodesError::NoSuchFile => errno::NO_SUCH_FILE,
        NodesError::FileTooLarge { .. } => errno::FILE_TOO_LARGE,
        NodesError::FilesUnavailable => errno::FILES_UNAVAILABLE,
        NodesError::FileStoreBusy => errno::FILE_STORE_BUSY,
        NodesError::FileBytesMissing => errno::FILE_BYTES_MISSING,
        NodesError::InvalidContentType => errno::INVALID_CONTENT_TYPE,
        NodesError::Internal(ref internal) => match **internal {
            DBError::Datastore(DatastoreError::Index(IndexError::UniqueConstraintViolation(
                UniqueConstraintViolation {
                    constraint_name: _,
                    table_name: _,
                    cols: _,
                    value: _,
                },
            ))) => errno::UNIQUE_ALREADY_EXISTS,
            _ => return Err(err),
        },
        _ => return Err(err),
    };
    Ok((errno, None))
}

/// Converts a [`NodesError`] to an error code and logs, if possible.
pub fn err_to_errno_and_log<C: From<u16>>(func: AbiCall, err: NodesError) -> anyhow::Result<(C, Option<String>)> {
    let (errno, message) = err_to_errno(err).map_err(|err| AbiRuntimeError { func, err })?;
    log::debug!(
        "abi call to {func} returned an errno: {errno} ({})",
        errno::strerror(errno).unwrap_or("<unknown>")
    );
    Ok((errno.get().into(), message))
}

#[derive(Debug, thiserror::Error)]
#[error("runtime error calling {func}: {err}")]
pub struct AbiRuntimeError {
    pub func: AbiCall,
    #[source]
    pub err: NodesError,
}

macro_rules! abi_funcs {
    ($link_sync:ident,  $link_async:ident) => {
        $link_sync! {
            "spacetime_10.0"::table_id_from_name,
            "spacetime_10.0"::datastore_table_row_count,
            "spacetime_10.0"::datastore_table_scan_bsatn,
            "spacetime_10.0"::row_iter_bsatn_advance,
            "spacetime_10.0"::row_iter_bsatn_close,
            "spacetime_10.0"::datastore_insert_bsatn,
            "spacetime_10.0"::datastore_update_bsatn,
            "spacetime_10.0"::datastore_delete_all_by_eq_bsatn,
            "spacetime_10.0"::bytes_source_read,
            "spacetime_10.0"::bytes_sink_write,
            "spacetime_10.0"::console_log,
            "spacetime_10.0"::console_timer_start,
            "spacetime_10.0"::console_timer_end,
            "spacetime_10.0"::index_id_from_name,
            "spacetime_10.0"::datastore_index_scan_range_bsatn,
            "spacetime_10.0"::datastore_delete_by_index_scan_range_bsatn,
            "spacetime_10.0"::datastore_btree_scan_bsatn,
            "spacetime_10.0"::datastore_delete_by_btree_scan_bsatn,
            "spacetime_10.0"::identity,

            // unstable:
            "spacetime_10.0"::volatile_nonatomic_schedule_immediate,

            "spacetime_10.1"::bytes_source_remaining_length,

            "spacetime_10.2"::get_jwt,

            // The procedure must not be suspended while holding the transaction lock,
            // as this can result in a deadlock; therefore, these ABIs are synchronous.
            "spacetime_10.3"::procedure_start_mut_tx,
            "spacetime_10.3"::procedure_abort_mut_tx,

            "spacetime_10.4"::datastore_index_scan_point_bsatn,
            "spacetime_10.4"::datastore_delete_by_index_scan_point_bsatn,

            "spacetime_10.5"::datastore_clear,
            "spacetime_10.6"::env_get,
            "spacetime_10.7"::file_create,
            "spacetime_10.7"::file_copy,
            "spacetime_10.7"::file_delete,
            "spacetime_10.7"::file_metadata,
            "spacetime_10.7"::file_reference,
            "spacetime_10.8"::procedure_http_stream_close,
        }

        $link_async! {
            // This import is async because it needs to wait for the transaction to be made durable.
            // However, there's no risk of deadlock as the transaction lock is released beforehand.
            "spacetime_10.3"::procedure_commit_mut_tx,
            "spacetime_10.3"::procedure_sleep_until,
            "spacetime_10.3"::procedure_http_request,
            "spacetime_10.8"::procedure_http_stream_open,
            "spacetime_10.8"::procedure_http_stream_read,
        }
    };
}
pub(crate) use abi_funcs;
