use spacetimedb_data_structures::error_stream::ErrorStream;
use spacetimedb_lib::db::raw_def::v10::MethodOrAny;
use spacetimedb_lib::db::raw_def::v9::{Lifecycle, RawScopedTypeNameV9};
use spacetimedb_lib::http::ACCEPTABLE_ROUTE_PATH_CHARS_HUMAN_DESCRIPTION;
use spacetimedb_lib::{Hash, ProductType, SumType};
use spacetimedb_primitives::{ColId, ColList, ColSet};
use spacetimedb_sats::algebraic_type::fmt::fmt_algebraic_type;
use spacetimedb_sats::{bsatn::DecodeError, raw_identifier::RawIdentifier, AlgebraicType, AlgebraicTypeRef};
use std::fmt;

use crate::def::{FunctionKind, ScopedTypeName};
use crate::identifier::Identifier;
use crate::type_for_generate::ClientCodegenError;

/// A stream of validation errors, defined using the `ErrorStream` type.
pub type ValidationErrors = ErrorStream<ValidationError>;

/// A single validation error.
///
/// Many variants of this enum store `RawIdentifier`s rather than `Identifier`s.
/// This is because we want to support reporting errors about module entities with invalid names.
#[derive(thiserror::Error, Debug, PartialOrd, Ord, PartialEq, Eq)]
#[non_exhaustive]
pub enum ValidationError {
    #[error("name `{name}` is used for multiple entities")]
    DuplicateName { name: RawIdentifier },
    #[error("name `{name}` is used for multiple types")]
    DuplicateTypeName { name: ScopedTypeName },
    #[error("Multiple reducers defined for lifecycle event {lifecycle:?}")]
    DuplicateLifecycle { lifecycle: Lifecycle },
    #[error("the {lifecycle:?} reducer `{reducer}` must take exactly one `{expected}`")]
    FileLifecycleSignature {
        lifecycle: Lifecycle,
        reducer: RawIdentifier,
        expected: &'static str,
    },
    #[error("module contains invalid identifier: {error}")]
    IdentifierError { error: IdentifierError },
    #[error("table `{}` has unnamed column `{}`, which is forbidden.", column.table, column.column)]
    UnnamedColumn { column: RawColumnName },
    #[error("type `{type_name:?}` is not annotated with a custom ordering, but uses one: {bad_type}")]
    TypeHasIncorrectOrdering {
        type_name: RawScopedTypeNameV9,
        ref_: AlgebraicTypeRef,
        /// Could be a sum or product.
        bad_type: PrettyAlgebraicType,
    },
    #[error("column `{column}` referenced by def {def} not found in table `{table}`")]
    ColumnNotFound {
        table: RawIdentifier,
        def: RawIdentifier,
        column: ColId,
    },
    #[error(
        "{column} type {ty} does not match corresponding element at position {pos} in product type `{product_type}`"
    )]
    ColumnDefMalformed {
        column: RawColumnName,
        ty: PrettyAlgebraicType,
        pos: ColId,
        product_type: PrettyAlgebraicType,
    },
    #[error("table `{table}` has multiple primary key annotations")]
    RepeatedPrimaryKey { table: RawIdentifier },
    #[error("Attempt to define {column} with more than 1 auto_inc sequence")]
    OneAutoInc { column: RawColumnName },
    #[error("No index found to support unique constraint `{constraint}` for columns `{columns:?}`")]
    UniqueConstraintWithoutIndex { constraint: RawIdentifier, columns: ColSet },
    #[error("Direct index does not support type `{ty}` in column `{column}` in index `{index}`")]
    DirectIndexOnBadType {
        index: RawIdentifier,
        column: RawIdentifier,
        ty: PrettyAlgebraicType,
    },
    #[error("def `{def}` has duplicate columns: {columns:?}")]
    DuplicateColumns { def: RawIdentifier, columns: ColList },
    #[error("invalid sequence column type: {column} with type `{column_type:?}` in sequence `{sequence}`")]
    InvalidSequenceColumnType {
        sequence: RawIdentifier,
        column: RawColumnName,
        column_type: PrettyAlgebraicType,
    },
    #[error("sequence definition `{sequence}` specifies unsupported option `{option}` with value {supplied_value}, should be {expected_value}")]
    InvalidSequenceDefOption {
        sequence: RawIdentifier,
        option: &'static str,
        supplied_value: i128,
        expected_value: &'static str,
    },
    #[error("View {view} has invalid return type {ty}")]
    InvalidViewReturnType {
        view: RawIdentifier,
        ty: PrettyAlgebraicType,
    },
    #[error("View {view} referenced by primary key definition not found")]
    ViewPrimaryKeyViewNotFound { view: RawIdentifier },
    #[error("View {view} has multiple primary key definitions")]
    RepeatedViewPrimaryKey { view: RawIdentifier },
    #[error("View {view} has multiple primary key columns: {columns:?}")]
    MultipleViewPrimaryKeyColumns {
        view: RawIdentifier,
        columns: Vec<RawIdentifier>,
    },
    #[error("Primary key column {column} for view {view} not found")]
    ViewPrimaryKeyColumnNotFound { view: RawIdentifier, column: RawIdentifier },
    #[error("View {view} has parameters and cannot have a primary key")]
    ViewPrimaryKeyWithParams { view: RawIdentifier },
    #[error("View {view} has a float parameter `{param}`, which views can't take yet")]
    ViewFloatParam { view: RawIdentifier, param: RawIdentifier },
    #[error("Table {table} has invalid product_type_ref {ref_}")]
    InvalidProductTypeRef {
        table: RawIdentifier,
        ref_: AlgebraicTypeRef,
    },
    #[error("Type {type_name:?} has invalid ref: {ref_}")]
    InvalidTypeRef {
        type_name: RawScopedTypeNameV9,
        ref_: AlgebraicTypeRef,
    },
    #[error("A scheduled table must have columns `scheduled_id: u64` and `scheduled_at: ScheduledAt`, but table `{table}` has columns {columns:?}")]
    ScheduledIncorrectColumns { table: RawIdentifier, columns: ProductType },
    #[error("error at {location}: {error}")]
    ClientCodegenError {
        location: TypeLocation,
        error: ClientCodegenError,
    },
    #[error("Missing type definition for ref: {ref_}, holds type: {ty}")]
    MissingTypeDef {
        ref_: AlgebraicTypeRef,
        ty: PrettyAlgebraicType,
    },
    #[error("{column} is primary key but has no unique constraint")]
    MissingPrimaryKeyUniqueConstraint { column: RawColumnName },
    #[error("Table {table} should have a type definition for its product_type_element, but does not")]
    TableTypeNameMismatch { table: Identifier },
    #[error("Schedule {schedule} refers to a scheduled reducer or procedure {function} that does not exist")]
    MissingScheduledFunction { schedule: Identifier, function: Identifier },
    #[error("Scheduled {function_kind} {function_name} expected to have type {expected}, but has type {actual}")]
    IncorrectScheduledFunctionParams {
        function_name: RawIdentifier,
        function_kind: FunctionKind,
        expected: PrettyAlgebraicType,
        actual: PrettyAlgebraicType,
    },
    #[error("Table name is reserved for system use: {table}")]
    TableNameReserved { table: Identifier },
    #[error("Row-level security invalid: `{error}`, query: `{sql}")]
    InvalidRowLevelQuery { sql: String, error: String },
    #[error("Failed to deserialize default value for table {table} column {col_id}: {err}")]
    ColumnDefaultValueMalformed {
        table: RawIdentifier,
        col_id: ColId,
        err: DecodeError,
    },
    #[error("Multiple default values for table {table} column {col_id}")]
    MultipleColumnDefaultValues { table: RawIdentifier, col_id: ColId },
    #[error("Table {table} not found")]
    TableNotFound { table: RawIdentifier },
    #[error("table {table} has more than one cache policy")]
    DuplicateTableCachePolicy { table: Identifier },
    #[error("index {index} on table {table} must use btree for a disk or object cache policy")]
    CachePolicyRequiresBTree { table: Identifier, index: RawIdentifier },
    #[error("table {table} is assigned in multiple outboxes")]
    DuplicateOutbox { table: Identifier },
    #[error("outbox table {} not found", table_name)]
    MissingOutboxTable { table_name: RawIdentifier },
    #[error("on_result reducer {reducer_name} for outbox {table} does not exist")]
    MissingOutboxOnResult {
        table: Identifier,
        reducer_name: RawIdentifier,
    },
    #[error("on_result reducer {reducer_name} for outbox {table} expected parameters {expected}, but has {actual}")]
    IncorrectOutboxOnResultParams {
        table: Identifier,
        reducer_name: RawIdentifier,
        expected: PrettyAlgebraicType,
        actual: PrettyAlgebraicType,
    },
    #[error(
        "on_result reducer {reducer_name} for outbox {table} must be an unqualified name in the same module; cross-module callbacks are not supported"
    )]
    OutboxOnResultMustBeLocal {
        table: Identifier,
        reducer_name: RawIdentifier,
    },
    #[error("outbox table {table} must not be an event table")]
    OutboxEventTable { table: Identifier },
    #[error("outbox table {table} must not be a scheduled table")]
    OutboxScheduledTable { table: Identifier },
    #[error("outbox table {table} must have a primary key")]
    OutboxMissingPrimaryKey { table: Identifier },
    #[error("outbox table {table} primary key must be u64, found {found}")]
    OutboxInvalidPrimaryKey {
        table: Identifier,
        found: PrettyAlgebraicType,
    },
    #[error("outbox table {table} must have exactly one non-primary-key identity target column")]
    OutboxTargetColumnMissing { table: Identifier },
    #[error("outbox table {table} must not have multiple non-primary-key identity target columns")]
    OutboxTargetColumnAmbiguous { table: Identifier },
    #[error("outbox table {table} argument column {column} does not exist")]
    OutboxArgumentColumnNotFound { table: Identifier, column: ColId },
    #[error("Name {name} is used for multiple reducers, procedures and/or views")]
    DuplicateFunctionName { name: Identifier },
    #[error("HTTP handler name {name} is used for multiple HTTP handlers")]
    DuplicateHttpHandlerName { name: Identifier },
    #[error("HTTP route duplicates method {method:?} for path {path}")]
    DuplicateHttpRoute { path: RawIdentifier, method: MethodOrAny },
    #[error(
        "HTTP route path `{path}` is invalid; allowed characters are {allowed}",
        allowed = ACCEPTABLE_ROUTE_PATH_CHARS_HUMAN_DESCRIPTION
    )]
    InvalidHttpRoutePath { path: RawIdentifier },
    #[error("HTTP route refers to unknown HTTP handler `{handler}`")]
    MissingHttpHandler { handler: RawIdentifier },
    #[error("lifecycle event {lifecycle:?} without reducer")]
    LifecycleWithoutReducer { lifecycle: Lifecycle },
    #[error("lifecycle event {lifecycle:?} assigned multiple reducers")]
    DuplicateLifeCycle { lifecycle: Lifecycle },
    #[error("table {table} is assigned in multiple schedules")]
    DuplicateSchedule { table: Identifier },
    #[error("scheduled table {table} must not be an event table")]
    ScheduledEventTable { table: Identifier },
    #[error("table {} corresponding to schedule {} not found", table_name, schedule_name)]
    MissingScheduleTable {
        table_name: RawIdentifier,
        schedule_name: Identifier,
    },
    #[error("reducer {reducer_name} has invalid return type: found Result<{ok_type}, {err_type}>")]
    InvalidReducerReturnType {
        reducer_name: RawIdentifier,
        ok_type: PrettyAlgebraicType,
        err_type: PrettyAlgebraicType,
    },
    #[error(
        "lifecycle event {lifecycle:?} is not permitted in submodule under namespace `{namespace}`; \
         lifecycle reducers may only be declared in the root module"
    )]
    LifecycleInSubmodule { lifecycle: Lifecycle, namespace: String },
    #[error("submodule namespace `{namespace}` is {len} bytes, which exceeds the 63-byte limit")]
    NamespaceTooLong { namespace: RawIdentifier, len: usize },
    #[error(
        "naming conflict between {kind} `{name}` and submodule namespace `{namespace}`; \
         a {kind} cannot share its accessor name with a namespace mounted in the same module"
    )]
    NamespaceNameConflict {
        kind: &'static str,
        name: RawIdentifier,
        namespace: RawIdentifier,
    },
    #[error("invalid environment declaration: {0}")]
    Environment(#[from] spacetimedb_lib::environment::EnvironmentSchemaError),
    #[error("submodule {namespace:?} cannot declare environment variables")]
    EnvironmentInSubmodule { namespace: String },
    #[error("submodule def for migration from schema with hash {schema_hash} contains disallowed sections")]
    InvalidMigrationSubmodule { schema_hash: Hash },
}

/// A wrapper around an `AlgebraicType` that implements `fmt::Display`.
#[derive(PartialOrd, Ord, PartialEq, Eq)]
pub struct PrettyAlgebraicType(pub AlgebraicType);

impl fmt::Display for PrettyAlgebraicType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt_algebraic_type(&self.0).fmt(f)
    }
}
impl fmt::Debug for PrettyAlgebraicType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        <Self as fmt::Display>::fmt(self, f)
    }
}
impl From<AlgebraicType> for PrettyAlgebraicType {
    fn from(ty: AlgebraicType) -> Self {
        Self(ty)
    }
}
impl From<ProductType> for PrettyAlgebraicType {
    fn from(ty: ProductType) -> Self {
        let ty: AlgebraicType = ty.into();
        Self(ty)
    }
}
impl From<SumType> for PrettyAlgebraicType {
    fn from(ty: SumType) -> Self {
        let ty: AlgebraicType = ty.into();
        Self(ty)
    }
}

/// A place a type can be located in a module.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TypeLocation {
    /// A reducer argument.
    ReducerArg {
        reducer_name: RawIdentifier,
        position: usize,
        arg_name: Option<RawIdentifier>,
    },
    /// A procedure argument.
    ProcedureArg {
        procedure_name: RawIdentifier,
        position: usize,
        arg_name: Option<RawIdentifier>,
    },
    /// A view argument.
    ViewArg {
        view_name: RawIdentifier,
        position: usize,
        arg_name: Option<RawIdentifier>,
    },
    /// A procedure return type.
    ProcedureReturn { procedure_name: RawIdentifier },
    /// A view return type.
    ViewReturn { view_name: RawIdentifier },
    /// A type in the typespace.
    InTypespace {
        /// The reference to the type within the typespace.
        ref_: AlgebraicTypeRef,
    },
}

impl fmt::Display for TypeLocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TypeLocation::ReducerArg {
                reducer_name,
                position,
                arg_name,
            } => {
                write!(f, "reducer `{reducer_name}` argument {position}")?;
                if let Some(arg_name) = arg_name {
                    write!(f, " (`{arg_name}`)")?;
                }
                Ok(())
            }
            TypeLocation::ProcedureArg {
                procedure_name,
                position,
                arg_name,
            } => {
                write!(f, "procedure `{procedure_name}` argument {position}")?;
                if let Some(arg_name) = arg_name {
                    write!(f, " (`{arg_name}`)")?;
                }
                Ok(())
            }
            TypeLocation::ViewArg {
                view_name,
                position,
                arg_name,
            } => {
                write!(f, "view `{view_name}` argument {position}")?;
                if let Some(arg_name) = arg_name {
                    write!(f, " (`{arg_name}`)")?;
                }
                Ok(())
            }
            TypeLocation::ProcedureReturn { procedure_name } => {
                write!(f, "procedure `{procedure_name}` return value")
            }
            TypeLocation::ViewReturn { view_name } => {
                write!(f, "view `{view_name}` return value")
            }
            TypeLocation::InTypespace { ref_ } => {
                write!(f, "typespace ref `{ref_}`")
            }
        }
    }
}

/// The name of a column.
#[derive(Debug, PartialOrd, Ord, PartialEq, Eq)]
pub struct RawColumnName {
    /// The table the column is in.
    pub table: RawIdentifier,
    /// The name of the column. This may be an integer if the column is unnamed.
    pub column: RawIdentifier,
}

impl RawColumnName {
    /// Create a new `RawColumnName`.
    pub fn new(table: impl Into<RawIdentifier>, column: impl Into<RawIdentifier>) -> Self {
        Self {
            table: table.into(),
            column: column.into(),
        }
    }
}

impl fmt::Display for RawColumnName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "table `{}` column `{}`", self.table, self.column)
    }
}

/// A reason that a string the user used is not allowed.
#[derive(thiserror::Error, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum IdentifierError {
    /// The identifier is not in Unicode Normalization Form C.
    ///
    /// TODO(1.0): We should *canonicalize* identifiers,
    /// rather than simply *rejecting* non-canonicalized identifiers.
    /// However, this will require careful testing of codegen in both modules and clients,
    /// to ensure that the canonicalization is done consistently.
    /// Otherwise, strange name errors will result.
    #[error(
        "Identifier `{name}` is not in normalization form C according to Unicode Standard Annex 15 \
        (http://www.unicode.org/reports/tr15/) and cannot be used for entities in a module."
    )]
    NotCanonicalized { name: RawIdentifier },

    /// The identifier is reserved.
    #[error("Identifier `{name}` is reserved by spacetimedb and cannot be used for entities in a module.")]
    Reserved { name: RawIdentifier },

    #[error(
        "Identifier `{name}`'s starting character '{invalid_start}' is neither an underscore ('_') nor a \
        Unicode XID_start character (according to Unicode Standard Annex 31, https://www.unicode.org/reports/tr31/) \
        and cannot be used for entities in a module."
    )]
    InvalidStart { name: RawIdentifier, invalid_start: char },

    #[error(
        "Identifier `{name}` contains a character '{invalid_continue}' that is not an XID_continue character \
        (according to Unicode Standard Annex 31, https://www.unicode.org/reports/tr31/) \
        and cannot be used for entities in a module."
    )]
    InvalidContinue {
        name: RawIdentifier,
        invalid_continue: char,
    },
    // This is not a particularly useful error without a link to WHICH identifier is empty.
    #[error("Empty identifiers are forbidden.")]
    Empty {},
}
