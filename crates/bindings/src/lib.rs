#![doc = include_str!("../README.md")]
// ^ if you are working on docs, go read the top comment of README.md please.

use core::cell::{Cell, LazyCell, OnceCell, RefCell};
use core::ops::Deref;
use spacetimedb_lib::bsatn;
use std::rc::Rc;

#[cfg(feature = "unstable")]
mod client_visibility_filter;
pub mod http;
pub mod log_stopwatch;
mod logger;
#[cfg(feature = "rand08")]
mod rng;
#[doc(hidden)]
pub mod rt;
#[doc(hidden)]
pub mod table;
#[cfg(feature = "test-utils")]
pub mod test_utils;

#[doc(hidden)]
pub use spacetimedb_query_builder as query_builder;

#[cfg(feature = "unstable")]
pub use client_visibility_filter::Filter;
pub use log;
#[cfg(feature = "rand08")]
use rand::distributions::{Distribution, Standard};
#[cfg(feature = "rand08")]
pub use rand08 as rand;
#[cfg(feature = "rand08")]
use rand08::RngCore;
#[cfg(feature = "rand08")]
pub use rng::StdbRng;
pub use sats::SpacetimeType;
#[doc(hidden)]
pub use spacetimedb_bindings_macro::__TableHelper;
pub use spacetimedb_bindings_sys as sys;
pub use spacetimedb_lib;
pub use spacetimedb_lib::db::raw_def::v10::CaseConversionPolicy;
pub use spacetimedb_lib::de::{Deserialize, DeserializeOwned};
pub use spacetimedb_lib::sats;
pub use spacetimedb_lib::ser::Serialize;
pub use spacetimedb_lib::AlgebraicValue;
pub use spacetimedb_lib::ConnectionId;
// `FilterableValue` re-exported purely for rustdoc.
#[cfg(feature = "unstable")]
use crate::http::HandlerContext;
use crate::http::HttpClient;
pub use spacetimedb_lib::FilterableValue;
pub use spacetimedb_lib::Identity;
pub use spacetimedb_lib::ScheduleAt;
pub use spacetimedb_lib::TimeDuration;
pub use spacetimedb_lib::Timestamp;
pub use spacetimedb_lib::Uuid;
#[doc(hidden)]
pub use spacetimedb_lib::ViewPrimaryKeyColumn;
pub use spacetimedb_primitives::TableId;
pub use sys::Errno;
pub use table::{
    AutoIncOverflow, PointIndex, PointIndexReadOnly, RangedIndex, RangedIndexReadOnly, Table, TryInsertError,
    UniqueColumn, UniqueColumnReadOnly, UniqueConstraintViolation,
};

pub type ReducerResult = core::result::Result<(), Box<str>>;

pub type ProcedureResult = Vec<u8>;

pub use spacetimedb_bindings_macro::duration;

/// Generates code for registering a row-level security rule.
///
/// This attribute must be applied to a `const` binding of type [`Filter`].
/// It will be interpreted as a filter on the table to which it applies, for all client queries.
/// If a module contains multiple `client_visibility_filter`s for the same table,
/// they will be unioned together as if by SQL `OR`,
/// so that any row permitted by at least one filter is visible.
///
/// The `const` binding's identifier must be unique within the module.
///
/// The query follows the same syntax as a subscription query.
///
/// ## Example:
///
/// ```no_run
/// # #[cfg(target_arch = "wasm32")] mod demo {
/// use spacetimedb::{client_visibility_filter, Filter};
///
/// /// Players can only see what's in their chunk
/// #[client_visibility_filter]
/// const PLAYERS_SEE_ENTITIES_IN_SAME_CHUNK: Filter = Filter::Sql("
///     SELECT * FROM LocationState WHERE chunk_index IN (
///         SELECT chunk_index FROM LocationState WHERE entity_id IN (
///             SELECT entity_id FROM UserState WHERE identity = :sender
///         )
///     )
/// ");
/// # }
/// ```
///
/// Queries are not checked for syntactic or semantic validity
/// until they are processed by the SpacetimeDB host.
/// This means that errors in queries, such as syntax errors, type errors or unknown tables,
/// will be reported during `spacetime publish`, not at compile time.
#[cfg(feature = "unstable")]
#[doc(inline, hidden)] // TODO: RLS filters are currently unimplemented, and are not enforced.
pub use spacetimedb_bindings_macro::client_visibility_filter;

/// Declare a module-level setting.
///
/// Apply this attribute to a `const` item whose name is a known setting:
///
/// ```ignore
/// use spacetimedb::CaseConversionPolicy;
///
/// #[spacetimedb::settings]
/// const CASE_CONVERSION_POLICY: CaseConversionPolicy = CaseConversionPolicy::SnakeCase;
/// ```
///
/// # Known Settings
///
/// | Const Name | Type | Default | Description |
/// |---|---|---|---|
/// | `CASE_CONVERSION_POLICY` | [`CaseConversionPolicy`] | `SnakeCase` | How identifiers are converted to canonical names |
///
/// # Errors
///
/// - Unknown setting name: compile error listing known settings
/// - Duplicate setting: linker error (duplicate symbol)
#[doc(inline)]
pub use spacetimedb_bindings_macro::settings;

/// Declares a table with a particular row type.
///
/// This attribute is applied to a struct type with named fields.
/// This derives [`Serialize`], [`Deserialize`], [`SpacetimeType`], and [`Debug`] for the annotated struct.
///
/// Elements of the struct type are NOT automatically inserted into any global table.
/// They are regular structs, with no special behavior.
/// In particular, modifying them does not automatically modify the database!
///
/// Instead, a type implementing [`Table<Row = Self>`] is generated. This can be looked up in a [`ReducerContext`]
/// using `ctx.db.{table_name}()`. This type represents a handle to a database table, and can be used to
/// iterate and modify the table's elements. It is a view of the entire table -- the entire set of rows at the time of the reducer call.
///
/// # Example
///
/// ```ignore
/// use spacetimedb::{table, ReducerContext};
///
/// #[table(accessor = user, public,
///         index(accessor = popularity_and_username, btree(columns = [popularity, username])),
/// )]
/// pub struct User {
///     #[auto_inc]
///     #[primary_key]
///     pub id: u32,
///     #[unique]
///     pub username: String,
///     #[index(btree)]
///     pub popularity: u32,
/// }
///
/// fn demo(ctx: &ReducerContext) {
///     // Use the name of the table to get a struct
///     // implementing `spacetimedb::Table<Row = User>`.
///     let user: user__TableHandle = ctx.db.user();
///
///     // You can use methods from `spacetimedb::Table`
///     // on the table.
///     log::debug!("User count: {}", user.count());
///     for user in user.iter() {
///         log::debug!("{:?}", user);
///     }
///
///     // For every `#[index(btree)]`, the table has an extra method
///     // for getting a corresponding `spacetimedb::BTreeIndex`.
///     let by_popularity: RangedIndex<_, (u32,), _> =
///         user.popularity();
///     for popular_user in by_popularity.filter(95..) {
///         log::debug!("Popular user: {:?}", popular_user);
///     }
///
///     // There are similar methods for multi-column indexes.
///     let by_popularity_and_username: RangedIndex<_, (u32, String), _> = user.popularity_and_username();
///     for popular_user in by_popularity.filter((100, "a"..)) {
///         log::debug!("Popular user whose name starts with 'a': {:?}", popular_user);
///     }
///
///     // For every `#[unique]` or `#[primary_key]` field,
///     // the table has an extra method that allows getting a
///     // corresponding `spacetimedb::UniqueColumn`.
///     let by_username: spacetimedb::UniqueColumn<_, String, _> = user.id();
///     by_username.delete(&"test_user".to_string());
/// }
/// ```
///
/// See [`Table`], [`RangedIndex`], and [`UniqueColumn`] for more information on the methods available on these types.
///
/// # Browsing generated documentation
///
/// The `#[table]` macro generates different APIs depending on the contents of your table.
///
/// To browse the complete generated API for your tables, run `cargo doc` in your SpacetimeDB module project. Navigate to `[YOUR PROJECT/target/doc/spacetime_module/index.html` in your file explorer, and right click -> open it in a web browser.
///
/// For the example above, we would see three items:
/// - A struct `User`. This is the struct you declared. It stores rows of the table `user`.
/// - A struct `user__TableHandle`. This is an opaque handle that allows you to interact with the table `user`.
/// - A trait `user` containing a single `fn user(&self) -> user__TableHandle`.
///   This trait is implemented for the `db` field of a [`ReducerContext`], allowing you to get a
///   `user__TableHandle` using `ctx.db.user()`.
///
/// # Macro arguments
///
/// The `#[table(...)]` attribute accepts any number of the following arguments, separated by commas.
///
/// Multiple `table` annotations can be present on the same type. This will generate
/// multiple tables of the same row type, but with different names.
///
/// ### `name`
///
/// Specify the name of the table in the database. The name can be any valid Rust identifier.
///
/// The table name is used to get a handle to the table from a [`ReducerContext`].
/// For a table *table*, use `ctx.db.{table}()` to do this.
/// For example:
/// ```ignore
///  #[table(accessor = user)]
///  pub struct User {
///      #[auto_inc]
///      #[primary_key]
///      pub id: u32,
///      #[unique]
///      pub username: String,
///      #[index(btree)]
///      pub popularity: u32,
///  }
///  #[reducer]
///  fn demo(ctx: &ReducerContext) {
///      let user: user__TableHandle = ctx.db.user();
///  }
///  ```
///
/// ### `public` and `private`
///
/// Tables are private by default. This means that clients cannot read their contents
/// or see that they exist.
///
/// If you'd like to make your table publicly accessible by clients,
/// put `public` in the macro arguments (e.g.
/// `#[spacetimedb::table(public)]`). You can also specify `private` if
/// you'd like to be specific.
///
/// This is fully separate from Rust's module visibility
/// system; `pub struct` or `pub(crate) struct` do not affect the table visibility, only
/// the visibility of the items in your own source code.
///
/// ### `index(...)`
///
/// You can specify an index on one or more of the table's columns with the syntax:
/// `index(accessor = my_index, btree(columns = [a, b, c]))`
///
/// You can also just put `#[index(btree)]` on the field itself if you only need
/// a single-column index; see column attributes below.
///
/// A table may declare any number of indexes.
///
/// You can use indexes to efficiently [`filter`](crate::RangedIndex::filter) and
/// [`delete`](crate::RangedIndex::delete) rows. This is encapsulated in the struct [`RangedIndex`].
///
/// For a table *table* and an index *index*, use:
/// ```text
/// ctx.db.{table}().{index}()
/// ```
/// to get a [`RangedIndex`] for a [`ReducerContext`].
///
/// For example:
/// ```ignore
/// let by_id_and_username: spacetimedb::RangedIndex<_, (u32, String), _> =
///     ctx.db.user().by_id_and_username();
/// ```
///
/// ### `scheduled(reducer_name)`
///
/// Used to declare a [scheduled reducer](macro@crate::reducer#scheduled-reducers).
///
/// The annotated struct type must have at least the following fields:
/// - `scheduled_id: u64`
/// - [`scheduled_at: ScheduleAt`](crate::ScheduleAt)
///
/// # Column (field) attributes
///
/// ### `#[auto_inc]`
///
/// Creates an auto-increment constraint.
///
/// When a row is inserted with the annotated field set to `0` (zero),
/// the sequence is incremented, and this value is used instead.
///
/// Can only be used on numeric types.
///
/// May be combined with indexes or unique constraints.
///
/// Note that using `#[auto_inc]` on a field does not also imply `#[primary_key]` or `#[unique]`.
/// If those semantics are desired, those attributes should also be used.
///
/// When `#[auto_inc]` is combined with a unique key,
/// be wary not to manually insert values larger than the allocated sequence value.
/// In this case, the sequence will eventually catch up, allocate a value that's already present,
/// and cause a unique constraint violation.
///
/// ### `#[unique]`
///
/// Creates an unique constraint and index for the annotated field.
///
/// You can [`find`](crate::UniqueColumn::find), [`update`](crate::UniqueColumn::update),
/// and [`delete`](crate::UniqueColumn::delete) rows by their unique columns.
/// This is encapsulated in the struct [`UniqueColumn`].
///
/// For a table *table* and a column *column*, use:
/// ```text
/// ctx.db.{table}().{column}()`
/// ```
/// to get a [`UniqueColumn`] from a [`ReducerContext`].
///
/// For example:
/// ```ignore
/// let by_username: spacetimedb::UniqueColumn<_, String, _> = ctx.db.user().username();
/// ```
///
/// When there is a unique column constraint on the table, insertion can fail if a uniqueness constraint is violated.
/// If we insert two rows which have the same value of a unique column, the second will fail.
/// This will be via a panic with [`Table::insert`] or via a `Result::Err` with [`Table::try_insert`].
///
/// For example:
/// ```no_run
/// # #[cfg(target_arch = "wasm32")] mod demo {
/// use spacetimedb::{
///     table,
///     reducer,
///     ReducerContext,
///     // Make sure to import the `Table` trait to use `insert` or `try_insert`.
///     Table
/// };
///
/// type CountryCode = String;
///
/// #[table(accessor = country)]
/// struct Country {
///     #[unique]
///     code: CountryCode,
///     national_bird: String
/// }
///
/// #[reducer]
/// fn insert_unique_demo(ctx: &ReducerContext) {
///     let result = ctx.db.country().try_insert(Country {
///         code: "AU".into(), national_bird: "Emu".into()
///     });
///     assert!(result.is_ok());
///
///     let result = ctx.db.country().try_insert(Country {
///         code: "AU".into(), national_bird: "Great Egret".into()
///         // Whoops, this was Austria's national bird, not Australia's.
///         // We should have used the country code "AT", not "AU".
///     });
///     // since there's already a country in the database with the code "AU",
///     // SpacetimeDB gives us an error.
///     assert!(result.is_err());
///
///     // The following line would panic, since we use `insert` rather than `try_insert`.
///     // let result = ctx.db.country().insert(Country { code: "CN".into(), national_bird: "Blue Magpie".into() });
///
///     // If we wanted to replace the row for Australia, we can delete it and insert the new row.
///     assert!(ctx.db.country().code().delete("AU".to_string()));
///     ctx.db.country().insert(Country {
///         code: "AU".into(), national_bird: "Australian Emu".into()
///     });
/// }
/// # }
/// ```
///
/// ### `#[primary_key]`
///
/// Implies `#[unique]`. Also generates additional methods client-side for handling updates to the table.
/// <!-- TODO: link to client-side documentation. -->
///
/// ### `#[index(btree)]`
///
/// Creates a single-column index with the specified algorithm.
///
/// It is an error to specify this attribute together with `#[unique]`.
/// Unique constraints implicitly create a unique index, which is accessed using the [`UniqueColumn`] struct instead of the
/// [`RangedIndex`] struct.
///
/// The created index has the same name as the column.
///
/// For a table *table* and an indexed *column*, use:
/// ```text
/// ctx.db.{table}().{column}()
/// ```
/// to get a [`RangedIndex`] from a [`ReducerContext`].
///
/// For example:
///
/// ```ignore
/// ctx.db.cities().latitude()
/// ```
///
/// # Generated code
///
/// For each `[table(accessor = {name})]` annotation on a type `{T}`, generates a struct
/// `{name}__TableHandle` implementing [`Table<Row={T}>`](crate::Table), and a trait that allows looking up such a
/// `{name}Handle` in a [`ReducerContext`].
///
/// The struct `{name}__TableHandle` is public and lives next to the row struct.
/// Users are encouraged not to write the name of this table handle struct,
/// or to store table handles in variables; operate through a `ReducerContext` instead.
///
/// For each named index declaration, add a method to `{name}__TableHandle` for getting a corresponding
/// [`RangedIndex`].
///
/// For each field  with a `#[unique]` or `#[primary_key]` annotation,
/// add a method to `{name}Handle` for getting a corresponding [`UniqueColumn`].
///
/// The following pseudocode illustrates the general idea. Curly braces are used to indicate templated
/// names.
///
/// ```ignore
/// use spacetimedb::{RangedIndex, UniqueColumn, Table, DbView};
///
/// // This generated struct is hidden and cannot be directly accessed.
/// struct {name}__TableHandle { /* ... */ };
///
/// // It is a table handle.
/// impl Table for {name}__TableHandle {
///     type Row = {T};
///     /* ... */
/// }
///
/// // It can be looked up in a `ReducerContext`,
/// // using `ctx.db().{name}()`.
/// trait {name} {
///     fn {name}(&self) -> Row = {T}>;
/// }
/// impl {name} for <ReducerContext as DbContext>::DbView { /* ... */ }
///
/// // Once looked up, it can be used to look up indexes.
/// impl {name}Handle {
///     // For each `#[unique]` or `#[primary_key]` field `{field}` of type `{F}`:
///     fn {field}(&self) -> UniqueColumn<_, {F}, _> { /* ... */ };
///
///     // For each named index `{index}` on fields of type `{(F1, ..., FN)}`:
///     fn {index}(&self) -> RangedIndex<_, {(F1, ..., FN)}, _>;
/// }
/// ```
///
/// [`Table<Row = Self>`]: `Table`
#[doc(inline)]
pub use spacetimedb_bindings_macro::table;

#[doc(hidden)]
pub use spacetimedb_bindings_macro::generated_outbox_table;

/// Declare an outbox table for a reducer in generated module bindings.
///
/// `outbox!(receiver::reducer)` creates a table with a message ID, a target,
/// and one column for each reducer argument. Pass `accessor = custom_outbox`
/// and/or `name = "CustomOutbox"` to override the table's names. Use [`table`]
/// for a custom layout.
/// The receiver must be in scope as a module identifier.
/// If an argument is named `msg_id` or `target`, use [`table`] to name the
/// metadata columns differently.
/// To define multiple outbox tables for the same remote reducer, declare them
/// manually with [`table`].
#[macro_export]
macro_rules! outbox {
    ($module:ident :: $reducer:ident, name = $name:literal, accessor = $accessor:ident $(,)?) => {
        $crate::outbox!($module::$reducer, accessor = $accessor, name = $name);
    };
    ($module:ident :: $reducer:ident $(, accessor = $accessor:ident)? $(, name = $name:literal)? $(,)?) => {
        $module::__spacetimedb_outbox!($reducer, $module $(, accessor = $accessor)? $(, name = $name)?);
    };
}

/// Marks a function as a spacetimedb reducer.
///
/// A reducer is a function with read/write access to the database
/// that can be invoked remotely by [clients].
///
/// Each reducer call runs in its own database transaction,
/// and its updates to the database are only committed if the reducer returns successfully.
///
/// The first argument of a reducer is always a [`&ReducerContext`]. This context object
/// allows accessing the database and viewing information about the caller, among other things.
///
/// After this, a reducer can take any number of arguments.
/// These arguments must implement the [`SpacetimeType`], [`Serialize`], and [`Deserialize`] traits.
/// All of these traits can be derived at once by marking a type with `#[derive(SpacetimeType)]`.
///
/// Reducers may return either `()` or `Result<(), E>` where [`E: std::fmt::Display`](std::fmt::Display).
///
/// ```no_run
/// # #[cfg(target_arch = "wasm32")] mod demo {
/// use spacetimedb::{reducer, SpacetimeType, ReducerContext};
/// use log::info;
/// use std::fmt;
///
/// #[reducer]
/// pub fn hello_world(context: &ReducerContext) {
///     info!("Hello, World!");
/// }
///
/// #[reducer]
/// pub fn add_person(context: &ReducerContext, name: String, age: u16) {
///     // add a "person" to the database.
/// }
///
/// #[derive(SpacetimeType, Debug)]
/// struct Coordinates {
///     x: f32,
///     y: f32,
/// }
///
/// enum AddPlaceError {
///     InvalidCoordinates(Coordinates),
///     InvalidName(String),
/// }
///
/// impl fmt::Display for AddPlaceError {
///     fn fmt(&self, f: &mut fmt::Formatter<'_>) -> Result<(), fmt::Error> {
///         match self {
///             AddPlaceError::InvalidCoordinates(coords) => {
///                 write!(f, "invalid coordinates: {coords:?}")
///             },
///             AddPlaceError::InvalidName(name) => {
///                 write!(f, "invalid name: {name:?}")
///             },
///         }
///     }
/// }
///
/// #[reducer]
/// pub fn add_place(
///     context: &ReducerContext,
///     name: String,
///     x: f32,
///     y: f32,
///     area: f32,
/// ) -> Result<(), AddPlaceError> {
///     // ... add a place to the database...
///     # Ok(())
/// }
/// # }
/// ```
///
/// Reducers may fail by returning a [`Result::Err`](std::result::Result) or by [panicking](std::panic!).
/// Failures will abort the active database transaction.
/// Any changes to the database made by the failed reducer call will be rolled back.
///
/// Reducers are limited in their ability to interact with the outside world.
/// They do not directly return data aside from errors, and have no access to any
/// network or filesystem interfaces.
/// Calling methods from [`std::io`], [`std::net`], or [`std::fs`]
/// inside a reducer will result in runtime errors.
///
/// Reducers can communicate information to the outside world in two ways:
/// - They can modify tables in the database.
///   See the `#[table]`(#table) macro documentation for information on how to declare and use tables.
/// - They can call logging macros from the [`log`] crate.
///   This writes to a private debug log attached to the database.
///   Run `spacetime logs <DATABASE_IDENTITY>` to browse these.
///
/// Reducers are permitted to call other reducers, simply by passing their `ReducerContext` as the first argument.
/// This is a regular function call, and does not involve any network communication. The callee will run within the
/// caller's transaction, and any changes made by the callee will be committed or rolled back with the caller.
///
/// # Lifecycle Reducers
///
/// You can specify special lifecycle reducers that are run at set points in
/// the module's lifecycle. You can have one of each per module.
///
/// These reducers cannot be called manually
/// and may not have any parameters except for `ReducerContext`.
///
/// ### The `init` reducer
///
/// This reducer is marked with `#[spacetimedb::reducer(init)]`. It is run the first time a module is published
/// and any time the database is cleared. (It does not have to be named `init`.)
///
/// If an error occurs when initializing, the module will not be published.
///
/// This reducer can be used to configure any static data tables used by your module. It can also be used to start running [scheduled reducers](#scheduled-reducers).
///
/// ### The `client_connected` reducer
///
/// This reducer is marked with `#[spacetimedb::reducer(client_connected)]`. It is run when a client connects to the SpacetimeDB module.
/// Their identity can be found in the sender value of the `ReducerContext`.
///
/// If an error occurs in the reducer, the client will be disconnected.
///
/// ### The `client_disconnected` reducer
///
/// This reducer is marked with `#[spacetimedb::reducer(client_disconnected)]`. It is run when a client disconnects from the SpacetimeDB module.
/// Their identity can be found in the sender value of the `ReducerContext`.
///
/// If an error occurs in the disconnect reducer,
/// the client is still recorded as disconnected.
///
// TODO(docs): Move these docs to be on `table`, rather than `reducer`. This will reduce duplication with procedure docs.
/// # Scheduled reducers
///
/// In addition to life cycle annotations, reducers can be made **scheduled**.
/// This allows calling the reducers at a particular time, or in a loop.
/// This can be used for game loops.
///
/// The scheduling information for a reducer is stored in a table.
/// This table has two mandatory fields:
/// - A primary key that identifies scheduled reducer calls.
/// - A [`ScheduleAt`] field that says when to call the reducer.
///
/// Managing timers with a scheduled table is as simple as inserting or deleting rows from the table.
/// This makes scheduling transactional in SpacetimeDB. If a reducer A first schedules B but then errors for some other reason, B will not be scheduled to run.
///
/// A [`ScheduleAt`] can be created from a [`spacetimedb::Timestamp`](crate::Timestamp), in which case the reducer will be scheduled once,
/// or from a [`std::time::Duration`], in which case the reducer will be scheduled in a loop. In either case the conversion can be performed using [`Into::into`].
///
/// ```no_run
/// # #[cfg(target_arch = "wasm32")] mod demo {
/// use spacetimedb::{table, reducer, ReducerContext, Timestamp, TimeDuration, ScheduleAt, Table};
/// use log::debug;
///
/// // First, we declare the table with scheduling information.
///
/// #[table(accessor = send_message_schedule, scheduled(send_message))]
/// struct SendMessageSchedule {
///     // Mandatory fields:
///     // ============================
///
///     /// An identifier for the scheduled reducer call.
///     #[primary_key]
///     #[auto_inc]
///     scheduled_id: u64,
///
///     /// Information about when the reducer should be called.
///     scheduled_at: ScheduleAt,
///
///     // In addition to the mandatory fields, any number of fields can be added.
///     // These can be used to provide extra information to the scheduled reducer.
///
///     // Custom fields:
///     // ============================
///
///     /// The text of the scheduled message to send.
///     text: String,
/// }
///
/// // Then, we declare the scheduled reducer.
/// // The first argument of the reducer should be, as always, a `&ReducerContext`.
/// // The second argument should be a row of the scheduling information table.
///
/// #[reducer]
/// fn send_message(ctx: &ReducerContext, arg: SendMessageSchedule) -> Result<(), String> {
///     let message_to_send = arg.text;
///
///     // ... send the message ...
///
///     Ok(())
/// }
///
/// // Now, we want to actually start scheduling reducers.
/// // It's convenient to do this inside the `init` reducer.
/// #[reducer(init)]
/// fn init(ctx: &ReducerContext) {
///
///     let current_time = ctx.timestamp;
///
///     let ten_seconds = TimeDuration::from_micros(10_000_000);
///
///     let future_timestamp: Timestamp = ctx.timestamp + ten_seconds;
///     ctx.db.send_message_schedule().insert(SendMessageSchedule {
///         scheduled_id: 1,
///         text:"I'm a bot sending a message one time".to_string(),
///
///         // Creating a `ScheduleAt` from a `Timestamp` results in the reducer
///         // being called once, at exactly the time `future_timestamp`.
///         scheduled_at: future_timestamp.into()
///     });
///
///     let loop_duration: TimeDuration = ten_seconds;
///     ctx.db.send_message_schedule().insert(SendMessageSchedule {
///         scheduled_id: 0,
///         text:"I'm a bot sending a message every 10 seconds".to_string(),
///
///         // Creating a `ScheduleAt` from a `Duration` results in the reducer
///         // being called in a loop, once every `loop_duration`.
///         scheduled_at: loop_duration.into()
///     });
/// }
/// # }
/// ```
///
/// Scheduled reducers are called on a best-effort basis and may be slightly delayed in their execution
/// when a database is under heavy load.
///
/// ### Restricting scheduled reducers
///
/// Scheduled reducers are private: clients cannot call them,
/// except the database owner, who can still call them directly.
/// If a scheduled reducer must reject the owner too,
/// begin it with a check that the caller `Identity` is the module:
///
/// ```no_run
/// # #[cfg(target_arch = "wasm32")] mod demo {
/// use spacetimedb::{reducer, ReducerContext};
///
/// # #[derive(spacetimedb::SpacetimeType)] struct ScheduledArgs {}
///
/// #[reducer]
/// fn scheduled(ctx: &ReducerContext, args: ScheduledArgs) -> Result<(), String> {
///     if ctx.sender() != ctx.database_identity() {
///         return Err("Reducer `scheduled` may not be invoked by clients, only via scheduling.".into());
///     }
///     // Reducer body...
///     # Ok(())
/// }
/// # }
/// ```
///
/// <!-- TODO: SLAs? -->
///
/// [`&ReducerContext`]: `ReducerContext`
/// [clients]: https://spacetimedb.com/docs/intro/key-architecture#client
#[doc(inline)]
pub use spacetimedb_bindings_macro::reducer;

/// Marks a function as a SpacetimeDB procedure.
///
/// A procedure is a function that runs within the database and can be invoked remotely by [clients],
/// but unlike a [`reducer`], a  procedure is not automatically transactional.
/// This allows procedures to perform certain side-effecting operations,
/// but also means that module developers must be more careful not to corrupt the database state
/// when execution aborts or operations fail.
///
/// When in doubt, prefer writing [`reducer`]s unless you need to perform an operation only available to procedures.
///
/// The first argument of a procedure is always `&mut ProcedureContext`.
/// The [`ProcedureContext`] exposes information about the caller and allows side-effecting operations.
///
/// After this, a procedure can take any number of arguments.
/// These arguments must implement the [`SpacetimeType`], [`Serialize`], and [`Deserialize`] traits.
/// All of these traits can be derived at once by marking a type with `#[derive(SpacetimeType)]`.
///
/// A procedure may return any type that implements [`SpacetimeType`], [`Serialize`] and [`Deserialize`].
/// Unlike [reducer]s, SpacetimeDB does not assign any special semantics to [`Result`] return values.
///
/// If a procedure returns successfully (as opposed to panicking), its return value will be sent to the calling client.
/// If a procedure panics, its panic message will be sent to the calling client instead.
/// Procedure arguments and return values are not otherwise broadcast to clients.
///
/// ```no_run
/// # use spacetimedb::{procedure, SpacetimeType, ProcedureContext, Timestamp};
/// #[procedure]
/// fn return_value(ctx: &mut ProcedureContext, arg: MyArgument) -> MyReturnValue {
///     MyReturnValue {
///         a: format!("Hello, {}", ctx.sender()),
///         b: ctx.timestamp,
///     }
/// }
///
/// #[derive(SpacetimeType)]
/// struct MyArgument {
///     val: u32,
/// }
///
/// #[derive(SpacetimeType)]
/// struct MyReturnValue {
///     a: String,
///     b: Timestamp,
/// }
/// ```
///
/// # Blocking operations
///
/// Procedures are allowed to perform certain operations which take time.
/// During the execution of these operations, the procedure's execution will be suspended,
/// allowing other database operations to run in parallel.
///
/// Procedures must not hold open a transaction while performing a blocking operation.
// TODO(procedure-http): add example with an HTTP request.
// TODO(procedure-transaction): document obtaining and using a transaction within a procedure.
///
/// # Scheduled procedures
// TODO(docs): after moving scheduled reducer docs into table section, link there.
///
/// Like [reducer]s, procedures can be made **scheduled**.
/// This allows calling procedures at a particular time, or in a loop.
/// It also allows reducers to enqueue procedure runs.
///
/// Scheduled procedures are called on a best-effort basis and may be slightly delayed in their execution
/// when a database is under heavy load.
///
/// [clients]: https://spacetimedb.com/docs/intro/key-architecture#client
// TODO(procedure-async): update docs and examples with `async`-ness.
#[doc(inline)]
pub use spacetimedb_bindings_macro::procedure;

/// Marks a function as a spacetimedb view.
///
/// A view is a function with read-only access to the database.
///
/// The first argument of a view is always a [`&ViewContext`] or [`&AnonymousViewContext`].
/// The former can only read from the database whereas latter can also access info about the caller.
///
/// After this, a view can take any number of arguments just like reducers.
/// These arguments must implement the [`SpacetimeType`], [`Serialize`], and [`Deserialize`] traits.
/// All of these traits can be derived at once by marking a type with `#[derive(SpacetimeType)]`.
///
/// Views return `Vec<T>` or `Option<T>` where `T` is a `SpacetimeType`.
///
/// ```no_run
/// # mod demo {
/// use spacetimedb::{view, table, AnonymousViewContext, SpacetimeType, ViewContext};
/// use spacetimedb_lib::Identity;
///
/// #[table(accessor = player)]
/// struct Player {
///     #[auto_inc]
///     #[primary_key]
///     id: u64,
///
///     #[unique]
///     identity: Identity,
///
///     #[index(btree)]
///     level: u32,
/// }
///
/// impl Player {
///     fn merge(self, location: Location) -> PlayerAndLocation {
///         PlayerAndLocation {
///             player_id: self.id,
///             level: self.level,
///             x: location.x,
///             y: location.y,
///         }
///     }
/// }
///
/// #[derive(SpacetimeType)]
/// struct PlayerId {
///     id: u64,
/// }
///
/// #[derive(SpacetimeType)]
/// struct PlayerCount {
///     count: u64,
/// }
///
/// #[table(accessor = location, index(accessor = coordinates, btree(columns = [x, y])))]
/// struct Location {
///     #[unique]
///     player_id: u64,
///     x: u64,
///     y: u64,
/// }
///
/// #[derive(SpacetimeType)]
/// struct PlayerAndLocation {
///     player_id: u64,
///     level: u32,
///     x: u64,
///     y: u64,
/// }
///
/// // A view that selects at most one row from a table
/// #[view(accessor = my_player, public)]
/// fn my_player(ctx: &ViewContext) -> Option<Player> {
///     ctx.db.player().identity().find(ctx.sender())
/// }
///
/// // An example of column projection
/// #[view(accessor = my_player_id, public)]
/// fn my_player_id(ctx: &ViewContext) -> Option<PlayerId> {
///     ctx.db.player().identity().find(ctx.sender()).map(|Player { id, .. }| PlayerId { id })
/// }
///
/// // A view that counts the number of rows in a table
/// #[view(accessor = player_count, public)]
/// fn player_count(ctx: &AnonymousViewContext) -> Option<PlayerCount> {
///     Some(PlayerCount {
///         count: ctx.db.player().count(),
///     })
/// }
///
/// // An example of a parameterized view
/// #[view(accessor = players_at_level, public)]
/// fn players_at_level(ctx: &AnonymousViewContext, level: u32) -> Vec<Player> {
///     ctx.db.player().level().filter(level).collect()
/// }
///
/// // An example that is analogous to a semijoin in sql
/// #[view(accessor = players_at_coordinates, public)]
/// fn players_at_coordinates(ctx: &AnonymousViewContext) -> Vec<Player> {
///     ctx
///         .db
///         .location()
///         .coordinates()
///         .filter((3u64, 5u64))
///         .filter_map(|location| ctx.db.player().id().find(location.player_id))
///         .collect()
/// }
///
/// // An example of a join that combines fields from two different tables
/// #[view(accessor = players_with_coordinates, public)]
/// fn players_with_coordinates(ctx: &AnonymousViewContext) -> Vec<PlayerAndLocation> {
///     ctx
///         .db
///         .location()
///         .coordinates()
///         .filter((3u64, 5u64))
///         .filter_map(|location| ctx
///             .db
///             .player()
///             .id()
///             .find(location.player_id)
///             .map(|player| player.merge(location))
///         )
///         .collect()
/// }
/// # }
/// ```
///
/// Just like reducers, views are limited in their ability to interact with the outside world.
/// They have no access to any network or filesystem interfaces.
/// Calling methods from [`std::io`], [`std::net`], or [`std::fs`] will result in runtime errors.
///
/// Views are callable by reducers and other views simply by passing their `ViewContext`..
/// This is a regular function call.
/// The callee will run within the caller's transaction.
///
///
/// [`&ViewContext`]: `ViewContext`
/// [`&AnonymousViewContext`]: `AnonymousViewContext`
#[doc(inline)]
pub use spacetimedb_bindings_macro::view;

pub use spacetimedb_bindings_macro::migration;

pub struct QueryBuilder {}
pub use query_builder::{Query, RawQuery};

/// Declare the complete publish-time environment schema and generate named accessors.
///
/// Fields may be `String`, enums deriving [`EnvironmentValue`], or `Option` of
/// either, including type aliases. Values are supplied on every publish, never
/// in metadata. The macro generates an `EnvAccess` extension trait for a struct
/// named `Env`; import that trait if the declaration lives in another module.
/// The name `get` is reserved for generic checked access.
///
/// ```no_run
/// #[derive(spacetimedb::EnvironmentValue)]
/// pub enum LogLevel {
///     #[env(value = "debug")]
///     Debug,
///     #[env(value = "info")]
///     Info,
/// }
/// #[spacetimedb::env]
/// pub struct Env {
///     pub API_KEY: String,
///     pub LOG_LEVEL: Option<LogLevel>,
/// }
/// fn read(ctx: &spacetimedb::ReducerContext) {
///     let _: String = ctx.env.API_KEY();
///     let _: Option<LogLevel> = ctx.env.LOG_LEVEL();
/// }
/// ```
///
/// Existing `#[env(values("a", "b"))]` field constraints remain supported for
/// `String` and `Option<String>`; enum constraints come from their variants.
#[doc(inline)]
pub use spacetimedb_bindings_macro::env;

/// Derive a typed environment value from an enum with unit variants.
///
/// Each variant accepts its exact Rust name by default. Use
/// `#[env(value = "in progress")]` to map a variant to an arbitrary string,
/// including spaces, capitalization, Unicode or the empty string. Mappings must
/// be distinct, with 1 to 256 variants and at most 8192 UTF-8 bytes per string.
/// Generic enums and variants with payloads are not supported.
///
/// The schema contains only allowed strings. A named environment accessor returns
/// this enum, or `Option<Enum>` for an optional field; generic `env.get` still
/// returns `Option<String>`. Missing required values and unmapped strings panic
/// with the key name only. Other derives and the enum's ordinary serialization
/// are unaffected.
#[doc(inline)]
pub use spacetimedb_bindings_macro::EnvironmentValue;

/// Read-only access to this database's environment store.
///
/// Reads use the current transaction. In a procedure outside a transaction,
/// each read uses a short snapshot; use `with_tx` to read related keys together.
/// Values are stored in plaintext and may be read by database collaborators.
#[derive(Clone, Copy, Debug, Default)]
pub struct Environment {
    /// In native unit tests, reads come from this `TestContext` environment instead of the host.
    #[cfg(all(feature = "test-utils", not(target_arch = "wasm32")))]
    test: Option<test_utils::TestEnvironmentId>,
    _private: (),
}

impl Environment {
    /// Return `None` for an absent declared optional key and `Some("")` for a present empty value.
    /// Keys must be POSIX environment names of at most 256 bytes.
    ///
    /// # Panics
    ///
    /// Panics if the key is undeclared, invalid, or inaccessible in the current host call.
    pub fn get(&self, key: &str) -> Option<String> {
        #[cfg(all(feature = "test-utils", not(target_arch = "wasm32")))]
        if let Some(test) = self.test {
            return test.get(key);
        }
        rt::env_get(key)
    }

    #[cfg(all(feature = "test-utils", not(target_arch = "wasm32")))]
    fn __test(test: test_utils::TestEnvironmentId) -> Self {
        Self {
            test: Some(test),
            _private: (),
        }
    }
}

/// One of two possible types that can be passed as the first argument to a `#[view]`.
/// The other is [`ViewContext`].
/// Use this type if the view does not depend on the caller's identity.
pub struct AnonymousViewContext {
    pub env: Environment,
    pub db: LocalReadOnly,
    pub from: QueryBuilder,
}

impl Default for AnonymousViewContext {
    fn default() -> Self {
        Self {
            env: Environment::default(),
            db: LocalReadOnly::__host(),
            from: QueryBuilder {},
        }
    }
}

impl AnonymousViewContext {
    #[doc(hidden)]
    #[cfg(all(feature = "test-utils", not(target_arch = "wasm32")))]
    pub fn __test(env: Environment, db: LocalReadOnly) -> Self {
        Self {
            env,
            db,
            from: QueryBuilder {},
        }
    }
}
/// One of two possible types that can be passed as the first argument to a `#[view]`.
/// The other is [`AnonymousViewContext`].
/// Use this type if the view depends on the caller's identity.
pub struct ViewContext {
    pub env: Environment,
    sender: Identity,
    pub db: LocalReadOnly,
    pub from: QueryBuilder,
}

impl ViewContext {
    pub fn new(sender: Identity) -> Self {
        Self {
            sender,
            env: Environment::default(),
            db: LocalReadOnly::__host(),
            from: QueryBuilder {},
        }
    }

    /// The `Identity` of the client that invoked the view.
    pub fn sender(&self) -> Identity {
        self.sender
    }

    #[doc(hidden)]
    #[cfg(all(feature = "test-utils", not(target_arch = "wasm32")))]
    pub fn __test(env: Environment, sender: Identity, db: LocalReadOnly) -> Self {
        Self {
            sender,
            env,
            db,
            from: QueryBuilder {},
        }
    }

    /// Obtain an [`AnonymousViewContext`] by dropping `sender`.
    pub fn as_anonymous(&self) -> AnonymousViewContext {
        AnonymousViewContext::default()
    }
}

/// The context that any reducer is provided with.
///
/// This must be the first argument of the reducer. Clients of the module will
/// only see arguments after the `ReducerContext`.
///
/// Includes information about the client calling the reducer and the time of invocation,
/// as well as a view into the module's database.
///
/// If the crate was compiled with the `rand` feature, also includes faculties for random
/// number generation.
///
/// Implements the `DbContext` trait for accessing views into a database.
#[non_exhaustive]
pub struct ReducerContext {
    /// Read-only access to the database environment in this transaction.
    pub env: Environment,
    /// The `Identity` of the client that invoked the reducer.
    sender: Identity,

    /// The time at which the reducer was started.
    pub timestamp: Timestamp,

    /// The `ConnectionId` of the client that invoked the reducer.
    ///
    /// Will be `None` for certain reducers invoked automatically by the host,
    /// including `init` and scheduled reducers.
    connection_id: Option<ConnectionId>,

    sender_auth: AuthCtx,

    #[cfg(all(feature = "test-utils", not(target_arch = "wasm32")))]
    module_identity: Identity,

    /// Allows accessing the local database attached to a module.
    ///
    /// This slightly strange type appears to have no methods, but that is misleading.
    /// The `#[table]` macro uses the trait system to add table accessors to this type.
    /// These are generated methods that allow you to access specific tables.
    ///
    /// For a table named *table*, use `ctx.db.{table}()` to get a handle.
    /// For example:
    /// ```no_run
    /// # mod demo { // work around doctest+index issue
    /// # #![cfg(target_arch = "wasm32")]
    /// use spacetimedb::{table, reducer, ReducerContext};
    ///
    /// #[table(accessor = book)]
    /// #[derive(Debug)]
    /// struct Book {
    ///     #[primary_key]
    ///     id: u64,
    ///     isbn: String,
    ///     name: String,
    ///     #[index(btree)]
    ///     author: String
    /// }
    ///
    /// #[reducer]
    /// fn find_books_by(ctx: &ReducerContext, author: String) {
    ///     let book: book__TableHandle = ctx.db.book();
    ///
    ///     log::debug!("looking up books by {author}...");
    ///     for book in book.author().filter(&author) {
    ///         log::debug!("- {book:?}");
    ///     }
    /// }
    /// # }
    /// ```
    /// See the [`#[table]`](macro@crate::table) macro for more information.
    pub db: Local,

    #[cfg(feature = "rand08")]
    rng: std::cell::OnceCell<StdbRng>,
    /// A counter used for generating UUIDv7 values.
    /// **Note:** must be 0..=u32::MAX
    #[cfg(feature = "rand08")]
    counter_uuid: Cell<u32>,
}

impl ReducerContext {
    #[doc(hidden)]
    pub fn __dummy() -> Self {
        Self {
            env: Environment::default(),
            db: Local::__host(),
            sender: Identity::__dummy(),
            timestamp: Timestamp::UNIX_EPOCH,
            connection_id: None,
            sender_auth: AuthCtx::internal(),
            #[cfg(all(feature = "test-utils", not(target_arch = "wasm32")))]
            module_identity: Identity::ZERO,
            #[cfg(feature = "rand08")]
            rng: std::cell::OnceCell::new(),
            #[cfg(feature = "rand08")]
            counter_uuid: Cell::new(0),
        }
    }

    #[doc(hidden)]
    fn new(db: Local, sender: Identity, connection_id: Option<ConnectionId>, timestamp: Timestamp) -> Self {
        Self {
            env: Environment::default(),
            db,
            sender,
            timestamp,
            connection_id,
            sender_auth: AuthCtx::for_sender(sender, move || connection_id.and_then(rt::get_jwt)),
            #[cfg(all(feature = "test-utils", not(target_arch = "wasm32")))]
            module_identity: Identity::ZERO,
            #[cfg(feature = "rand08")]
            rng: std::cell::OnceCell::new(),
            #[cfg(feature = "rand08")]
            counter_uuid: Cell::new(0),
        }
    }

    #[doc(hidden)]
    #[cfg(all(feature = "test-utils", not(target_arch = "wasm32")))]
    #[allow(clippy::too_many_arguments)]
    pub fn __test(
        env: Environment,
        db: Local,
        sender: Identity,
        sender_auth: AuthCtx,
        connection_id: Option<ConnectionId>,
        timestamp: Timestamp,
        module_identity: Identity,
        #[cfg(feature = "rand08")] rng_seed: Option<u64>,
    ) -> Self {
        Self {
            env,
            db,
            sender,
            timestamp,
            connection_id,
            sender_auth,
            module_identity,
            #[cfg(feature = "rand08")]
            rng: StdbRng::seeded_cell(rng_seed),
            #[cfg(feature = "rand")]
            counter_uuid: Cell::new(0),
        }
    }

    /// The `Identity` of the client that invoked the reducer.
    pub fn sender(&self) -> Identity {
        self.sender
    }

    /// The `ConnectionId` of the client that invoked the reducer.
    ///
    /// Will be `None` for certain reducers invoked automatically by the host,
    /// including `init` and scheduled reducers.
    pub fn connection_id(&self) -> Option<ConnectionId> {
        self.connection_id
    }

    /// Returns the authorization information for the caller of this reducer.
    pub fn sender_auth(&self) -> &AuthCtx {
        &self.sender_auth
    }

    /// Read the current module's [`Identity`].
    pub fn database_identity(&self) -> Identity {
        #[cfg(all(feature = "test-utils", not(target_arch = "wasm32")))]
        {
            self.module_identity
        }

        #[cfg(target_arch = "wasm32")]
        {
            // Hypothetically, we *could* read the module identity out of the system tables.
            // However, this would be:
            // - Onerous, because we have no tooling to inspect the system tables from module code.
            // - Slow (at least relatively),
            //   because it would involve multiple host calls which hit the datastore,
            //   as compared to a single host call which does not.
            // As such, we've just defined a host call
            // which reads the module identity out of the `InstanceEnv`.
            Identity::from_byte_array(spacetimedb_bindings_sys::identity())
        }

        #[cfg(all(not(feature = "test-utils"), not(target_arch = "wasm32")))]
        {
            panic!("ReducerContext::identity() is only available in wasm or native test-utils contexts")
        }
    }

    /// Read the current module's [`Identity`].
    #[deprecated(note = "Use `ReducerContext::database_identity` instead.")]
    pub fn identity(&self) -> Identity {
        self.database_identity()
    }

    /// Create an anonymous (no sender) read-only view context
    pub fn as_anonymous_read_only(&self) -> AnonymousViewContext {
        AnonymousViewContext::default()
    }

    /// Create a sender-bound read-only view context using this reducer's caller.
    pub fn as_read_only(&self) -> ViewContext {
        ViewContext::new(self.sender)
    }

    ///  Create a new random [`Uuid`] `v4` using the built-in RNG.
    /// # Example
    /// ```no_run
    /// # #[cfg(target_arch = "wasm32")] mod demo {
    /// use spacetimedb::{reducer, ReducerContext, Uuid};
    ///
    /// #[reducer]
    /// fn generate_uuid_v4(ctx: &ReducerContext) -> Result<(), Box<dyn std::error::Error>> {
    ///     let uuid = ctx.new_uuid_v4()?;
    ///     log::info!("{uuid}");
    ///     Ok(())
    /// }
    /// # }
    /// ```
    #[cfg(feature = "rand08")]
    pub fn new_uuid_v4(&self) -> anyhow::Result<Uuid> {
        let mut bytes = [0u8; 16];
        self.rng().try_fill_bytes(&mut bytes)?;
        Ok(Uuid::from_random_bytes_v4(bytes))
    }

    /// Create a new sortable [`Uuid`] `v7` using the built-in RNG, counter and timestamp.
    ///
    /// # Example
    /// ```no_run
    /// # #[cfg(target_arch = "wasm32")] mod demo {
    /// use spacetimedb::{reducer, ReducerContext, Uuid};
    ///
    /// #[reducer]
    /// fn generate_uuid_v7(ctx: &ReducerContext) -> Result<(), Box<dyn std::error::Error>> {
    ///     let uuid = ctx.new_uuid_v7()?;
    ///     log::info!("{uuid}");
    ///     Ok(())
    /// }
    /// # }
    /// ```
    #[cfg(feature = "rand08")]
    pub fn new_uuid_v7(&self) -> anyhow::Result<Uuid> {
        let mut random_bytes = [0u8; 4];
        self.rng().try_fill_bytes(&mut random_bytes)?;
        Uuid::from_counter_v7(&self.counter_uuid, self.timestamp, &random_bytes)
    }
}

/// The context that an anonymous transaction
/// in [`ProcedureContext::with_tx`] is provided with.
///
/// Includes information about the client starting the transaction
/// and the time of the procedure/reducer,
/// as well as a view into the module's database.
///
/// If the crate was compiled with the `rand` feature, also includes faculties for random
/// number generation.
///
/// Implements the `DbContext` trait for accessing views into a database.
pub struct TxContext(ReducerContext);

impl AsRef<ReducerContext> for TxContext {
    fn as_ref(&self) -> &ReducerContext {
        &self.0
    }
}

impl Deref for TxContext {
    type Target = ReducerContext;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// We need to passthrough identity and connection_id because procedures can be invoked by users.
/// For [HttpContext] this is the random identity the host created for the request,
/// whose JWT is `sender_auth`, since there is no connection to look it up by.
/// Construct the inner [ReducerContext] with the appropriate caller information.
#[cfg(feature = "unstable")]
fn try_with_tx<T, E>(
    body: impl Fn(&TxContext) -> Result<T, E>,
    identity: Identity,
    connection_id: Option<ConnectionId>,
    sender_auth: &AuthCtx,
) -> Result<T, E> {
    let abort = || {
        crate::sys::procedure::procedure_abort_mut_tx()
            .expect("should have a pending mutable anon tx as `procedure_start_mut_tx` preceded")
    };

    let run = || {
        let timestamp = crate::sys::procedure::procedure_start_mut_tx()
            .expect("holding `&mut HandlerContext`, so should not be in a tx already; called manually elsewhere?");
        let timestamp = Timestamp::from_micros_since_unix_epoch(timestamp);

        let mut tx = ReducerContext::new(crate::Local::__host(), identity, connection_id, timestamp);
        tx.sender_auth = sender_auth.clone();
        let tx = TxContext(tx);

        struct DoOnDrop<F: Fn()>(F);
        impl<F: Fn()> Drop for DoOnDrop<F> {
            fn drop(&mut self) {
                (self.0)();
            }
        }
        let abort_guard = DoOnDrop(abort);
        let res = body(&tx);
        core::mem::forget(abort_guard);
        res
    };

    let mut res = run();

    match res {
        Ok(_) if crate::sys::procedure::procedure_commit_mut_tx().is_err() => {
            log::warn!("committing anonymous transaction failed");
            res = run();
            match res {
                Ok(_) => crate::sys::procedure::procedure_commit_mut_tx().expect("transaction retry failed again"),
                Err(_) => abort(),
            }
        }
        Ok(_) => {}
        Err(_) => abort(),
    }

    res
}

#[cfg(feature = "unstable")]
fn with_tx<T>(
    body: impl Fn(&TxContext) -> T,
    identity: Identity,
    connection_id: Option<ConnectionId>,
    sender_auth: &AuthCtx,
) -> T {
    use core::convert::Infallible;
    match try_with_tx::<T, Infallible>(|tx| Ok(body(tx)), identity, connection_id, sender_auth) {
        Ok(v) => v,
        Err(e) => match e {},
    }
}

/// The context that any procedure is provided with.
///
/// Each procedure must accept `&mut ProcedureContext` as its first argument.
///
/// Includes information about the client calling the procedure and the time of invocation,
/// and exposes methods for running transactions and performing side-effecting operations.
#[non_exhaustive]
pub struct ProcedureContext {
    /// Read-only access to the database environment.
    pub env: Environment,
    /// The `Identity` of the client that invoked the procedure.
    sender: Identity,

    /// The time at which the procedure was started.
    pub timestamp: Timestamp,

    /// The `ConnectionId` of the client that invoked the procedure.
    ///
    /// Will be `None` for certain scheduled procedures.
    connection_id: Option<ConnectionId>,

    #[cfg(all(feature = "test-utils", not(target_arch = "wasm32")))]
    sender_auth: AuthCtx,

    #[cfg(all(feature = "test-utils", not(target_arch = "wasm32")))]
    module_identity: Identity,

    #[cfg(all(feature = "test-utils", not(target_arch = "wasm32")))]
    test_datastore: Option<std::sync::Arc<spacetimedb_test_datastore::TestDatastore>>,

    #[cfg(all(feature = "test-utils", not(target_arch = "wasm32")))]
    test_context: Option<crate::test_utils::TestContext>,

    #[cfg(all(feature = "test-utils", not(target_arch = "wasm32")))]
    test_hooks: Option<crate::test_utils::ProcedureTestHooks>,

    #[cfg(all(feature = "test-utils", feature = "rand08", not(target_arch = "wasm32")))]
    test_child_seed_rng: Option<RefCell<rand08::rngs::StdRng>>,

    /// Methods for performing HTTP requests.
    pub http: crate::http::HttpClient,
    /// Deterministic timestamp-seeded RNG, retained for compatibility with [`ReducerContext::rng`].
    /// For cryptographically secure OS randomness, use [`Self::fill_random_bytes`] or [`Self::random_bytes`].
    #[cfg(feature = "rand08")]
    rng: std::cell::OnceCell<StdbRng>,
    /// A counter used for generating UUIDv7 values.
    /// **Note:** must be 0..=u32::MAX
    // Disabled when compiling without `rand`, as both v4 and v7 UUIDs have random components.
    #[cfg(feature = "rand08")]
    counter_uuid: Cell<u32>,
}

impl ProcedureContext {
    fn new(sender: Identity, connection_id: Option<ConnectionId>, timestamp: Timestamp) -> Self {
        Self {
            sender,
            timestamp,
            connection_id,
            env: Environment::default(),
            #[cfg(all(feature = "test-utils", not(target_arch = "wasm32")))]
            sender_auth: AuthCtx::for_sender(sender, move || connection_id.and_then(rt::get_jwt)),
            #[cfg(all(feature = "test-utils", not(target_arch = "wasm32")))]
            module_identity: Identity::ZERO,
            #[cfg(all(feature = "test-utils", not(target_arch = "wasm32")))]
            test_datastore: None,
            #[cfg(all(feature = "test-utils", not(target_arch = "wasm32")))]
            test_context: None,
            #[cfg(all(feature = "test-utils", not(target_arch = "wasm32")))]
            test_hooks: None,
            #[cfg(all(feature = "test-utils", feature = "rand08", not(target_arch = "wasm32")))]
            test_child_seed_rng: None,
            http: http::HttpClient::host(),
            #[cfg(feature = "rand08")]
            rng: std::cell::OnceCell::new(),
            #[cfg(feature = "rand08")]
            counter_uuid: Cell::new(0),
        }
    }

    #[doc(hidden)]
    #[allow(clippy::too_many_arguments)]
    #[cfg(all(feature = "test-utils", not(target_arch = "wasm32")))]
    pub fn __test(
        env: Environment,
        datastore: std::sync::Arc<spacetimedb_test_datastore::TestDatastore>,
        sender: Identity,
        sender_auth: AuthCtx,
        connection_id: Option<ConnectionId>,
        timestamp: Timestamp,
        module_identity: Identity,
        http: http::HttpClient,
        test_context: crate::test_utils::TestContext,
        hooks: crate::test_utils::ProcedureTestHooks,
        #[cfg(feature = "rand08")] rng_seed: Option<u64>,
    ) -> Self {
        Self {
            sender,
            timestamp,
            connection_id,
            env,
            sender_auth,
            module_identity,
            test_datastore: Some(datastore),
            test_context: Some(test_context),
            test_hooks: Some(hooks),
            #[cfg(feature = "rand08")]
            test_child_seed_rng: rng_seed.map(|seed| {
                RefCell::new(<rand08::rngs::StdRng as rand08::SeedableRng>::seed_from_u64(
                    seed ^ 0xa53d_5eed_c01d_ca11,
                ))
            }),
            http,
            #[cfg(feature = "rand08")]
            rng: StdbRng::seeded_cell(rng_seed),
            #[cfg(feature = "rand")]
            counter_uuid: Cell::new(0),
        }
    }

    /// The `Identity` of the client that invoked the procedure.
    pub fn sender(&self) -> Identity {
        self.sender
    }

    /// The `ConnectionId` of the client that invoked the procedure.
    ///
    /// Will be `None` for certain scheduled procedures.
    pub fn connection_id(&self) -> Option<ConnectionId> {
        self.connection_id
    }

    /// Read the current module's [`Identity`].
    #[deprecated(note = "Use `ProcedureContext::database_identity` instead.")]
    pub fn identity(&self) -> Identity {
        self.database_identity()
    }

    /// Read the current module's [`Identity`].
    pub fn database_identity(&self) -> Identity {
        #[cfg(all(feature = "test-utils", not(target_arch = "wasm32")))]
        {
            self.module_identity
        }

        #[cfg(target_arch = "wasm32")]
        {
            // Hypothetically, we *could* read the module identity out of the system tables.
            // However, this would be:
            // - Onerous, because we have no tooling to inspect the system tables from module code.
            // - Slow (at least relatively),
            //   because it would involve multiple host calls which hit the datastore,
            //   as compared to a single host call which does not.
            // As such, we've just defined a host call
            // which reads the module identity out of the `InstanceEnv`.
            Identity::from_byte_array(spacetimedb_bindings_sys::identity())
        }

        #[cfg(all(not(feature = "test-utils"), not(target_arch = "wasm32")))]
        {
            panic!("ProcedureContext::database_identity() is only available in wasm or native test-utils contexts")
        }
    }

    /// Suspend execution until approximately `Timestamp`.
    ///
    /// This will update `self.timestamp` to the new time after execution resumes.
    ///
    /// Actual time suspended may not be exactly equal to `duration`.
    /// Callers should read `self.timestamp` after resuming to determine the new time.
    ///
    /// ```no_run
    /// # use std::time::Duration;
    /// # use spacetimedb::{procedure, ProcedureContext};
    /// # #[procedure]
    /// # fn sleep_one_second(ctx: &mut ProcedureContext) {
    /// let prev_time = ctx.timestamp;
    /// let target = prev_time + Duration::from_secs(1);
    /// ctx.sleep_until(target);
    /// let new_time = ctx.timestamp;
    /// let actual_delta = new_time.duration_since(prev_time).unwrap();
    /// log::info!("Slept from {prev_time} to {new_time}, a total of {actual_delta:?}");
    /// # }
    /// ```
    // TODO(procedure-sleep-until): remove this method
    pub fn sleep_until(&mut self, timestamp: Timestamp) {
        #[cfg(all(feature = "test-utils", not(target_arch = "wasm32")))]
        if let Some(test_context) = self.test_context.as_ref() {
            if let Some(hooks) = self.test_hooks.as_mut() {
                hooks.__run_on_sleep(test_context, timestamp);
            }

            let wake_time = test_context.clock.now().max(timestamp);
            test_context.clock.set(wake_time);
            self.timestamp = wake_time;
        }

        #[cfg(target_arch = "wasm32")]
        {
            let new_time = sys::procedure::sleep_until(timestamp.to_micros_since_unix_epoch());
            let new_time = Timestamp::from_micros_since_unix_epoch(new_time);
            self.timestamp = new_time;
        }

        #[cfg(all(not(feature = "test-utils"), not(target_arch = "wasm32")))]
        {
            let _ = timestamp;
            panic!("ProcedureContext::sleep_until() is only available in wasm or native test-utils contexts")
        }
    }

    /// Fill `dest` with cryptographically secure random bytes supplied by the host OS.
    ///
    /// Unlike `ProcedureContext::rng`, which is deterministically seeded from the procedure's
    /// timestamp, this method draws from the host operating system's CSPRNG and is suitable for
    /// authentication challenges, session tokens, nonces, and keys.
    ///
    /// Up to [`MAX_RANDOM_BYTES`] (65,536) bytes may be requested per call, with a cumulative
    /// host budget of 1 MiB per procedure invocation.
    pub fn fill_random_bytes(&self, dest: &mut [u8]) -> Result<(), RandomBytesError> {
        fill_procedure_random_bytes(dest)
    }

    /// Allocate and return `len` cryptographically secure random bytes supplied by the host OS.
    ///
    /// Up to [`MAX_RANDOM_BYTES`] (65,536) bytes may be requested per call, with a cumulative
    /// host budget of 1 MiB per procedure invocation.
    pub fn random_bytes(&self, len: usize) -> Result<Vec<u8>, RandomBytesError> {
        procedure_random_bytes_vec(len)
    }

    /// Acquire a mutable transaction
    /// and execute `body` with read-write access to the database.
    ///
    /// If `body` panics, the transaction will be rolled back,
    /// and the calling procedure terminated.
    /// Otherwise, the transaction will be committed and its mutations persisted.
    /// Prefer calling [`Self::try_with_tx`]
    /// and returning a `Result` for signaling errors
    /// to allow the calling procedure to handle the transaction's failure.
    ///
    /// Regardless of the transaction's success or failure,
    /// the return value of `body` is not persisted to the commitlog
    /// or broadcast to subscribed clients.
    /// Clients attribute mutations performed by this transaction to `Event::UnknownTransaction`.
    ///
    /// If the transaction fails to commit after `body` returns,
    /// e.g., due to a conflict with a concurrent transaction,
    /// this method will re-invoke `body` with a new transaction in order to retry.
    /// The transaction will be retried at most once.
    /// If it fails to commit a second time, this method will panic.
    ///
    /// Because `body` may be run multiple times,
    /// and is expected to perform the same set of database operations
    /// and return the same result on each invocation,
    /// callers should avoid writing to any captured mutable state within `body`,
    /// This includes interior mutability through types like [`std::cell::Cell`].
    pub fn with_tx<T>(&mut self, body: impl Fn(&TxContext) -> T) -> T {
        use core::convert::Infallible;
        match self.try_with_tx::<T, Infallible>(|tx| Ok(body(tx))) {
            Ok(v) => v,
            Err(e) => match e {},
        }
    }

    /// Acquire a mutable transaction
    /// and execute `body` with read-write access to the database.
    ///
    /// When `body` returns `Ok`,
    /// the transaction will be committed and its mutations persisted.
    /// When `body` returns `Err`,
    /// the transaction will be rolled back and its mutations discarded.
    ///
    /// If `body` panics, the transaction will be rolled back,
    /// and the calling procedure terminated.
    /// Prefer returning `Result` for signaling errors
    /// to allow the calling procedure to handle the transaction's failure.
    ///
    /// Regardless of the transaction's success or failure,
    /// the return value of `body` is not persisted to the commitlog
    /// or broadcast to subscribed clients.
    /// Clients attribute mutations performed by this transaction to `Event::UnknownTransaction`.
    ///
    /// If the transaction fails to commit after `body` returns,
    /// e.g., due to a conflict with a concurrent transaction,
    /// this method will re-invoke `body` with a new transaction in order to retry.
    /// The transaction will be retried at most once.
    /// If it fails to commit a second time, this method will panic.
    ///
    /// Because `body` may be run multiple times,
    /// and is expected to perform the same set of database operations
    /// and return the same result on each invocation,
    /// callers should avoid writing to any captured mutable state within `body`,
    /// This includes interior mutability through types like [`std::cell::Cell`].
    pub fn try_with_tx<T, E>(&mut self, body: impl Fn(&TxContext) -> Result<T, E>) -> Result<T, E> {
        #[cfg(all(feature = "test-utils", not(target_arch = "wasm32")))]
        if let Some(datastore) = self.test_datastore.clone() {
            #[cfg(feature = "rand08")]
            let tx_rng_seed = self
                .test_child_seed_rng
                .as_ref()
                .map(|rng| rand08::RngCore::next_u64(&mut *rng.borrow_mut()));

            let run = || {
                use core::mem;

                let test_tx = std::rc::Rc::new(datastore.begin_mut_tx());
                let tx = ReducerContext::__test(
                    self.env,
                    Local::__test_tx(test_tx.clone()),
                    self.sender,
                    self.sender_auth.clone(),
                    self.connection_id,
                    self.timestamp,
                    self.module_identity,
                    #[cfg(feature = "rand08")]
                    tx_rng_seed,
                );
                let tx = TxContext(tx);

                struct DoOnDrop<F: Fn()>(F);
                impl<F: Fn()> Drop for DoOnDrop<F> {
                    fn drop(&mut self) {
                        (self.0)();
                    }
                }

                let rollback_tx = test_tx.clone();
                let rollback_guard = DoOnDrop(move || {
                    rollback_tx
                        .rollback()
                        .expect("should have a pending mutable test transaction")
                });
                let res = body(&tx);
                mem::forget(rollback_guard);
                (res, test_tx)
            };

            let (mut res, tx) = run();
            match res {
                Ok(_) if tx.commit().is_err() => {
                    log::warn!("committing test anonymous transaction failed");
                    let (retry_res, retry_tx) = run();
                    res = retry_res;
                    match res {
                        Ok(_) => {
                            retry_tx.commit().expect("test transaction retry failed again");
                            if let (Some(hooks), Some(test_context)) =
                                (self.test_hooks.as_mut(), self.test_context.as_ref())
                            {
                                hooks.__run_after_tx_commit(test_context);
                            }
                        }
                        Err(_) => retry_tx
                            .rollback()
                            .expect("should have a pending mutable test transaction"),
                    }
                }
                Ok(_) => {
                    if let (Some(hooks), Some(test_context)) = (self.test_hooks.as_mut(), self.test_context.as_ref()) {
                        hooks.__run_after_tx_commit(test_context);
                    }
                }
                Err(_) => tx.rollback().expect("should have a pending mutable test transaction"),
            }

            return res;
        }

        #[cfg(target_arch = "wasm32")]
        {
            let abort = || {
                sys::procedure::procedure_abort_mut_tx()
                    .expect("should have a pending mutable anon tx as `procedure_start_mut_tx` preceded")
            };

            let run = || {
                // Start the transaction.

                use core::mem;
                let timestamp = sys::procedure::procedure_start_mut_tx().expect(
                    "holding `&mut ProcedureContext`, so should not be in a tx already; called manually elsewhere?",
                );
                let timestamp = Timestamp::from_micros_since_unix_epoch(timestamp);

                // We've resumed, so let's do the work, but first prepare the context.
                let tx = ReducerContext::new(Local::__host(), self.sender, self.connection_id, timestamp);
                let tx = TxContext(tx);

                // Guard the execution of `body` with a scope-guard that `abort`s on panic.
                // Wasmtime now supports unwinding, so we need to protect against that.
                // We're not using `scopeguard::guard` here to avoid an extra dependency.
                struct DoOnDrop<F: Fn()>(F);
                impl<F: Fn()> Drop for DoOnDrop<F> {
                    fn drop(&mut self) {
                        (self.0)();
                    }
                }
                let abort_guard = DoOnDrop(abort);
                let res = body(&tx);
                // Defuse the bomb.
                mem::forget(abort_guard);
                res
            };

            let mut res = run();

            // Commit or roll back?
            match res {
                Ok(_) if sys::procedure::procedure_commit_mut_tx().is_err() => {
                    // Tried to commit, but couldn't. Retry once.
                    log::warn!("committing anonymous transaction failed");
                    // NOTE(procedure,centril): there's no actual guarantee that `body`
                    // does the exact same as the time before, as the timestamps differ
                    // and due to interior mutability.
                    res = run();
                    match res {
                        Ok(_) => sys::procedure::procedure_commit_mut_tx().expect("transaction retry failed again"),
                        Err(_) => abort(),
                    }
                }
                Ok(_) => {}
                Err(_) => abort(),
            }

            res
        }

        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = body;
            panic!("ProcedureContext::try_with_tx() is only available in wasm or native test-utils contexts")
        }
    }

    ///  Create a new random [`Uuid`] `v4` using the built-in RNG.
    /// # Example
    /// ```no_run
    /// # #[cfg(target_arch = "wasm32")] mod demo {
    /// use spacetimedb::{procedure, ProcedureContext, Uuid};
    ///
    /// #[procedure]
    /// fn generate_uuid_v4(ctx: &mut ProcedureContext) -> Uuid {
    ///     let uuid = ctx.new_uuid_v4().expect("failed to generate uuid");
    ///     log::info!("{uuid}");
    ///     uuid
    /// }
    /// # }
    /// ```
    #[cfg(feature = "rand08")]
    pub fn new_uuid_v4(&self) -> anyhow::Result<Uuid> {
        let mut bytes = [0u8; 16];
        self.rng().try_fill_bytes(&mut bytes)?;
        Ok(Uuid::from_random_bytes_v4(bytes))
    }

    /// Create a new sortable [`Uuid`] `v7` using the built-in RNG, counter and timestamp.
    ///
    /// # Example
    /// ```no_run
    /// # #[cfg(target_arch = "wasm32")] mod demo {
    /// use spacetimedb::{procedure, ProcedureContext, Uuid};
    ///
    /// #[procedure]
    /// fn generate_uuid_v7(ctx: &mut ProcedureContext) -> Uuid {
    ///     let uuid = ctx.new_uuid_v7().expect("failed to generate uuid");
    ///     log::info!("{uuid}");
    ///     uuid
    /// }
    /// # }
    /// ```
    #[cfg(feature = "rand08")]
    pub fn new_uuid_v7(&self) -> anyhow::Result<Uuid> {
        let mut random_bytes = [0u8; 4];
        self.rng().try_fill_bytes(&mut random_bytes)?;
        Uuid::from_counter_v7(&self.counter_uuid, self.timestamp, &random_bytes)
    }
}

#[non_exhaustive]
pub struct MigrationContext<Dropped> {
    pub db: Local,
    pub dropped: Dropped,
}

/// A handle on a database with a particular table schema.
#[deprecated(note = "Use the capability based traits (CtxDbRead, CtxDbWrite) instead!")]
pub trait DbContext {
    /// A view into the tables of a database.
    ///
    /// This type is specialized on the database's particular schema.
    ///
    /// Methods on the `DbView` type will allow querying tables defined by the module.
    type DbView;

    /// Get a view into the tables.
    ///
    /// This method is provided for times when a programmer wants to be generic over the `DbContext` type.
    /// Concrete-typed code is expected to read the `.db` field off the particular `DbContext` implementor.
    fn db(&self) -> &Self::DbView;

    /// Get a read-only view into the tables.
    ///
    /// This method is provided for times when a programmer wants to be generic over the `DbContext` type.
    /// Concrete-typed code is expected to read the `.db` field off the particular `DbContext` implementor.
    fn db_read_only(&self) -> &LocalReadOnly;
}

#[allow(deprecated)]
impl DbContext for AnonymousViewContext {
    type DbView = LocalReadOnly;

    fn db(&self) -> &Self::DbView {
        &self.db
    }

    fn db_read_only(&self) -> &LocalReadOnly {
        &self.db
    }
}

#[allow(deprecated)]
impl DbContext for ReducerContext {
    type DbView = Local;

    fn db(&self) -> &Self::DbView {
        &self.db
    }

    fn db_read_only(&self) -> &LocalReadOnly {
        self.db.get_read_only()
    }
}

#[allow(deprecated)]
impl DbContext for TxContext {
    type DbView = Local;

    fn db(&self) -> &Self::DbView {
        &self.db
    }

    fn db_read_only(&self) -> &LocalReadOnly {
        self.db.get_read_only()
    }
}

#[allow(deprecated)]
impl DbContext for ViewContext {
    type DbView = LocalReadOnly;

    fn db(&self) -> &Self::DbView {
        &self.db
    }

    fn db_read_only(&self) -> &LocalReadOnly {
        &self.db
    }
}

// `ProcedureContext` is *not* a `DbContext`
// but a `TxContext` derived from it is.

/// Allows accessing the local database attached to the module.
///
/// This slightly strange type appears to have no methods, but that is misleading.
/// The `#[table]` macro uses the trait system to add table accessors to this type.
/// These are generated methods that allow you to access specific tables.
#[non_exhaustive]
#[derive(Clone)]
pub struct Local {
    read_only: LocalReadOnly,
}

impl Local {
    #[doc(hidden)]
    pub fn __host() -> Self {
        Self {
            read_only: LocalReadOnly::__host(),
        }
    }

    #[doc(hidden)]
    pub fn __table_backend(&self) -> table::TableHandleBackend {
        self.read_only.__table_backend()
    }

    #[cfg(all(feature = "test-utils", not(target_arch = "wasm32")))]
    fn __test(datastore: std::sync::Arc<spacetimedb_test_datastore::TestDatastore>) -> Self {
        Self {
            read_only: LocalReadOnly::__test(datastore),
        }
    }

    #[cfg(all(feature = "test-utils", not(target_arch = "wasm32")))]
    fn __test_tx(tx: std::rc::Rc<spacetimedb_test_datastore::TestTransaction>) -> Self {
        Self {
            read_only: LocalReadOnly {
                backend: table::LocalBackend::TestTx { tx },
            },
        }
    }
}

impl Local {
    fn get_read_only(&self) -> &LocalReadOnly {
        &self.read_only
    }
}

/// Contexts which provide read access to the database.
///
/// This trait is useful for writing reusable logic which is generic over the context type,
/// allowing it to be used from views, reducers, and transactions started by procedures and HTTP handlers.
///
/// When operating on a concrete-typed [`ViewContext`], [`ReducerContext`] or [`TxContext`],
/// this trait is not necessary, as the context's `db` field provides the same (or greater, read-write) access.
pub trait CtxDbRead {
    fn db_read_only(&self) -> &LocalReadOnly;
}

impl CtxDbRead for TxContext {
    fn db_read_only(&self) -> &LocalReadOnly {
        self.0.db.get_read_only()
    }
}

impl CtxDbRead for ReducerContext {
    fn db_read_only(&self) -> &LocalReadOnly {
        self.db.get_read_only()
    }
}

impl CtxDbRead for ViewContext {
    fn db_read_only(&self) -> &LocalReadOnly {
        &self.db
    }
}

impl CtxDbRead for AnonymousViewContext {
    fn db_read_only(&self) -> &LocalReadOnly {
        &self.db
    }
}

/// Contexts which provide read-write access to the database.
///
/// This trait is useful for writing reusable logic which is generic over the context type,
/// allowing it to be used from reducers and from transactions started by procedures and HTTP handlers.
///
/// When operating on a concrete-typed [`ReducerContext`] or [`TxContext`], this trait is not necessary,
/// as the context's `db` field provides the same access.
pub trait CtxDbWrite: CtxDbRead {
    fn db(&self) -> &Local;
}

impl CtxDbWrite for TxContext {
    fn db(&self) -> &Local {
        &self.0.db
    }
}

impl CtxDbWrite for ReducerContext {
    fn db(&self) -> &Local {
        &self.db
    }
}

/// Contexts which can retrieve the sender [`Identity`].
///
/// This trait is useful for writing reusable logic which is generic over the context type,
/// allowing it to be used from views, reducers, and transactions started by procedures and HTTP handlers.
///
/// When operating on a concrete-typed [`ViewContext`], [`ReducerContext`], [`ProcedureContext`] or [`TxContext`],
/// this trait is not necessary, as the context's inherent `sender` method provides the same access.
pub trait CtxWithSender {
    fn sender(&self) -> Identity;
}

impl CtxWithSender for ViewContext {
    fn sender(&self) -> Identity {
        self.sender
    }
}

impl CtxWithSender for ReducerContext {
    fn sender(&self) -> Identity {
        self.sender
    }
}

impl CtxWithSender for TxContext {
    fn sender(&self) -> Identity {
        self.0.sender
    }
}

impl CtxWithSender for ProcedureContext {
    fn sender(&self) -> Identity {
        self.sender
    }
}

/// Contexts which can retrieve the current [`Timestamp`].
///
/// This trait is useful for writing reusable logic which is generic over the context type,
/// allowing it to be used from reducers, procedures, HTTP handlers,
/// and transactions started by procedures and HTTP handlers.
///
/// When operating on a concrete-typed [`ReducerContext`], [`ProcedureContext`]
#[cfg_attr(feature = "unstable", doc = ", [`HandlerContext`]")]
/// or [`TxContext`],
/// this trait is not necessary, as the context's `timestamp` field provides the same access.
pub trait CtxWithTimestamp {
    fn timestamp(&self) -> Timestamp;
}

impl CtxWithTimestamp for ReducerContext {
    fn timestamp(&self) -> Timestamp {
        self.timestamp
    }
}

impl CtxWithTimestamp for TxContext {
    fn timestamp(&self) -> Timestamp {
        self.timestamp
    }
}

impl CtxWithTimestamp for ProcedureContext {
    fn timestamp(&self) -> Timestamp {
        self.timestamp
    }
}

#[cfg(feature = "unstable")]
impl CtxWithTimestamp for HandlerContext {
    fn timestamp(&self) -> Timestamp {
        self.timestamp
    }
}

/// Contexts which can retrieve the current [`AuthCtx`].
///
/// This trait is useful for writing reusable logic which is generic over the context type,
/// allowing it to be used from reducers and procedures.
///
/// When operating on a concrete-typed [`ReducerContext`], [`ProcedureContext`], [`TxContext`],
/// this trait is not necessary, as the context's sender_auth method provides the same access.
pub trait CtxWithSenderAuth {
    fn sender_auth(&self) -> &AuthCtx;
}

impl CtxWithSenderAuth for ReducerContext {
    fn sender_auth(&self) -> &AuthCtx {
        self.sender_auth()
    }
}

impl CtxWithSenderAuth for TxContext {
    fn sender_auth(&self) -> &AuthCtx {
        self.0.sender_auth()
    }
}

/// Contexts which can enter a start a transaction with a [`TxContext`] inside the function.
///
/// This trait is useful for writing reusable logic which is generic over the context type,
/// allowing it to be used from reducers and procedures.
///
/// When operating on a concrete-typed
#[cfg_attr(feature = "unstable", doc = "[`HandlerContext`] or")]
/// [`ProcedureContext`],
/// this trait is not necessary, as the context's methods provide the same access.
pub trait CtxWithTxManagement {
    fn with_tx<T>(&mut self, body: impl Fn(&TxContext) -> T) -> T;
    fn try_with_tx<T, E>(&mut self, body: impl Fn(&TxContext) -> Result<T, E>) -> Result<T, E>;
}

impl CtxWithTxManagement for ProcedureContext {
    fn with_tx<T>(&mut self, body: impl Fn(&TxContext) -> T) -> T {
        self.with_tx(body)
    }

    fn try_with_tx<T, E>(&mut self, body: impl Fn(&TxContext) -> Result<T, E>) -> Result<T, E> {
        self.try_with_tx(body)
    }
}

#[cfg(feature = "unstable")]
impl CtxWithTxManagement for HandlerContext {
    fn with_tx<T>(&mut self, body: impl Fn(&TxContext) -> T) -> T {
        self.with_tx(body)
    }

    fn try_with_tx<T, E>(&mut self, body: impl Fn(&TxContext) -> Result<T, E>) -> Result<T, E> {
        self.try_with_tx(body)
    }
}

/// Contexts which can retrieve the current [`StdbRng`] state.
///
/// This trait is useful for writing reusable logic which is generic over the context type,
/// allowing it to be used from reducers and procedures.
///
/// When operating on a concrete-typed
#[cfg_attr(feature = "unstable", doc = "[`HandlerContext`],")]
/// [`ProcedureContext`], [`ReducerContext`], [`TxContext`]
/// this trait is not necessary, as the context's methods provide the same access.
#[cfg(feature = "rand08")]
pub trait CtxWithRng {
    fn rng(&self) -> &StdbRng;
    fn random<T>(&self) -> T
    where
        Standard: Distribution<T>;
}

#[cfg(feature = "rand08")]
impl CtxWithRng for ProcedureContext {
    fn rng(&self) -> &StdbRng {
        self.rng()
    }

    fn random<T>(&self) -> T
    where
        Standard: Distribution<T>,
    {
        self.random()
    }
}

#[cfg(all(feature = "unstable", feature = "rand08"))]
impl CtxWithRng for HandlerContext {
    fn rng(&self) -> &StdbRng {
        self.rng()
    }

    fn random<T>(&self) -> T
    where
        Standard: Distribution<T>,
    {
        self.random()
    }
}

#[cfg(feature = "rand08")]
impl CtxWithRng for ReducerContext {
    fn rng(&self) -> &StdbRng {
        self.rng()
    }

    fn random<T>(&self) -> T
    where
        Standard: Distribution<T>,
    {
        self.random()
    }
}

#[cfg(feature = "rand08")]
impl CtxWithRng for TxContext {
    fn rng(&self) -> &StdbRng {
        self.0.rng()
    }

    fn random<T>(&self) -> T
    where
        Standard: Distribution<T>,
    {
        self.0.random()
    }
}

/// Contexts which can perform outgoing HTTP requests.
///
/// This type is useful for writing reusable logic which is generic over the context type,
/// allowing it to be used from procedures and HTTP handlers.
///
/// When operating on a concrete-typed [`ProcedureContext`]
#[cfg_attr(feature = "unstable", doc = "or [`HandlerContext`],")]
/// this trait is not necessary,
/// as the context's `http` field provides the same access.
pub trait CtxWithHttp {
    fn http(&self) -> &HttpClient;
}

#[cfg(feature = "unstable")]
impl CtxWithHttp for HandlerContext {
    fn http(&self) -> &HttpClient {
        &self.http
    }
}

impl CtxWithHttp for ProcedureContext {
    fn http(&self) -> &HttpClient {
        &self.http
    }
}

/// The [JWT] of an [`AuthCtx`].
///
/// [JWT]: https://en.wikipedia.org/wiki/JSON_Web_Token
#[non_exhaustive]
pub struct JwtClaims {
    payload: String,
    parsed: OnceCell<serde_json::Value>,
    audience: OnceCell<Vec<String>>,
}

/// Authentication information for the caller of a reducer.
#[derive(Clone)]
pub struct AuthCtx {
    // Computed on first use, since comparing the sender with the database's `Identity` needs a host call.
    is_internal: Rc<dyn Deref<Target = bool>>,
    // NOTE(jsdt): cannot directly use a `LazyCell` without making this struct generic,
    // which would cause `ReducerContext` to become generic as well.
    jwt: Rc<dyn Deref<Target = Option<JwtClaims>>>,
}

impl AuthCtx {
    /// Creates the [`AuthCtx`] of an invocation by `sender`,
    /// which is internal when `sender` is this database,
    /// and whose [JWT] payload, if any, `jwt_fn` reads.
    ///
    /// [JWT]: https://en.wikipedia.org/wiki/JSON_Web_Token
    fn for_sender(sender: Identity, jwt_fn: impl FnOnce() -> Option<String> + 'static) -> Self {
        AuthCtx {
            is_internal: Rc::new(LazyCell::new(move || {
                sender == Identity::from_byte_array(spacetimedb_bindings_sys::identity())
            })),
            jwt: Rc::new(LazyCell::new(move || jwt_fn().map(JwtClaims::new))),
        }
    }

    fn new(is_internal: bool, jwt_fn: impl FnOnce() -> Option<JwtClaims> + 'static) -> Self {
        AuthCtx {
            is_internal: Rc::new(Box::new(is_internal)),
            jwt: Rc::new(LazyCell::new(jwt_fn)),
        }
    }

    /// Creates an [`AuthCtx`] for an internal call, with no [JWT].
    /// This represents a scheduled reducer.
    ///
    /// [JWT]: https://en.wikipedia.org/wiki/JSON_Web_Token
    pub fn internal() -> AuthCtx {
        Self::new(true, || None)
    }

    /// Creates an [`AuthCtx`] using already-validated JSON claims from a [JWT].
    ///
    /// This is infallible because host reducer calls receive claims only after
    /// the server has validated them. Native unit tests should use
    /// `test_utils::TestAuth::from_jwt_payload`
    /// so invalid test payloads are rejected before constructing a reducer context.
    ///
    /// [JWT]: https://en.wikipedia.org/wiki/JSON_Web_Token
    pub fn from_jwt_payload(jwt_payload: String) -> AuthCtx {
        Self::new(false, move || Some(JwtClaims::new(jwt_payload)))
    }

    /// Returns whether the sender of this invocation is this database,
    /// as it is for scheduled reducers and procedures.
    ///
    /// This is equivalent to `ctx.sender() == ctx.database_identity()`.
    /// It is false in `init`, whose sender is the database's owner.
    pub fn is_internal(&self) -> bool {
        **self.is_internal
    }

    /// Checks if there is a [JWT] without loading it.
    /// If [`AuthCtx::is_internal`] returns true, this will return false.
    ///
    /// [JWT]: https://en.wikipedia.org/wiki/JSON_Web_Token
    pub fn has_jwt(&self) -> bool {
        self.jwt().is_some()
    }

    /// Loads the [JWT].
    /// If [`AuthCtx::is_internal`] returns true, this will return `None`.
    ///
    /// [JWT]: https://en.wikipedia.org/wiki/JSON_Web_Token
    pub fn jwt(&self) -> Option<&JwtClaims> {
        // Internal invocations have no JWT, even when they arrive over a connection that has one.
        // A container connected as its database has a token, but its claims describe the container, not the database.
        if self.is_internal() {
            return None;
        }
        self.jwt.as_ref().deref().as_ref()
    }
}

impl JwtClaims {
    fn new(jwt: String) -> Self {
        Self {
            payload: jwt,
            parsed: OnceCell::new(),
            audience: OnceCell::new(),
        }
    }

    fn get_parsed(&self) -> &serde_json::Value {
        self.parsed
            .get_or_init(|| serde_json::from_str(&self.payload).expect("Failed to parse JWT payload"))
    }

    /// Returns the tokens subject, from the sub claim.
    pub fn subject(&self) -> &str {
        self.get_parsed()
            .get("sub")
            .expect("Missing 'sub' claim")
            .as_str()
            .expect("Token 'sub' claim is not a string")
    }

    /// Returns the issuer for these credentials, from the iss claim.
    pub fn issuer(&self) -> &str {
        self.get_parsed().get("iss").unwrap().as_str().unwrap()
    }

    fn extract_audience(&self) -> Vec<String> {
        let Some(aud) = self.get_parsed().get("aud") else {
            return Vec::new();
        };
        match aud {
            serde_json::Value::String(s) => vec![s.clone()],
            serde_json::Value::Array(arr) => arr.iter().filter_map(|v| v.as_str().map(String::from)).collect(),
            _ => panic!("Unexpected type for 'aud' claim in JWT"),
        }
    }

    /// Returns the audience for these credentials, from the aud claim.
    pub fn audience(&self) -> &[String] {
        self.audience.get_or_init(|| self.extract_audience())
    }

    /// Returns the identity for these credentials, which is
    /// based on the iss and sub claims.
    pub fn identity(&self) -> Identity {
        Identity::from_claims(self.issuer(), self.subject())
    }

    /// Get the whole JWT payload as a json string.
    ///
    /// This method is intended for parsing custom claims,
    /// beyond the methods offered by [`JwtClaims`].
    pub fn raw_payload(&self) -> &str {
        &self.payload
    }
}
/// The read-only version of [`Local`]
#[non_exhaustive]
#[derive(Clone)]
pub struct LocalReadOnly {
    backend: table::LocalBackend,
}

impl LocalReadOnly {
    #[doc(hidden)]
    pub fn __host() -> Self {
        Self {
            backend: table::LocalBackend::Host,
        }
    }

    #[doc(hidden)]
    #[cfg(all(feature = "test-utils", not(target_arch = "wasm32")))]
    fn __test(datastore: std::sync::Arc<spacetimedb_test_datastore::TestDatastore>) -> Self {
        Self {
            backend: table::LocalBackend::Test { datastore },
        }
    }

    #[doc(hidden)]
    pub fn __table_backend(&self) -> table::TableHandleBackend {
        self.backend.as_table_handle_backend()
    }
}

// #[cfg(target_arch = "wasm32")]
// #[global_allocator]
// static ALLOC: wee_alloc::WeeAlloc = wee_alloc::WeeAlloc::INIT;

// This should guarantee in most cases that we don't have to reallocate an iterator
// buffer, unless there's a single row that serializes to >1 MiB.
const DEFAULT_BUFFER_CAPACITY: usize = spacetimedb_primitives::ROW_ITER_CHUNK_SIZE * 2;

/// Queries and returns the `table_id` associated with the given (table) `name`.
///
/// Panics if the table does not exist.
#[doc(hidden)]
pub fn table_id_from_name(table_name: &str) -> TableId {
    sys::table_id_from_name(table_name).unwrap_or_else(|_| {
        panic!("Failed to get table with name: {table_name}");
    })
}

thread_local! {
    /// A global pool of buffers used for iteration.
    // This gets optimized away to a normal global since wasm32 doesn't have threads by default.
    static ITER_BUFS: RefCell<Vec<Vec<u8>>> = const { RefCell::new(Vec::new()) };
}

struct IterBuf {
    buf: Vec<u8>,
}

impl IterBuf {
    /// Take a buffer from the pool of buffers for row iterators, if one exists. Otherwise, allocate a new one.
    fn take() -> Self {
        let buf = ITER_BUFS
            .with_borrow_mut(|v| v.pop())
            .unwrap_or_else(|| Vec::with_capacity(DEFAULT_BUFFER_CAPACITY));
        Self { buf }
    }

    fn serialize<T: Serialize + ?Sized>(val: &T) -> Result<Self, bsatn::EncodeError> {
        let mut buf = IterBuf::take();
        buf.serialize_into(val)?;
        Ok(buf)
    }

    #[inline]
    fn serialize_into<T: Serialize + ?Sized>(&mut self, val: &T) -> Result<(), bsatn::EncodeError> {
        bsatn::to_writer(&mut **self, val)
    }
}

impl Drop for IterBuf {
    fn drop(&mut self) {
        self.buf.clear();
        let buf = std::mem::take(&mut self.buf);
        ITER_BUFS.with_borrow_mut(|v| v.push(buf));
    }
}

impl AsRef<[u8]> for IterBuf {
    fn as_ref(&self) -> &[u8] {
        &self.buf
    }
}

impl std::ops::Deref for IterBuf {
    type Target = Vec<u8>;
    fn deref(&self) -> &Self::Target {
        &self.buf
    }
}
impl std::ops::DerefMut for IterBuf {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.buf
    }
}

/// Maximum number of cryptographically secure random bytes returned by a single
/// [`ProcedureContext::fill_random_bytes`] or [`ProcedureContext::random_bytes`] call (64 KiB).
pub const MAX_RANDOM_BYTES: usize = sys::procedure::MAX_RANDOM_BYTES;

/// Error returned when requesting OS-seeded random bytes from a procedure or HTTP handler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RandomBytesError {
    /// The requested byte length exceeds [`MAX_RANDOM_BYTES`] (65,536 bytes).
    LengthExceeded { requested: usize, max: usize },
    /// The cumulative per-invocation random byte budget (1 MiB) has been exhausted.
    BudgetExhausted,
    /// The host failed or refused to supply random bytes.
    Host(String),
}

impl std::fmt::Display for RandomBytesError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LengthExceeded { requested, max } => {
                write!(f, "requested {requested} random bytes, exceeding the {max}-byte limit")
            }
            Self::BudgetExhausted => write!(f, "per-invocation random byte budget exceeded"),
            Self::Host(msg) => write!(f, "host failed to supply random bytes: {msg}"),
        }
    }
}

impl std::error::Error for RandomBytesError {}

#[cfg(any(target_arch = "wasm32", test))]
fn map_host_random_bytes_errno(errno: sys::Errno) -> RandomBytesError {
    // Oversized single calls (> MAX_RANDOM_BYTES) are rejected locally before invoking the host,
    // so host `NO_SPACE` indicates exhaustion of the cumulative per-invocation budget.
    if errno == sys::Errno::NO_SPACE {
        RandomBytesError::BudgetExhausted
    } else {
        RandomBytesError::Host(errno.to_string())
    }
}

pub(crate) fn fill_procedure_random_bytes(dest: &mut [u8]) -> Result<(), RandomBytesError> {
    if dest.len() > MAX_RANDOM_BYTES {
        return Err(RandomBytesError::LengthExceeded {
            requested: dest.len(),
            max: MAX_RANDOM_BYTES,
        });
    }
    #[cfg(target_arch = "wasm32")]
    {
        if dest.is_empty() {
            return Ok(());
        }
        sys::procedure::random_bytes(dest).map_err(map_host_random_bytes_errno)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if dest.is_empty() {
            return Ok(());
        }
        getrandom::fill(dest).map_err(|err| RandomBytesError::Host(err.to_string()))
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod random_bytes_tests {
    use super::*;

    #[test]
    fn native_procedure_random_bytes_works_without_default_features() {
        let a = procedure_random_bytes_vec(32).expect("32-byte native OS CSPRNG read must succeed");
        let b = procedure_random_bytes_vec(32).expect("second 32-byte native OS CSPRNG read must succeed");
        assert_eq!(a.len(), 32);
        assert_ne!(a, vec![0u8; 32]);
        assert_ne!(a, b);
        assert!(matches!(
            procedure_random_bytes_vec(MAX_RANDOM_BYTES + 1),
            Err(RandomBytesError::LengthExceeded {
                requested,
                max: MAX_RANDOM_BYTES,
            }) if requested == MAX_RANDOM_BYTES + 1
        ));
        assert_eq!(
            map_host_random_bytes_errno(sys::Errno::NO_SPACE),
            RandomBytesError::BudgetExhausted
        );
        assert!(matches!(
            map_host_random_bytes_errno(sys::Errno::HOST_CALL_FAILURE),
            RandomBytesError::Host(_)
        ));
    }
}

pub(crate) fn procedure_random_bytes_vec(len: usize) -> Result<Vec<u8>, RandomBytesError> {
    if len > MAX_RANDOM_BYTES {
        return Err(RandomBytesError::LengthExceeded {
            requested: len,
            max: MAX_RANDOM_BYTES,
        });
    }
    let mut buf = vec![0u8; len];
    fill_procedure_random_bytes(&mut buf)?;
    Ok(buf)
}

#[cfg(feature = "unstable")]
#[macro_export]
macro_rules! volatile_nonatomic_schedule_immediate {
    ($($args:tt)*) => {
        $crate::__volatile_nonatomic_schedule_immediate_impl!([] [$($args)*])
    };
}

#[cfg(feature = "unstable")]
#[doc(hidden)]
#[macro_export]
macro_rules! __volatile_nonatomic_schedule_immediate_impl {
    ([$repeater:path] [($($args:tt)*)]) => {
        $crate::__volatile_nonatomic_schedule_immediate_impl!(@process_args $repeater, ($($args)*))
    };
    ([$($cur:tt)*] [$next:tt $($rest:tt)*]) => {
        $crate::__volatile_nonatomic_schedule_immediate_impl!([$($cur)* $next] [$($rest)*])
    };
    (@process_args $repeater:path, ($($args:expr),* $(,)?)) => {
        $crate::__volatile_nonatomic_schedule_immediate_impl!(@call $repeater, ($($args),*))
    };
    (@call $repeater:path, ($($args:expr),*)) => {
        if false {
            let _ = $repeater(&$crate::ReducerContext::__dummy(), $($args,)*);
        } else {
            $crate::rt::volatile_nonatomic_schedule_immediate::<_, _, $repeater>($repeater, ($($args,)*))
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_single_audience() {
        let example_payload = r#"
        {
          "iss": "https://securetoken.google.com/my-project-id",
          "aud": "my-project-id",
          "auth_time": 1695560000,
          "user_id": "abc123XYZ",
          "sub": "abc123XYZ",
          "iat": 1695560100,
          "exp": 1695563700,
          "email": "user@example.com",
          "email_verified": true,
          "firebase": {
            "identities": {
              "email": ["user@example.com"]
            },
            "sign_in_provider": "password"
          },
          "name": "Jane Doe",
          "picture": "https://lh3.googleusercontent.com/a-/profile.jpg"
        }
        "#;
        let auth = AuthCtx::from_jwt_payload(example_payload.to_string());
        let audience = auth.jwt().unwrap().audience();
        assert_eq!(audience.len(), 1);
        assert_eq!(audience, &["my-project-id".to_string()]);
    }
}
