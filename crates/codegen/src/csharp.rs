// Note: the generated code depends on APIs and interfaces from crates/bindings-csharp/BSATN.Runtime.
use super::util::fmt_fn;

use std::collections::BTreeSet;
use std::fmt::{self, Write};
use std::ops::Deref;

use super::code_indenter::CodeIndenter;
use super::Lang;
use crate::util::{
    collect_case, dependency_scoped_type_name, is_parameterized_view, is_reducer_invokable, iter_indexes,
    iter_reducers, iter_table_names_and_types, iter_types, iter_unique_cols, module_binding_reducer_type_refs,
    print_auto_generated_file_comment, print_auto_generated_version_comment, reducer_signature_hash, type_ref_name,
};
use crate::CodegenVisibility;
use crate::{indent_scope, CodegenOptions, OutputFile};
use convert_case::{Case, Casing};
use spacetimedb_lib::sats::layout::PrimitiveType;
use spacetimedb_lib::sats::AlgebraicTypeRef;
use spacetimedb_primitives::ColId;
use spacetimedb_schema::def::{
    BTreeAlgorithm, IndexAlgorithm, ModuleDef, ProcedureDef, ReducerDef, TableDef, TypeDef, ViewDef,
};
use spacetimedb_schema::identifier::{Identifier, NamespacePath};
use spacetimedb_schema::schema::TableSchema;
use spacetimedb_schema::type_for_generate::{
    AlgebraicTypeDef, AlgebraicTypeUse, PlainEnumTypeDef, ProductTypeDef, SumTypeDef, TypespaceForGenerate,
};

const INDENT: &str = "    ";

const REDUCER_EVENTS: &str = r#"
    public interface IRemoteDbContext : IDbContext<RemoteTables, RemoteReducers, SubscriptionBuilder, RemoteProcedures> {
        public event Action<ReducerEventContext, Exception>? OnUnhandledReducerError;
    }

    public sealed class EventContext : IEventContext, IRemoteDbContext
    {
        private readonly DbConnection conn;

        /// <summary>
        /// The event that caused this callback to run.
        /// </summary>
        public readonly Event<Reducer> Event;

        /// <summary>
        /// Access to tables in the client cache, which stores a read-only replica of the remote database state.
        ///
        /// The returned <c>DbView</c> will have a method to access each table defined by the module.
        /// </summary>
        public RemoteTables Db => conn.Db;
        /// <summary>
        /// Access to reducers defined by the module.
        ///
        /// The returned <c>RemoteReducers</c> will have a method to invoke each reducer defined by the module,
        /// plus methods for adding and removing callbacks on each of those reducers.
        /// </summary>
        public RemoteReducers Reducers => conn.Reducers;
        /// <summary>
        /// Access to procedures defined by the module.
        ///
        /// The returned <c>RemoteProcedures</c> will have a method to invoke each procedure defined by the module,
        /// with a callback for when the procedure completes and returns a value.
        /// </summary>
        public RemoteProcedures Procedures => conn.Procedures;
        /// <summary>
        /// Returns <c>true</c> if the connection is active, i.e. has not yet disconnected.
        /// </summary>
        public bool IsActive => conn.IsActive;
        /// <summary>
        /// Close the connection.
        ///
        /// Throws an error if the connection is already closed.
        /// </summary>
        public void Disconnect() {
            conn.Disconnect();
        }
        /// <summary>
        /// Start building a subscription.
        /// </summary>
        /// <returns>A builder-pattern constructor for subscribing to queries,
        /// causing matching rows to be replicated into the client cache.</returns>
        public SubscriptionBuilder SubscriptionBuilder() => conn.SubscriptionBuilder();
        /// <summary>
        /// Get the <c>Identity</c> of this connection.
        ///
        /// This method returns null if the connection was constructed anonymously
        /// and we have not yet received our newly-generated <c>Identity</c> from the host.
        /// </summary>
        public Identity? Identity => conn.Identity;
        /// <summary>
        /// Get this connection's <c>ConnectionId</c>.
        /// </summary>
        public ConnectionId ConnectionId => conn.ConnectionId;
        /// <summary>
        /// Register a callback to be called when a reducer with no handler returns an error.
        /// </summary>
        public event Action<ReducerEventContext, Exception>? OnUnhandledReducerError {
            add => Reducers.InternalOnUnhandledReducerError += value;
            remove => Reducers.InternalOnUnhandledReducerError -= value;
        }

        internal EventContext(DbConnection conn, Event<Reducer> Event)
        {
            this.conn = conn;
            this.Event = Event;
        }
    }

    public sealed class ReducerEventContext : IReducerEventContext, IRemoteDbContext
    {
        private readonly DbConnection conn;
        /// <summary>
        /// The reducer event that caused this callback to run.
        /// </summary>
        public readonly ReducerEvent<Reducer> Event;

        /// <summary>
        /// Access to tables in the client cache, which stores a read-only replica of the remote database state.
        ///
        /// The returned <c>DbView</c> will have a method to access each table defined by the module.
        /// </summary>
        public RemoteTables Db => conn.Db;
        /// <summary>
        /// Access to reducers defined by the module.
        ///
        /// The returned <c>RemoteReducers</c> will have a method to invoke each reducer defined by the module,
        /// plus methods for adding and removing callbacks on each of those reducers.
        /// </summary>
        public RemoteReducers Reducers => conn.Reducers;
        /// <summary>
        /// Access to procedures defined by the module.
        ///
        /// The returned <c>RemoteProcedures</c> will have a method to invoke each procedure defined by the module,
        /// with a callback for when the procedure completes and returns a value.
        /// </summary>
        public RemoteProcedures Procedures => conn.Procedures;
        /// <summary>
        /// Returns <c>true</c> if the connection is active, i.e. has not yet disconnected.
        /// </summary>
        public bool IsActive => conn.IsActive;
        /// <summary>
        /// Close the connection.
        ///
        /// Throws an error if the connection is already closed.
        /// </summary>
        public void Disconnect() {
            conn.Disconnect();
        }
        /// <summary>
        /// Start building a subscription.
        /// </summary>
        /// <returns>A builder-pattern constructor for subscribing to queries,
        /// causing matching rows to be replicated into the client cache.</returns>
        public SubscriptionBuilder SubscriptionBuilder() => conn.SubscriptionBuilder();
        /// <summary>
        /// Get the <c>Identity</c> of this connection.
        ///
        /// This method returns null if the connection was constructed anonymously
        /// and we have not yet received our newly-generated <c>Identity</c> from the host.
        /// </summary>
        public Identity? Identity => conn.Identity;
        /// <summary>
        /// Get this connection's <c>ConnectionId</c>.
        /// </summary>
        public ConnectionId ConnectionId => conn.ConnectionId;
        /// <summary>
        /// Register a callback to be called when a reducer with no handler returns an error.
        /// </summary>
        public event Action<ReducerEventContext, Exception>? OnUnhandledReducerError {
            add => Reducers.InternalOnUnhandledReducerError += value;
            remove => Reducers.InternalOnUnhandledReducerError -= value;
        }

        internal ReducerEventContext(DbConnection conn, ReducerEvent<Reducer> reducerEvent)
        {
            this.conn = conn;
            Event = reducerEvent;
        }
    }

    public sealed class ErrorContext : IErrorContext, IRemoteDbContext
    {
        private readonly DbConnection conn;
        /// <summary>
        /// The <c>Exception</c> that caused this error callback to be run.
        /// </summary>
        public readonly Exception Event;
        Exception IErrorContext.Event {
            get {
                return Event;
            }
        }

        /// <summary>
        /// Access to tables in the client cache, which stores a read-only replica of the remote database state.
        ///
        /// The returned <c>DbView</c> will have a method to access each table defined by the module.
        /// </summary>
        public RemoteTables Db => conn.Db;
        /// <summary>
        /// Access to reducers defined by the module.
        ///
        /// The returned <c>RemoteReducers</c> will have a method to invoke each reducer defined by the module,
        /// plus methods for adding and removing callbacks on each of those reducers.
        /// </summary>
        public RemoteReducers Reducers => conn.Reducers;
        /// <summary>
        /// Access to procedures defined by the module.
        ///
        /// The returned <c>RemoteProcedures</c> will have a method to invoke each procedure defined by the module,
        /// with a callback for when the procedure completes and returns a value.
        /// </summary>
        public RemoteProcedures Procedures => conn.Procedures;
        /// <summary>
        /// Returns <c>true</c> if the connection is active, i.e. has not yet disconnected.
        /// </summary>
        public bool IsActive => conn.IsActive;
        /// <summary>
        /// Close the connection.
        ///
        /// Throws an error if the connection is already closed.
        /// </summary>
        public void Disconnect() {
            conn.Disconnect();
        }
        /// <summary>
        /// Start building a subscription.
        /// </summary>
        /// <returns>A builder-pattern constructor for subscribing to queries,
        /// causing matching rows to be replicated into the client cache.</returns>
        public SubscriptionBuilder SubscriptionBuilder() => conn.SubscriptionBuilder();
        /// <summary>
        /// Get the <c>Identity</c> of this connection.
        ///
        /// This method returns null if the connection was constructed anonymously
        /// and we have not yet received our newly-generated <c>Identity</c> from the host.
        /// </summary>
        public Identity? Identity => conn.Identity;
        /// <summary>
        /// Get this connection's <c>ConnectionId</c>.
        /// </summary>
        public ConnectionId ConnectionId => conn.ConnectionId;
        /// <summary>
        /// Register a callback to be called when a reducer with no handler returns an error.
        /// </summary>
        public event Action<ReducerEventContext, Exception>? OnUnhandledReducerError {
            add => Reducers.InternalOnUnhandledReducerError += value;
            remove => Reducers.InternalOnUnhandledReducerError -= value;
        }

        internal ErrorContext(DbConnection conn, Exception error)
        {
            this.conn = conn;
            Event = error;
        }
    }

    public sealed class SubscriptionEventContext : ISubscriptionEventContext, IRemoteDbContext
    {
        private readonly DbConnection conn;

        /// <summary>
        /// Access to tables in the client cache, which stores a read-only replica of the remote database state.
        ///
        /// The returned <c>DbView</c> will have a method to access each table defined by the module.
        /// </summary>
        public RemoteTables Db => conn.Db;
        /// <summary>
        /// Access to reducers defined by the module.
        ///
        /// The returned <c>RemoteReducers</c> will have a method to invoke each reducer defined by the module,
        /// plus methods for adding and removing callbacks on each of those reducers.
        /// </summary>
        public RemoteReducers Reducers => conn.Reducers;
        /// <summary>
        /// Access to procedures defined by the module.
        ///
        /// The returned <c>RemoteProcedures</c> will have a method to invoke each procedure defined by the module,
        /// with a callback for when the procedure completes and returns a value.
        /// </summary>
        public RemoteProcedures Procedures => conn.Procedures;
        /// <summary>
        /// Returns <c>true</c> if the connection is active, i.e. has not yet disconnected.
        /// </summary>
        public bool IsActive => conn.IsActive;
        /// <summary>
        /// Close the connection.
        ///
        /// Throws an error if the connection is already closed.
        /// </summary>
        public void Disconnect() {
            conn.Disconnect();
        }
        /// <summary>
        /// Start building a subscription.
        /// </summary>
        /// <returns>A builder-pattern constructor for subscribing to queries,
        /// causing matching rows to be replicated into the client cache.</returns>
        public SubscriptionBuilder SubscriptionBuilder() => conn.SubscriptionBuilder();
        /// <summary>
        /// Get the <c>Identity</c> of this connection.
        ///
        /// This method returns null if the connection was constructed anonymously
        /// and we have not yet received our newly-generated <c>Identity</c> from the host.
        /// </summary>
        public Identity? Identity => conn.Identity;
        /// <summary>
        /// Get this connection's <c>ConnectionId</c>.
        /// </summary>
        public ConnectionId ConnectionId => conn.ConnectionId;
        /// <summary>
        /// Register a callback to be called when a reducer with no handler returns an error.
        /// </summary>
        public event Action<ReducerEventContext, Exception>? OnUnhandledReducerError {
            add => Reducers.InternalOnUnhandledReducerError += value;
            remove => Reducers.InternalOnUnhandledReducerError -= value;
        }

        internal SubscriptionEventContext(DbConnection conn)
        {
            this.conn = conn;
        }
    }

    public sealed class ProcedureEventContext : IProcedureEventContext, IRemoteDbContext
    {
        private readonly DbConnection conn;
        /// <summary>
        /// The procedure event that caused this callback to run.
        /// </summary>
        public readonly ProcedureEvent Event;

        /// <summary>
        /// Access to tables in the client cache, which stores a read-only replica of the remote database state.
        ///
        /// The returned <c>DbView</c> will have a method to access each table defined by the module.
        /// </summary>
        public RemoteTables Db => conn.Db;
        /// <summary>
        /// Access to reducers defined by the module.
        ///
        /// The returned <c>RemoteReducers</c> will have a method to invoke each reducer defined by the module,
        /// plus methods for adding and removing callbacks on each of those reducers.
        /// </summary>
        public RemoteReducers Reducers => conn.Reducers;
        /// <summary>
        /// Access to procedures defined by the module.
        ///
        /// The returned <c>RemoteProcedures</c> will have a method to invoke each procedure defined by the module,
        /// with a callback for when the procedure completes and returns a value.
        /// </summary>
        public RemoteProcedures Procedures => conn.Procedures;
        /// <summary>
        /// Returns <c>true</c> if the connection is active, i.e. has not yet disconnected.
        /// </summary>
        public bool IsActive => conn.IsActive;
        /// <summary>
        /// Close the connection.
        ///
        /// Throws an error if the connection is already closed.
        /// </summary>
        public void Disconnect() {
            conn.Disconnect();
        }
        /// <summary>
        /// Start building a subscription.
        /// </summary>
        /// <returns>A builder-pattern constructor for subscribing to queries,
        /// causing matching rows to be replicated into the client cache.</returns>
        public SubscriptionBuilder SubscriptionBuilder() => conn.SubscriptionBuilder();
        /// <summary>
        /// Get the <c>Identity</c> of this connection.
        ///
        /// This method returns null if the connection was constructed anonymously
        /// and we have not yet received our newly-generated <c>Identity</c> from the host.
        /// </summary>
        public Identity? Identity => conn.Identity;
        /// <summary>
        /// Get this connection's <c>ConnectionId</c>.
        /// </summary>
        public ConnectionId ConnectionId => conn.ConnectionId;
        /// <summary>
        /// Register a callback to be called when a reducer with no handler returns an error.
        /// </summary>
        public event Action<ReducerEventContext, Exception>? OnUnhandledReducerError {
            add => Reducers.InternalOnUnhandledReducerError += value;
            remove => Reducers.InternalOnUnhandledReducerError -= value;
        }

        internal ProcedureEventContext(DbConnection conn, ProcedureEvent Event)
        {
            this.conn = conn;
            this.Event = Event;
        }
    }

    /// <summary>
    /// Builder-pattern constructor for subscription queries.
    /// </summary>
    public sealed class SubscriptionBuilder
    {
        private readonly IDbConnection conn;

        private event Action<SubscriptionEventContext>? Applied;
        private event Action<ErrorContext, Exception>? Error;

        /// <summary>
        /// Private API, use <c>conn.SubscriptionBuilder()</c> instead.
        /// </summary>
        public SubscriptionBuilder(IDbConnection conn)
        {
            this.conn = conn;
        }

        /// <summary>
        /// Register a callback to run when the subscription is applied.
        /// </summary>
        public SubscriptionBuilder OnApplied(
            Action<SubscriptionEventContext> callback
        )
        {
            Applied += callback;
            return this;
        }

        /// <summary>
        /// Register a callback to run when the subscription fails.
        ///
        /// Note that this callback may run either when attempting to apply the subscription,
        /// in which case <c>Self::on_applied</c> will never run,
        /// or later during the subscription's lifetime if the module's interface changes,
        /// in which case <c>Self::on_applied</c> may have already run.
        /// </summary>
        public SubscriptionBuilder OnError(
            Action<ErrorContext, Exception> callback
        )
        {
            Error += callback;
            return this;
        }
    
        /// <summary>
        /// Add a typed query to this subscription.
        ///
        /// This is the entry point for building subscriptions without writing SQL by hand.
        /// Once a typed query is added, only typed queries may follow (SQL and typed queries cannot be mixed).
        /// </summary>
        public TypedSubscriptionBuilder AddQuery<TRow>(
            Func<QueryBuilder, global::SpacetimeDB.IQuery<TRow>> build
        )
        {
            var typed = new TypedSubscriptionBuilder(conn, Applied, Error);
            return typed.AddQuery(build);
        }

        /// <summary>
        /// Subscribe to the following SQL queries.
        ///
        /// This method returns immediately, with the data not yet added to the DbConnection.
        /// The provided callbacks will be invoked once the data is returned from the remote server.
        /// Data from all the provided queries will be returned at the same time.
        ///
        /// See the SpacetimeDB SQL docs for more information on SQL syntax:
        /// <a href="https://spacetimedb.com/docs/reference/sql">https://spacetimedb.com/docs/reference/sql</a>
        /// </summary>
        public SubscriptionHandle Subscribe(
            string[] querySqls
        ) => new(conn, Applied, Error, querySqls);

        /// <summary>
        /// Subscribe to all rows from all tables.
        ///
        /// This method is intended as a convenience
        /// for applications where client-side memory use and network bandwidth are not concerns.
        /// Applications where these resources are a constraint
        /// should register more precise queries via <c>Self.Subscribe</c>
        /// in order to replicate only the subset of data which the client needs to function.
        ///
        /// This method should not be combined with <c>Self.Subscribe</c> on the same <c>DbConnection</c>.
        /// A connection may either <c>Self.Subscribe</c> to particular queries,
        /// or <c>Self.SubscribeToAllTables</c>, but not both.
        /// Attempting to call <c>Self.Subscribe</c>
        /// on a <c>DbConnection</c> that has previously used <c>Self.SubscribeToAllTables</c>,
        /// or vice versa, may misbehave in any number of ways,
        /// including dropping subscriptions, corrupting the client cache, or panicking.
        /// </summary>
        public SubscriptionHandle SubscribeToAllTables() =>
            new(conn, Applied, Error, QueryBuilder.AllTablesSqlQueries());
    }

    public sealed class SubscriptionHandle : SubscriptionHandleBase<SubscriptionEventContext, ErrorContext> {
        /// <summary>
        /// Internal API. Construct <c>SubscriptionHandle</c>s using <c>conn.SubscriptionBuilder</c>.
        /// </summary>
        public SubscriptionHandle(
            IDbConnection conn,
            Action<SubscriptionEventContext>? onApplied,
            Action<ErrorContext, Exception>? onError,
            string[] querySqls
        ) : base(conn, onApplied, onError, querySqls)
        { }
    }
"#;

pub struct Csharp<'opts> {
    pub namespace: &'opts str,
    /// Write product types only as classes (without the struct versions).
    /// We use this for SpacetimeDB's own generated types.
    pub classes_only: bool,
    /// Write the product types that table rows use as Burst-compatible structs (see [`burst_types`]),
    /// for Unity projects with `com.unity.collections`.
    pub burst: bool,
}

impl Lang for Csharp<'_> {
    fn generate_table_file_from_schema(&self, module: &ModuleDef, table: &TableDef, schema: TableSchema) -> OutputFile {
        self.scope(module)
            .generate_table_file_from_schema(module, table, schema)
    }

    fn generate_type_files(&self, module: &ModuleDef, typ: &TypeDef) -> Vec<OutputFile> {
        self.scope(module).generate_type_files(module, typ)
    }

    fn generate_reducer_file(&self, module: &ModuleDef, reducer: &ReducerDef) -> OutputFile {
        self.scope(module).generate_reducer_file(module, reducer)
    }

    fn generate_procedure_file(&self, module: &ModuleDef, procedure: &ProcedureDef) -> OutputFile {
        self.scope(module).generate_procedure_file(module, procedure)
    }

    fn generate_submodule_table_file(&self, module: &ModuleDef, table: &TableDef) -> OutputFile {
        scoped_file(
            module.accessor_path(),
            self.scope(module).generate_table_file(module, table),
        )
    }

    fn generate_submodule_view_file(&self, module: &ModuleDef, view: &ViewDef) -> OutputFile {
        scoped_file(
            module.accessor_path(),
            self.scope(module).generate_view_file(module, view),
        )
    }

    fn generate_submodule_reducer_file(&self, module: &ModuleDef, reducer: &ReducerDef) -> OutputFile {
        scoped_file(
            module.accessor_path(),
            self.scope(module).generate_reducer_file(module, reducer),
        )
    }

    fn generate_submodule_procedure_file(&self, module: &ModuleDef, procedure: &ProcedureDef) -> OutputFile {
        scoped_file(
            module.accessor_path(),
            self.scope(module).generate_procedure_file(module, procedure),
        )
    }

    fn generate_global_files(&self, module: &ModuleDef, options: &CodegenOptions) -> Vec<OutputFile> {
        let mut files = self.scope(module).generate_global_files(module, options);
        self.child_files(module, &mut files);
        files
    }
}

impl Csharp<'_> {
    fn scope(&self, module: &ModuleDef) -> CsharpScope<'_> {
        let namespace = clr_namespace(self.namespace, module.accessor_path());
        CsharpScope {
            namespace,
            root_namespace: self.namespace,
            path: module.path().clone(),
            classes_only: self.classes_only,
            burst_types: if self.burst {
                burst_types(module)
            } else {
                BTreeSet::new()
            },
        }
    }

    fn child_files(&self, module: &ModuleDef, files: &mut Vec<OutputFile>) {
        for child in module.submodules().values() {
            let path = child.accessor_path();
            let scope = self.scope(child);
            // Child typespaces are independent, including types used only by functions.
            for typ in child.types() {
                files.extend(
                    scope
                        .generate_type_files(child, typ)
                        .into_iter()
                        .map(|file| scoped_file(path, file)),
                );
            }
            files.push(scoped_file(path, scope.child_globals(child)));
            self.child_files(child, files);
        }
    }
}

/// Generate the bindings a C# module uses to call `module`'s reducers through outbox tables.
pub(super) fn generate_csharp_module_bindings(
    module: &ModuleDef,
    namespace: &str,
    dependency_name: Option<&str>,
) -> Vec<OutputFile> {
    // TODO: Generate IDC bindings for submodules. Only root types and reducers are emitted for now.
    let ctx = TypeContext::Receiver { namespace };
    let type_refs = module_binding_reducer_type_refs(module);
    let mut files = vec![receiver_identity_file(namespace)];
    for typ in iter_types(module).filter(|typ| type_refs.contains(&typ.ty)) {
        let name = receiver_type_name(module, typ.ty, namespace);
        let mut output = CsharpAutogen::new_receiver(namespace);
        match dependency_name {
            Some(dependency) => writeln!(
                output,
                "[global::SpacetimeDB.Type(Name = \"{}\")]",
                dependency_scoped_type_name(dependency, &typ.accessor_name)
            ),
            None => writeln!(output, "[global::SpacetimeDB.Type]"),
        }
        match &module.typespace_for_generate()[typ.ty] {
            AlgebraicTypeDef::Sum(sum) => write_sum(module, &mut output, &name, sum, ctx),
            AlgebraicTypeDef::Product(product) => {
                autogen_csharp_product_common(module, &mut output, name.clone(), product, "", ctx, |_| {})
            }
            AlgebraicTypeDef::PlainEnum(plain_enum) => write_plain_enum(&mut output, &name, plain_enum),
        }
        files.push(OutputFile {
            filename: format!("Types/{name}.g.cs"),
            code: output.into_inner(),
        });
    }
    files.extend(
        iter_reducers(module, CodegenVisibility::OnlyPublic)
            .map(|reducer| receiver_reducer_file(module, reducer, namespace)),
    );
    files
}

/// The C# name of a receiver type. Names the bindings need for themselves get a `_` suffix:
/// the `Identity` wrapper, the `Reducers` class, and the root namespaces that source
/// generators write without `global::` (`System` and the bindings' own; Pascal case never
/// produces `SpacetimeDB`). Only the C# name changes, not the type's name in the schema.
fn receiver_type_name(module: &ModuleDef, r: AlgebraicTypeRef, namespace: &str) -> String {
    let name = type_ref_name(module, r);
    let root = namespace.split('.').next().unwrap_or_default();
    if ["Identity", "Reducers", "System", root].contains(&name.as_str()) {
        name + "_"
    } else {
        name
    }
}

/// A per-dependency identity, so a sender can't pass one database's identity where another's
/// is expected. On the wire and in the schema it's a plain `Identity`.
fn receiver_identity_file(namespace: &str) -> OutputFile {
    let mut output = CsharpAutogen::new_receiver(namespace);
    write!(
        output,
        "\
public readonly record struct Identity(global::SpacetimeDB.Identity Value)
{{
    public static explicit operator Identity(global::SpacetimeDB.Identity value) => new(value);

    public static implicit operator global::SpacetimeDB.Identity(Identity value) => value.Value;

    public override string ToString() => Value.ToString();

    public readonly struct BSATN : global::SpacetimeDB.BSATN.IReadWrite<Identity>
    {{
        public Identity Read(global::System.IO.BinaryReader reader) => new(new global::SpacetimeDB.Identity.BSATN().Read(reader));

        public void Write(global::System.IO.BinaryWriter writer, Identity value) => new global::SpacetimeDB.Identity.BSATN().Write(writer, value.Value);

        public global::SpacetimeDB.BSATN.AlgebraicType GetAlgebraicType(global::SpacetimeDB.BSATN.ITypeRegistrar registrar) => new global::SpacetimeDB.Identity.BSATN().GetAlgebraicType(registrar);
    }}
}}
"
    );
    OutputFile {
        filename: "Identity.g.cs".to_owned(),
        code: output.into_inner(),
    }
}

/// A marker class describing one receiver reducer, read by the module source generator
/// when an outbox table names it. It's never instantiated.
fn receiver_reducer_file(module: &ModuleDef, reducer: &ReducerDef, namespace: &str) -> OutputFile {
    let ctx = TypeContext::Receiver { namespace };
    let mut class_name = reducer.accessor_name.deref().to_case(Case::Pascal);
    // A nested class can't have its enclosing class's name.
    if class_name == "Reducers" {
        class_name.push('_');
    }
    let mut output = CsharpAutogen::new_receiver(namespace);
    writeln!(output, "public static partial class Reducers");
    indented_block(&mut output, |output| {
        writeln!(
            output,
            "public abstract class {class_name} : global::SpacetimeDB.Internal.IOutboxReceiver"
        );
        indented_block(output, |output| {
            writeln!(output, "public const string ReducerName = \"{}\";", reducer.name);
            writeln!(
                output,
                "public const string SignatureHash = \"{}\";",
                reducer_signature_hash(module, reducer)
            );
            if !reducer.params_for_generate.elements.is_empty() {
                writeln!(output);
            }
            // Outbox columns match these by name, like Rust's outbox macros.
            for (param, ty) in &reducer.params_for_generate.elements {
                let field = param.deref().to_case(Case::Snake);
                writeln!(output, "public {} @{field} = default!;", ty_fmt_in(module, ty, ctx));
            }
        });
    });
    OutputFile {
        filename: format!("Reducers/{class_name}.g.cs"),
        code: output.into_inner(),
    }
}

struct CsharpScope<'a> {
    namespace: String,
    root_namespace: &'a str,
    // Canonical database path, never a C# member or CLR namespace path.
    path: NamespacePath,
    classes_only: bool,
    /// The product types written as Burst-compatible structs. Empty without `--burst`.
    burst_types: BTreeSet<AlgebraicTypeRef>,
}

fn scoped_file(path: &NamespacePath, mut file: OutputFile) -> OutputFile {
    file.filename = format!("{}/{}", path.join_segments("/"), file.filename);
    file
}

fn clr_namespace(root: &str, path: &NamespacePath) -> String {
    let mut namespace = root.to_owned();
    for segment in path.segments() {
        // Keep namespace accessors verbatim; @ also handles keyword identifiers.
        write!(namespace, ".@{segment}").unwrap();
    }
    namespace
}

fn member_path(path: &NamespacePath) -> String {
    path.segments().iter().map(|segment| format!("@{segment}.")).collect()
}

impl CsharpScope<'_> {
    /// The C# type of a column of the table whose rows are `row`: Burst-compatible rows store
    /// strings and lists as native collections.
    fn column_ty(&self, module: &ModuleDef, row: AlgebraicTypeRef, ty: &AlgebraicTypeUse) -> String {
        if self.burst_types.contains(&row) {
            native_ty_fmt(module, ty)
        } else {
            ty_fmt(module, ty).to_string()
        }
    }

    fn root_type(&self, name: &str) -> String {
        if self.path.is_empty() {
            name.to_owned()
        } else {
            format!("global::{}.{name}", self.root_namespace)
        }
    }

    fn sql_name(&self, name: &Identifier) -> String {
        match self.path.segments() {
            [] => format!("new global::SpacetimeDB.SqlTableName({:?})", name.deref()),
            [namespace] => format!(
                "new global::SpacetimeDB.SqlTableName({namespace:?}, {:?})",
                name.deref()
            ),
            namespaces => format!(
                "new global::SpacetimeDB.SqlTableName(new string[] {{ {} }}, {:?})",
                namespaces
                    .iter()
                    .map(|segment| format!("{segment:?}"))
                    .collect::<Vec<_>>()
                    .join(", "),
                name.deref()
            ),
        }
    }

    fn child_members(&self, output: &mut CodeIndenter<String>, module: &ModuleDef, container: &str) {
        for child in module.submodules().values() {
            let name = child.mount_accessor_name().unwrap();
            let namespace = clr_namespace(self.root_namespace, child.accessor_path());
            if container == "From" {
                writeln!(output, "public global::{namespace}.From @{name} {{ get; }} = new();");
            } else {
                writeln!(output, "public global::{namespace}.{container} @{name} {{ get; }}");
            }
        }
    }

    fn function_container(&self, output: &mut CodeIndenter<String>, module: &ModuleDef, container: &str) {
        writeln!(output, "public sealed partial class {container} : RemoteBase");
        indented_block(output, |output| {
            self.child_members(output, module, container);
            let conn = self.root_type("DbConnection");
            if module.submodules().is_empty() {
                writeln!(output, "internal {container}({conn} conn) : base(conn) {{ }}");
            } else {
                writeln!(output, "internal {container}({conn} conn) : base(conn)");
                indented_block(output, |output| {
                    for child in module.submodules().values() {
                        let name = child.mount_accessor_name().unwrap();
                        writeln!(output, "@{name} = new(conn);");
                        if container == "RemoteReducers" {
                            writeln!(output, "@{name}.InternalOnUnhandledReducerError += (ctx, error) => InternalOnUnhandledReducerError?.Invoke(ctx, error);");
                        }
                    }
                });
            }
            if container == "RemoteReducers" {
                let context = self.root_type("ReducerEventContext");
                if !self.path.is_empty()
                    && module.submodules().is_empty()
                    && iter_reducers(module, crate::CodegenVisibility::OnlyPublic)
                        .next()
                        .is_none()
                {
                    // An empty namespace cannot raise an error; avoid an unused backing event.
                    writeln!(output, "internal event Action<{context}, Exception>? InternalOnUnhandledReducerError {{ add {{ }} remove {{ }} }}");
                } else {
                    writeln!(
                        output,
                        "internal event Action<{context}, Exception>? InternalOnUnhandledReducerError;"
                    );
                }
            }
        });
        writeln!(output);
    }

    fn from(&self, output: &mut CodeIndenter<String>, module: &ModuleDef, options: &CodegenOptions) {
        writeln!(output, "public sealed class From");
        indented_block(output, |output| {
            self.child_members(output, module, "From");
            for (name, accessor_name, product_type_ref) in iter_table_names_and_types(module, options.visibility) {
                let method_name = accessor_name.deref().to_case(Case::Pascal);
                let row_type = type_ref_name(module, product_type_ref);
                let table_name_lit = if self.path.is_empty() {
                    format!("{:?}", name.deref())
                } else {
                    format!("RemoteTables.{method_name}Handle.SqlName")
                };
                writeln!(output, "public global::SpacetimeDB.Table<{row_type}, {method_name}Cols, {method_name}IxCols> {method_name}() => new({table_name_lit}, new {method_name}Cols({table_name_lit}), new {method_name}IxCols({table_name_lit}));");
            }
        });
        writeln!(output);
    }

    fn child_globals(&self, module: &ModuleDef) -> OutputFile {
        let mut output = CsharpAutogen::new(&self.namespace, &["System.Collections.Generic"], false);
        self.function_container(&mut output, module, "RemoteReducers");
        self.function_container(&mut output, module, "RemoteProcedures");
        writeln!(output, "public sealed partial class RemoteTables");
        indented_block(&mut output, |output| {
            self.child_members(output, module, "RemoteTables");
            writeln!(
                output,
                "internal RemoteTables(global::{}.DbConnection conn, Action<IRemoteTableHandle> register)",
                self.root_namespace
            );
            indented_block(output, |output| {
                for (_, accessor, _) in iter_table_names_and_types(module, crate::CodegenVisibility::OnlyPublic) {
                    writeln!(
                        output,
                        "register({} = new(conn));",
                        accessor.deref().to_case(Case::Pascal)
                    );
                }
                for child in module.submodules().values() {
                    let name = child.mount_accessor_name().unwrap();
                    writeln!(output, "@{name} = new(conn, register);");
                }
            });
        });
        self.from(&mut output, module, &CodegenOptions::default());
        writeln!(output, "public abstract partial class Reducer");
        indented_block(&mut output, |output| writeln!(output, "private Reducer() {{ }}"));
        writeln!(output, "public abstract partial class Procedure");
        indented_block(&mut output, |output| writeln!(output, "private Procedure() {{ }}"));
        OutputFile {
            filename: "Namespace.g.cs".to_owned(),
            code: output.into_inner(),
        }
    }
}

impl Lang for CsharpScope<'_> {
    fn generate_table_file_from_schema(&self, module: &ModuleDef, table: &TableDef, schema: TableSchema) -> OutputFile {
        let mut output = CsharpAutogen::new(
            &self.namespace,
            &[
                "SpacetimeDB.BSATN",
                "SpacetimeDB.ClientApi",
                "System.Collections.Generic",
                "System.Runtime.Serialization",
            ],
            false,
        );

        writeln!(output, "public sealed partial class RemoteTables");
        indented_block(&mut output, |output| {
            let csharp_table_name = table.accessor_name.deref().to_case(Case::Pascal);
            let csharp_table_class_name = csharp_table_name.clone() + "Handle";
            let table_type = type_ref_name(module, table.product_type_ref);
            let context = self.root_type("EventContext");

            let product_type: &ProductTypeDef = module.typespace_for_generate()[table.product_type_ref]
                .as_product()
                .unwrap();
            // The cache keys rows by their primary key. Tables without one, and event tables, use base
            // classes without a key type.
            let primary_key = schema.pk().map(|pk| {
                let (_, ty) = &product_type.elements[pk.col_pos.idx()];
                (
                    pk.col_name.deref().to_case(Case::Pascal),
                    self.column_ty(module, table.product_type_ref, ty),
                )
            });
            let base_class = match &primary_key {
                _ if table.is_event => format!("RemoteEventTableHandle<{context}, {table_type}>"),
                Some((_, key_type)) => format!("RemoteTableHandle<{context}, {table_type}, {key_type}>"),
                None => format!("RemoteTableHandle<{context}, {table_type}>"),
            };
            writeln!(output, "public sealed class {csharp_table_class_name} : {base_class}");
            indented_block(output, |output| {
                writeln!(
                    output,
                    "public override string RemoteTableName => \"{}{}\";",
                    self.path, table.name
                );
                if !self.path.is_empty() {
                    writeln!(
                        output,
                        "internal static readonly global::SpacetimeDB.SqlTableName SqlName = {};",
                        self.sql_name(&table.name)
                    );
                    writeln!(
                        output,
                        "protected override global::SpacetimeDB.SqlTableName RemoteSqlTableName => SqlName;"
                    );
                }
                writeln!(output);

                // If this is a table, we want to generate event accessor and indexes
                let mut index_names = Vec::new();

                let emit_unique_index = |output: &mut CodeIndenter<String>,
                                         index_names: &mut Vec<String>,
                                         csharp_index_name: String,
                                         field_name: &Identifier,
                                         field_type: &AlgebraicTypeUse| {
                    if index_names.contains(&csharp_index_name) {
                        return;
                    }

                    let csharp_index_class_name = csharp_index_name.clone() + "UniqueIndex";
                    let csharp_field_name_pascal = field_name.deref().to_case(Case::Pascal);
                    let csharp_field_type = self.column_ty(module, table.product_type_ref, field_type);

                    writeln!(
                        output,
                        "public sealed class {csharp_index_class_name} : UniqueIndexBase<{csharp_field_type}>"
                    );
                    indented_block(output, |output| {
                        writeln!(
                                output,
                                "protected override {csharp_field_type} GetKey(in {table_type} row) => row.{csharp_field_name_pascal};"
                            );
                        writeln!(output);
                        writeln!(
                            output,
                            "public {csharp_index_class_name}({csharp_table_class_name} table) : base(table) {{ }}"
                        );
                        writeln!(output);
                        emit_unique_index_find(output, &table_type, &csharp_field_type);
                    });
                    writeln!(output);
                    writeln!(output, "public readonly {csharp_index_class_name} {csharp_index_name};");
                    writeln!(output);

                    index_names.push(csharp_index_name);
                };

                for idx in iter_indexes(table) {
                    let Some(accessor_name) = idx.accessor_name.as_ref() else {
                        // If there is no accessor name, we shouldn't generate a client-side index accessor.
                        continue;
                    };

                    // Whatever the index algorithm on the host,
                    // the client can still use btrees.
                    let columns = idx.algorithm.columns();
                    let get_csharp_field_name_and_type = |col_pos: ColId| {
                        let (field_name, field_type) = &product_type.elements[col_pos.idx()];
                        let csharp_field_name_pascal = field_name.deref().to_case(Case::Pascal);
                        let csharp_field_type = self.column_ty(module, table.product_type_ref, field_type);
                        (csharp_field_name_pascal, csharp_field_type)
                    };

                    let (row_to_key, key_type) = match columns.as_singleton() {
                        Some(col_pos) => {
                            let (field_name, field_type) = get_csharp_field_name_and_type(col_pos);
                            (format!("row.{field_name}"), field_type)
                        }
                        None => {
                            let mut key_accessors = Vec::new();
                            let mut key_type_elems = Vec::new();
                            for (field_name, field_type) in columns.iter().map(get_csharp_field_name_and_type) {
                                key_accessors.push(format!("row.{field_name}"));
                                key_type_elems.push(format!("{field_type} {field_name}"));
                            }
                            (
                                format!("({})", key_accessors.join(", ")),
                                format!("({})", key_type_elems.join(", ")),
                            )
                        }
                    };

                    let csharp_index_name = accessor_name.deref().to_case(Case::Pascal);

                    if schema.is_unique(&columns) {
                        if let Some(col_pos) = columns.as_singleton() {
                            let (field_name, field_type) = &product_type.elements[col_pos.idx()];
                            emit_unique_index(output, &mut index_names, csharp_index_name, field_name, field_type);
                        } else {
                            let csharp_index_class_name = csharp_index_name.clone() + "UniqueIndex";

                            writeln!(
                                output,
                                "public sealed class {csharp_index_class_name} : UniqueIndexBase<{key_type}>"
                            );
                            indented_block(output, |output| {
                                writeln!(
                                    output,
                                    "protected override {key_type} GetKey(in {table_type} row) => {row_to_key};"
                                );
                                writeln!(output);
                                writeln!(
                                    output,
                                    "public {csharp_index_class_name}({csharp_table_class_name} table) : base(table) {{ }}"
                                );
                                writeln!(output);
                                emit_unique_index_find(output, &table_type, &key_type);
                            });
                            writeln!(output);
                            writeln!(output, "public readonly {csharp_index_class_name} {csharp_index_name};");
                            writeln!(output);

                            index_names.push(csharp_index_name);
                        }
                        continue;
                    }

                    let csharp_index_class_name = csharp_index_name.clone() + "Index";

                    writeln!(
                        output,
                        "public sealed class {csharp_index_class_name} : BTreeIndexBase<{key_type}>"
                    );
                    indented_block(output, |output| {
                        writeln!(
                            output,
                            "protected override {key_type} GetKey(in {table_type} row) => {row_to_key};"
                        );
                        writeln!(output);
                        writeln!(
                            output,
                            "public {csharp_index_class_name}({csharp_table_class_name} table) : base(table) {{ }}"
                        );
                    });
                    writeln!(output);
                    writeln!(output, "public readonly {csharp_index_class_name} {csharp_index_name};");
                    writeln!(output);

                    index_names.push(csharp_index_name);
                }

                for (field_name, field_type) in iter_unique_cols(module.typespace_for_generate(), &schema, product_type)
                {
                    emit_unique_index(
                        output,
                        &mut index_names,
                        field_name.deref().to_case(Case::Pascal),
                        field_name,
                        field_type,
                    );
                }

                let connection = self.root_type("DbConnection");
                writeln!(
                    output,
                    "internal {csharp_table_class_name}({connection} conn) : base(conn)"
                );
                indented_block(output, |output| {
                    for csharp_index_name in &index_names {
                        writeln!(output, "{csharp_index_name} = new(this);");
                    }
                });

                if let Some((col_name, key_type)) = primary_key.as_ref().filter(|_| !table.is_event) {
                    writeln!(output);
                    writeln!(
                        output,
                        "protected override {key_type} GetPrimaryKey(in {table_type} row) => row.{col_name};"
                    );
                }
            });
            writeln!(output);
            writeln!(output, "public readonly {csharp_table_class_name} {csharp_table_name};");
        });

        // Emit top-level Cols/IxCols helpers for the typed query builder.
        writeln!(output);

        let cols_owner_name = table.accessor_name.deref().to_case(Case::Pascal);
        let row_type = type_ref_name(module, table.product_type_ref);
        let product_type = module.typespace_for_generate()[table.product_type_ref]
            .as_product()
            .unwrap();

        let mut ix_col_positions: BTreeSet<usize> = BTreeSet::new();
        for idx in iter_indexes(table) {
            if let IndexAlgorithm::BTree(BTreeAlgorithm { columns }) = &idx.algorithm {
                for col_pos in columns.iter() {
                    ix_col_positions.insert(col_pos.idx());
                }
            }
        }
        for (columns, constraints) in schema.backcompat_column_constraints() {
            if constraints.has_indexed() || constraints.has_unique() || constraints.has_primary_key() {
                for col_pos in columns.iter() {
                    ix_col_positions.insert(col_pos.idx());
                }
            }
        }

        writeln!(output, "public sealed class {cols_owner_name}Cols");
        indented_block(&mut output, |output| {
            for (field_name, field_type) in &product_type.elements {
                let prop = field_name.deref().to_case(Case::Pascal);
                let (col_ty, ty) = match field_type {
                    AlgebraicTypeUse::Option(inner) => ("Col", ty_fmt(module, inner).to_string()),
                    _ => ("Col", ty_fmt(module, field_type).to_string()),
                };
                writeln!(
                    output,
                    "public global::SpacetimeDB.{col_ty}<{row_type}, {ty}> {prop} {{ get; }}"
                );
            }
            writeln!(output);
            let name_type = if self.path.is_empty() {
                "string"
            } else {
                "global::SpacetimeDB.SqlTableName"
            };
            writeln!(output, "public {cols_owner_name}Cols({name_type} tableName)");
            indented_block(output, |output| {
                for (field_name, field_type) in &product_type.elements {
                    let prop = field_name.deref().to_case(Case::Pascal);
                    let (col_ty, ty) = match field_type {
                        AlgebraicTypeUse::Option(inner) => ("Col", ty_fmt(module, inner).to_string()),
                        _ => ("Col", ty_fmt(module, field_type).to_string()),
                    };
                    let col_name = field_name.deref();
                    writeln!(
                        output,
                        "{prop} = new global::SpacetimeDB.{col_ty}<{row_type}, {ty}>(tableName, \"{col_name}\");"
                    );
                }
            });
        });
        writeln!(output);

        writeln!(output, "public sealed class {cols_owner_name}IxCols");
        indented_block(&mut output, |output| {
            for (i, (field_name, field_type)) in product_type.elements.iter().enumerate() {
                if !ix_col_positions.contains(&i) {
                    continue;
                }
                let prop = field_name.deref().to_case(Case::Pascal);
                let (col_ty, ty) = match field_type {
                    AlgebraicTypeUse::Option(inner) => ("IxCol", ty_fmt(module, inner).to_string()),
                    _ => ("IxCol", ty_fmt(module, field_type).to_string()),
                };
                writeln!(
                    output,
                    "public global::SpacetimeDB.{col_ty}<{row_type}, {ty}> {prop} {{ get; }}"
                );
            }
            writeln!(output);
            let name_type = if self.path.is_empty() {
                "string"
            } else {
                "global::SpacetimeDB.SqlTableName"
            };
            writeln!(output, "public {cols_owner_name}IxCols({name_type} tableName)");
            indented_block(output, |output| {
                for (i, (field_name, field_type)) in product_type.elements.iter().enumerate() {
                    if !ix_col_positions.contains(&i) {
                        continue;
                    }
                    let prop = field_name.deref().to_case(Case::Pascal);
                    let (col_ty, ty) = match field_type {
                        AlgebraicTypeUse::Option(inner) => ("IxCol", ty_fmt(module, inner).to_string()),
                        _ => ("IxCol", ty_fmt(module, field_type).to_string()),
                    };
                    let col_name = field_name.deref();
                    writeln!(
                        output,
                        "{prop} = new global::SpacetimeDB.{col_ty}<{row_type}, {ty}>(tableName, \"{col_name}\");"
                    );
                }
            });
        });

        OutputFile {
            filename: format!("Tables/{}.g.cs", table.accessor_name.deref().to_case(Case::Pascal)),
            code: output.into_inner(),
        }
    }

    fn generate_type_files(&self, module: &ModuleDef, typ: &TypeDef) -> Vec<OutputFile> {
        let name = collect_case(Case::Pascal, typ.accessor_name.name_segments());
        let filename = format!("Types/{name}.g.cs");
        let code = match &module.typespace_for_generate()[typ.ty] {
            AlgebraicTypeDef::Sum(sum) => autogen_csharp_sum(module, name.clone(), sum, &self.namespace),
            AlgebraicTypeDef::Product(prod) => autogen_csharp_tuple(
                module,
                name.clone(),
                prod,
                &self.namespace,
                self.classes_only,
                self.burst_types.contains(&typ.ty),
            ),
            AlgebraicTypeDef::PlainEnum(plain_enum) => {
                autogen_csharp_plain_enum(name.clone(), plain_enum, &self.namespace)
            }
        };

        vec![OutputFile { filename, code }]
    }

    fn generate_reducer_file(&self, module: &ModuleDef, reducer: &spacetimedb_schema::def::ReducerDef) -> OutputFile {
        let mut output = CsharpAutogen::new(
            &self.namespace,
            &[
                "SpacetimeDB.ClientApi",
                "System.Collections.Generic",
                "System.Runtime.Serialization",
            ],
            false,
        );

        writeln!(output, "public sealed partial class RemoteReducers : RemoteBase");
        indented_block(&mut output, |output| {
            let context = self.root_type("ReducerEventContext");
            let func_name_pascal_case = reducer.accessor_name.deref().to_case(Case::Pascal);
            let delegate_separator = if reducer.params_for_generate.elements.is_empty() {
                ""
            } else {
                ", "
            };

            let (func_params, func_args) =
                build_func_params_and_args(module, reducer.params_for_generate.into_iter(), &self.namespace);

            writeln!(
                output,
                "public delegate void {func_name_pascal_case}Handler({context} ctx{delegate_separator}{func_params});"
            );
            writeln!(
                output,
                "public event {func_name_pascal_case}Handler? On{func_name_pascal_case};"
            );
            writeln!(output);

            if is_reducer_invokable(reducer) {
                writeln!(output, "public void {func_name_pascal_case}({func_params})");
                indented_block(output, |output| {
                    writeln!(
                        output,
                        "conn.InternalCallReducer(new Reducer.{func_name_pascal_case}({func_args}));"
                    );
                });
                writeln!(output);
            }

            writeln!(
                output,
                "public bool Invoke{func_name_pascal_case}({context} ctx, Reducer.{func_name_pascal_case} args)"
            );
            indented_block(output, |output| {
                writeln!(output, "if (On{func_name_pascal_case} == null)");
                indented_block(output, |output| {
                    writeln!(output, "if (InternalOnUnhandledReducerError != null)");
                    indented_block(output, |output| {
                        writeln!(output, "switch(ctx.Event.Status)");
                        indented_block(output, |output| {
                            writeln!(output, "case Status.Failed(var reason): InternalOnUnhandledReducerError(ctx, new Exception(reason)); break;");
                            writeln!(output, "case Status.OutOfEnergy(var _): InternalOnUnhandledReducerError(ctx, new Exception(\"out of energy\")); break;");
                            writeln!(output, "case Status.UnknownResult(var _): InternalOnUnhandledReducerError(ctx, new UnknownResultException()); break;");
                        });
                    });
                    writeln!(output, "return false;");
                });

                writeln!(output, "On{func_name_pascal_case}(");
                // Write out arguments one per line
                {
                    indent_scope!(output);
                    write!(output, "ctx");
                    for (arg_name, _) in &reducer.params_for_generate {
                        writeln!(output, ",");
                        let arg_name = arg_name.deref().to_case(Case::Pascal);
                        write!(output, "args.{arg_name}");
                    }
                    writeln!(output);
                }
                writeln!(output, ");");
                writeln!(output, "return true;");
            });
        });

        writeln!(output);

        writeln!(output, "public abstract partial class Reducer");
        indented_block(&mut output, |output| {
            let base_type = if self.path.is_empty() {
                "Reducer, IReducerArgs".to_owned()
            } else {
                format!("global::{}.Reducer, IReducerArgs", self.root_namespace)
            };
            autogen_csharp_product_common(
                module,
                output,
                reducer.accessor_name.deref().to_case(Case::Pascal),
                &reducer.params_for_generate,
                &base_type,
                TypeContext::Client,
                |output| {
                    if !reducer.params_for_generate.elements.is_empty() {
                        writeln!(output);
                    }
                    writeln!(output, "string IReducerArgs.ReducerName => \"{}\";", reducer.name);
                },
            );
        });

        OutputFile {
            filename: format!("Reducers/{}.g.cs", reducer.accessor_name.deref().to_case(Case::Pascal)),
            code: output.into_inner(),
        }
    }

    fn generate_procedure_file(
        &self,
        module: &ModuleDef,
        procedure: &spacetimedb_schema::def::ProcedureDef,
    ) -> OutputFile {
        let mut output = CsharpAutogen::new(
            &self.namespace,
            &[
                "SpacetimeDB.ClientApi",
                "System.Collections.Generic",
                "System.Runtime.Serialization",
            ],
            false,
        );

        writeln!(output, "public sealed partial class RemoteProcedures : RemoteBase");
        indented_block(&mut output, |output| {
            let func_name_pascal_case = procedure.accessor_name.deref().to_case(Case::Pascal);
            let delegate_separator = if procedure.params_for_generate.elements.is_empty() {
                ""
            } else {
                ", "
            };

            let (func_params, func_args) =
                build_func_params_and_args(module, procedure.params_for_generate.into_iter(), &self.namespace);
            let return_type_str = ty_fmt_with_ns(module, &procedure.return_type_for_generate, &self.namespace);
            // Generate the clean public API that users call to allow us of BSATN.Decode<> then reflect to the proper return type
            writeln!(
                output,
                "public void {func_name_pascal_case}({func_params}{delegate_separator}ProcedureCallback<{return_type_str}> callback)"
            );
            indented_block(output, |output| {
                writeln!(output, "// Convert the clean callback to the wrapper callback");
                writeln!(
                    output,
                    "Internal{func_name_pascal_case}({func_args}{delegate_separator}(ctx, result) => {{"
                );

                writeln!(output, "if (result.IsSuccess && result.Value != null)");
                indented_block(output, |output| {
                    writeln!(
                        output,
                        "callback(ctx, ProcedureCallbackResult<{return_type_str}>.Success(result.Value.Value));"
                    );
                });
                writeln!(output, "else");
                indented_block(output, |output| {
                    writeln!(
                        output,
                        "callback(ctx, ProcedureCallbackResult<{return_type_str}>.Failure(result.Error!));"
                    );
                });
                writeln!(output, "}});");
            });
            writeln!(output);

            // Generate the private wrapper method that handles BSATN
            writeln!(
                output,
                "private void Internal{func_name_pascal_case}({func_params}{delegate_separator}ProcedureCallback<Procedure.{func_name_pascal_case}> callback)"
            );
            indented_block(output, |output| {
                writeln!(
                    output,
                    "conn.InternalCallProcedure(new Procedure.{func_name_pascal_case}Args({func_args}), callback);"
                );
            });
            writeln!(output);
        });

        writeln!(output);

        writeln!(output, "public abstract partial class Procedure");
        indented_block(&mut output, |output| {
            autogen_csharp_proc_return(
                module,
                output,
                procedure.accessor_name.deref().to_case(Case::Pascal).to_string(),
                &procedure.return_type_for_generate,
                &self.namespace,
            );
            autogen_csharp_product_common(
                module,
                output,
                format!("{}Args", procedure.accessor_name.deref().to_case(Case::Pascal)),
                &procedure.params_for_generate,
                "Procedure, IProcedureArgs",
                TypeContext::Client,
                |output| {
                    if !procedure.params_for_generate.elements.is_empty() {
                        writeln!(output);
                    }
                    writeln!(
                        output,
                        "string IProcedureArgs.ProcedureName => \"{}{}\";",
                        self.path, procedure.name
                    );
                },
            );
            writeln!(output);
        });

        OutputFile {
            filename: format!(
                "Procedures/{}.g.cs",
                procedure.accessor_name.deref().to_case(Case::Pascal)
            ),
            code: output.into_inner(),
        }
    }

    fn generate_global_files(&self, module: &ModuleDef, options: &CodegenOptions) -> Vec<OutputFile> {
        let mut output = CsharpAutogen::new(
            &self.namespace,
            &[
                "SpacetimeDB.ClientApi",
                "System.Collections.Generic",
                "System.Runtime.Serialization",
            ],
            true, // print the version in the globals file
        );

        self.function_container(&mut output, module, "RemoteReducers");
        self.function_container(&mut output, module, "RemoteProcedures");

        writeln!(output, "public sealed partial class RemoteTables : RemoteTablesBase");
        indented_block(&mut output, |output| {
            self.child_members(output, module, "RemoteTables");
            writeln!(output, "public RemoteTables(DbConnection conn)");
            indented_block(output, |output| {
                for (_, accessor_name, _) in iter_table_names_and_types(module, options.visibility) {
                    writeln!(
                        output,
                        "AddTable({} = new(conn));",
                        accessor_name.deref().to_case(Case::Pascal)
                    );
                }
                for child in module.submodules().values() {
                    let name = child.mount_accessor_name().unwrap();
                    writeln!(output, "@{name} = new(conn, AddTable);");
                }
            });
        });
        writeln!(output);

        writeln!(output, "{REDUCER_EVENTS}");

        writeln!(output, "public sealed class QueryBuilder");
        indented_block(&mut output, |output| {
            writeln!(output, "public From From {{ get; }} = new();");
            writeln!(output);
            writeln!(output, "internal static string[] AllTablesSqlQueries() => new string[]");
            indented_block(output, |output| {
                for (_, accessor_name, _) in iter_table_names_and_types(module, options.visibility)
                    .filter(|(name, _, _)| !is_parameterized_view(module, name))
                {
                    let method_name = accessor_name.deref().to_case(Case::Pascal);
                    writeln!(output, "new QueryBuilder().From.{method_name}().ToSql(),");
                }
                let mut child_tables = module.all_tables_with_prefix();
                child_tables.sort_by(|(a_path, _, a), (b_path, _, b)| {
                    (a_path, &a.accessor_name).cmp(&(b_path, &b.accessor_name))
                });
                for (_, owner, table) in child_tables.into_iter().filter(|(path, _, table)| {
                    !path.is_empty() && table.table_access == spacetimedb_lib::db::raw_def::v9::TableAccess::Public
                }) {
                    writeln!(
                        output,
                        "new QueryBuilder().From.{}{}().ToSql(),",
                        member_path(owner.accessor_path()),
                        table.accessor_name.deref().to_case(Case::Pascal)
                    );
                }
                for (_, owner, view) in module
                    .all_views_with_prefix()
                    .into_iter()
                    .filter(|(path, _, view)| !path.is_empty() && view.params.elements.is_empty())
                {
                    writeln!(
                        output,
                        "new QueryBuilder().From.{}{}().ToSql(),",
                        member_path(owner.accessor_path()),
                        view.accessor_name.deref().to_case(Case::Pascal)
                    );
                }
            });
            writeln!(output, ";");
        });
        writeln!(output);

        self.from(&mut output, module, options);

        writeln!(output, "public sealed class TypedSubscriptionBuilder");
        indented_block(&mut output, |output| {
            writeln!(output, "private readonly IDbConnection conn;");
            writeln!(output, "private Action<SubscriptionEventContext>? Applied;");
            writeln!(output, "private Action<ErrorContext, Exception>? Error;");
            writeln!(output, "private readonly List<string> querySqls = new();");
            writeln!(output);

            writeln!(
                output,
                "internal TypedSubscriptionBuilder(IDbConnection conn, Action<SubscriptionEventContext>? applied, Action<ErrorContext, Exception>? error)"
            );
            indented_block(output, |output| {
                writeln!(output, "this.conn = conn;");
                writeln!(output, "Applied = applied;");
                writeln!(output, "Error = error;");
            });
            writeln!(output);

            writeln!(
                output,
                "public TypedSubscriptionBuilder OnApplied(Action<SubscriptionEventContext> callback)"
            );
            indented_block(output, |output| {
                writeln!(output, "Applied += callback;");
                writeln!(output, "return this;");
            });
            writeln!(output);

            writeln!(
                output,
                "public TypedSubscriptionBuilder OnError(Action<ErrorContext, Exception> callback)"
            );
            indented_block(output, |output| {
                writeln!(output, "Error += callback;");
                writeln!(output, "return this;");
            });
            writeln!(output);

            writeln!(output, "public TypedSubscriptionBuilder AddQuery<TRow>(Func<QueryBuilder, global::SpacetimeDB.IQuery<TRow>> build)");
            indented_block(output, |output| {
                writeln!(output, "var qb = new QueryBuilder();");
                writeln!(output, "querySqls.Add(build(qb).ToSql());");
                writeln!(output, "return this;");
            });
            writeln!(output);

            writeln!(
                output,
                "public SubscriptionHandle Subscribe() => new(conn, Applied, Error, querySqls.ToArray());"
            );
        });
        writeln!(output);

        writeln!(output, "public abstract partial class Reducer");
        indented_block(&mut output, |output| {
            // Prevent instantiation of this class from outside.
            let visibility = if module.submodules().is_empty() {
                "private"
            } else {
                "private protected"
            };
            writeln!(output, "{visibility} Reducer() {{ }}");
        });
        writeln!(output);

        writeln!(output, "public abstract partial class Procedure");
        indented_block(&mut output, |output| {
            // Prevent instantiation of this class from outside.
            writeln!(output, "private Procedure() {{ }}");
        });
        writeln!(output);

        writeln!(
            output,
            "public sealed class DbConnection : DbConnectionBase<DbConnection, RemoteTables, Reducer>"
        );
        indented_block(&mut output, |output: &mut CodeIndenter<String>| {
            writeln!(output, "public override RemoteTables Db {{ get; }}");
            writeln!(output, "public readonly RemoteReducers Reducers;");
            writeln!(output, "public readonly RemoteProcedures Procedures;");
            writeln!(output);

            writeln!(output, "public DbConnection()");
            indented_block(output, |output| {
                writeln!(output, "Db = new(this);");
                writeln!(output, "Reducers = new(this);");
                writeln!(output, "Procedures = new(this);");
            });
            writeln!(output);

            writeln!(
                output,
                "protected override IEventContext ToEventContext(Event<Reducer> Event) =>"
            );
            writeln!(output, "new EventContext(this, Event);");
            writeln!(output);

            writeln!(
                output,
                "protected override IReducerEventContext ToReducerEventContext(ReducerEvent<Reducer> reducerEvent) =>"
            );
            writeln!(output, "new ReducerEventContext(this, reducerEvent);");
            writeln!(output);

            writeln!(
                output,
                "protected override ISubscriptionEventContext MakeSubscriptionEventContext() =>"
            );
            writeln!(output, "new SubscriptionEventContext(this);");
            writeln!(output);

            writeln!(
                output,
                "protected override IErrorContext ToErrorContext(Exception exception) =>"
            );
            writeln!(output, "new ErrorContext(this, exception);");
            writeln!(output);

            writeln!(
                output,
                "protected override IProcedureEventContext ToProcedureEventContext(ProcedureEvent procedureEvent) =>"
            );
            writeln!(output, "new ProcedureEventContext(this, procedureEvent);");
            writeln!(output);

            writeln!(
                output,
                "protected override bool Dispatch(IReducerEventContext context, Reducer reducer)"
            );
            indented_block(output, |output| {
                writeln!(output, "var eventContext = (ReducerEventContext)context;");
                writeln!(output, "return reducer switch {{");
                {
                    indent_scope!(output);
                    for reducer_name in
                        iter_reducers(module, options.visibility).map(|r| r.accessor_name.deref().to_case(Case::Pascal))
                    {
                        writeln!(
                            output,
                            "Reducer.{reducer_name} args => Reducers.Invoke{reducer_name}(eventContext, args),"
                        );
                    }
                    for (_, owner, reducer) in module
                        .all_reducers_with_prefix()
                        .into_iter()
                        .filter(|(path, _, reducer)| !path.is_empty() && !reducer.visibility.is_private())
                    {
                        let namespace = clr_namespace(self.root_namespace, owner.accessor_path());
                        let member = member_path(owner.accessor_path());
                        let name = reducer.accessor_name.deref().to_case(Case::Pascal);
                        writeln!(output, "global::{namespace}.Reducer.{name} args => Reducers.{member}Invoke{name}(eventContext, args),");
                    }
                    writeln!(
                        output,
                        r#"_ => throw new ArgumentOutOfRangeException("Reducer", $"Unknown reducer {{reducer}}")"#
                    );
                }
                writeln!(output, "}};");
            });
            writeln!(output);

            writeln!(output, "public SubscriptionBuilder SubscriptionBuilder() => new(this);");
            writeln!(
                output,
                "public event Action<ReducerEventContext, Exception> OnUnhandledReducerError"
            );
            indented_block(output, |output| {
                writeln!(output, "add => Reducers.InternalOnUnhandledReducerError += value;");
                writeln!(output, "remove => Reducers.InternalOnUnhandledReducerError -= value;");
            });
        });

        vec![OutputFile {
            filename: "SpacetimeDBClient.g.cs".to_owned(),
            code: output.into_inner(),
        }]
    }
}

/// Where a generated type is used, which decides how `ty_fmt_in` names types.
#[derive(Clone, Copy)]
enum TypeContext<'a> {
    /// Client bindings, which import `SpacetimeDB`.
    Client,
    /// Receiver bindings in `namespace`, where `Identity` is the dependency's own wrapper.
    Receiver { namespace: &'a str },
}

fn ty_fmt<'a>(module: &'a ModuleDef, ty: &'a AlgebraicTypeUse) -> impl fmt::Display + 'a {
    ty_fmt_in(module, ty, TypeContext::Client)
}

fn ty_fmt_in<'a>(module: &'a ModuleDef, ty: &'a AlgebraicTypeUse, ctx: TypeContext<'a>) -> impl fmt::Display + 'a {
    fmt_fn(move |f| {
        // `stdb` prefixes `SpacetimeDB.*` builtins; `big` prefixes the 128- and 256-bit integers.
        let (stdb, system, big) = match ctx {
            TypeContext::Client => ("SpacetimeDB.", "System.", ""),
            TypeContext::Receiver { .. } => ("global::SpacetimeDB.", "global::System.", "global::SpacetimeDB."),
        };
        match ty {
            AlgebraicTypeUse::Identity => match ctx {
                TypeContext::Client => write!(f, "{stdb}Identity"),
                TypeContext::Receiver { namespace } => write!(f, "global::{namespace}.Identity"),
            },
            AlgebraicTypeUse::ConnectionId => write!(f, "{stdb}ConnectionId"),
            AlgebraicTypeUse::ScheduleAt => write!(f, "{stdb}ScheduleAt"),
            AlgebraicTypeUse::Timestamp => write!(f, "{stdb}Timestamp"),
            AlgebraicTypeUse::TimeDuration => write!(f, "{stdb}TimeDuration"),
            AlgebraicTypeUse::Uuid => write!(f, "{stdb}Uuid"),
            AlgebraicTypeUse::FileRef => write!(f, "{}", ty_fmt_in(module, &crate::util::FILE_REF_REPR, ctx)),
            AlgebraicTypeUse::FileId => write!(f, "{}", ty_fmt_in(module, &crate::util::FILE_ID_REPR, ctx)),
            AlgebraicTypeUse::Unit => write!(f, "{stdb}Unit"),
            AlgebraicTypeUse::Option(inner_ty) => write!(f, "{}?", ty_fmt_in(module, inner_ty, ctx)),
            AlgebraicTypeUse::Result { ok_ty, err_ty } => write!(
                f,
                "{stdb}Result<{}, {}>",
                ty_fmt_in(module, ok_ty, ctx),
                ty_fmt_in(module, err_ty, ctx)
            ),
            AlgebraicTypeUse::Array(elem_ty) => write!(
                f,
                "{system}Collections.Generic.List<{}>",
                ty_fmt_in(module, elem_ty, ctx)
            ),
            AlgebraicTypeUse::String => f.write_str("string"),
            AlgebraicTypeUse::Ref(r) => match ctx {
                TypeContext::Client => f.write_str(&type_ref_name(module, *r)),
                TypeContext::Receiver { namespace } => {
                    write!(f, "global::{namespace}.{}", receiver_type_name(module, *r, namespace))
                }
            },
            AlgebraicTypeUse::Primitive(prim) => match prim {
                PrimitiveType::Bool => f.write_str("bool"),
                PrimitiveType::I8 => f.write_str("sbyte"),
                PrimitiveType::U8 => f.write_str("byte"),
                PrimitiveType::I16 => f.write_str("short"),
                PrimitiveType::U16 => f.write_str("ushort"),
                PrimitiveType::I32 => f.write_str("int"),
                PrimitiveType::U32 => f.write_str("uint"),
                PrimitiveType::I64 => f.write_str("long"),
                PrimitiveType::U64 => f.write_str("ulong"),
                PrimitiveType::I128 => write!(f, "{big}I128"),
                PrimitiveType::U128 => write!(f, "{big}U128"),
                PrimitiveType::I256 => write!(f, "{big}I256"),
                PrimitiveType::U256 => write!(f, "{big}U256"),
                PrimitiveType::F32 => f.write_str("float"),
                PrimitiveType::F64 => f.write_str("double"),
            },
            AlgebraicTypeUse::Never => unimplemented!(),
        }
    })
}

/// The C# type of a field of a Burst-compatible struct (see [`burst_types`]): strings and lists are
/// Unity native collections, which the BSATN source generator serializes with the Unity build of the SDK.
fn native_ty_fmt(module: &ModuleDef, ty: &AlgebraicTypeUse) -> String {
    match ty {
        AlgebraicTypeUse::String => "global::Unity.Collections.LowLevel.Unsafe.UnsafeText".to_owned(),
        AlgebraicTypeUse::Array(elem_ty) => format!(
            "global::Unity.Collections.LowLevel.Unsafe.UnsafeList<{}>",
            native_ty_fmt(module, elem_ty)
        ),
        AlgebraicTypeUse::Option(inner_ty) => format!("{}?", native_ty_fmt(module, inner_ty)),
        _ => ty_fmt(module, ty).to_string(),
    }
}

/// The product types that `--burst` writes as Burst-compatible structs: unmanaged structs that store
/// strings and lists as Unity native collections, so that Burst jobs can read them.
///
/// A type qualifies if table rows use it (it's a row type, or nested in one), and every field has an
/// unmanaged form. It must also not be used by any type that doesn't qualify: that type would hold
/// native memory that nothing frees. Types used only by reducers and procedures stay managed.
fn burst_types(module: &ModuleDef) -> BTreeSet<AlgebraicTypeRef> {
    let typespace = module.typespace_for_generate();

    // Start from every product type that table rows use.
    let mut burst = BTreeSet::new();
    let mut stack: Vec<_> = iter_table_names_and_types(module, CodegenVisibility::IncludePrivate)
        .map(|(_, _, row)| row)
        .collect();
    while let Some(r) = stack.pop() {
        if let AlgebraicTypeDef::Product(product) = &typespace[r]
            && burst.insert(r)
        {
            for ty in product.element_types() {
                ty.for_each_ref(|r| stack.push(r));
            }
        }
    }

    // Drop the types that don't qualify, until no more do: dropping one can disqualify others.
    loop {
        let mut dropped = BTreeSet::new();
        for (r, def) in typespace.defs() {
            let field_types: Vec<_> = match def {
                AlgebraicTypeDef::Product(product) => product.element_types().collect(),
                AlgebraicTypeDef::Sum(sum) => sum.variant_types().collect(),
                AlgebraicTypeDef::PlainEnum(_) => continue,
            };
            if burst.contains(r) {
                if def.is_recursive() || !field_types.iter().all(|ty| has_native_form(typespace, ty, &burst)) {
                    dropped.insert(*r);
                }
            } else {
                for ty in field_types {
                    ty.for_each_ref(|used| {
                        if burst.contains(&used) {
                            dropped.insert(used);
                        }
                    });
                }
            }
        }
        if dropped.is_empty() {
            return burst;
        }
        burst.retain(|r| !dropped.contains(r));
    }
}

/// Whether a field of type `ty` can be stored unmanaged, given the Burst-compatible structs in `burst`.
fn has_native_form(
    typespace: &TypespaceForGenerate,
    ty: &AlgebraicTypeUse,
    burst: &BTreeSet<AlgebraicTypeRef>,
) -> bool {
    match ty {
        // `T?` can't be the element of a native collection (Unity's `unmanaged` constraint excludes `Nullable<T>`).
        AlgebraicTypeUse::Array(inner) | AlgebraicTypeUse::Option(inner) => {
            !matches!(**inner, AlgebraicTypeUse::Option(_)) && has_native_form(typespace, inner, burst)
        }
        AlgebraicTypeUse::Ref(r) => match &typespace[*r] {
            AlgebraicTypeDef::Product(_) => burst.contains(r),
            AlgebraicTypeDef::PlainEnum(_) => true,
            // Tagged enums are records (classes).
            AlgebraicTypeDef::Sum(_) => false,
        },
        AlgebraicTypeUse::ScheduleAt | AlgebraicTypeUse::Result { .. } | AlgebraicTypeUse::Never => false,
        AlgebraicTypeUse::Primitive(_)
        | AlgebraicTypeUse::String
        | AlgebraicTypeUse::Unit
        | AlgebraicTypeUse::Identity
        | AlgebraicTypeUse::ConnectionId
        | AlgebraicTypeUse::Timestamp
        | AlgebraicTypeUse::TimeDuration
        | AlgebraicTypeUse::Uuid
        | AlgebraicTypeUse::FileRef
        | AlgebraicTypeUse::FileId => true,
    }
}

/// Like `ty_fmt`, but prefixes type references with the provided namespace.
fn ty_fmt_with_ns<'a>(module: &'a ModuleDef, ty: &'a AlgebraicTypeUse, namespace: &'a str) -> impl fmt::Display + 'a {
    fmt_fn(move |f| match ty {
        AlgebraicTypeUse::Identity => f.write_str("SpacetimeDB.Identity"),
        AlgebraicTypeUse::ConnectionId => f.write_str("SpacetimeDB.ConnectionId"),
        AlgebraicTypeUse::ScheduleAt => f.write_str("SpacetimeDB.ScheduleAt"),
        AlgebraicTypeUse::Timestamp => f.write_str("SpacetimeDB.Timestamp"),
        AlgebraicTypeUse::TimeDuration => f.write_str("SpacetimeDB.TimeDuration"),
        AlgebraicTypeUse::Uuid => f.write_str("SpacetimeDB.Uuid"),
        AlgebraicTypeUse::FileRef => write!(f, "{}", ty_fmt_with_ns(module, &crate::util::FILE_REF_REPR, namespace)),
        AlgebraicTypeUse::FileId => write!(f, "{}", ty_fmt_with_ns(module, &crate::util::FILE_ID_REPR, namespace)),
        AlgebraicTypeUse::Unit => f.write_str("SpacetimeDB.Unit"),
        AlgebraicTypeUse::Option(inner_ty) => write!(f, "{}?", ty_fmt_with_ns(module, inner_ty, namespace)),
        AlgebraicTypeUse::Result { ok_ty, err_ty } => write!(
            f,
            "SpacetimeDB.Result<{}, {}>",
            ty_fmt_with_ns(module, ok_ty, namespace),
            ty_fmt_with_ns(module, err_ty, namespace)
        ),
        AlgebraicTypeUse::Array(elem_ty) => write!(
            f,
            "System.Collections.Generic.List<{}>",
            ty_fmt_with_ns(module, elem_ty, namespace)
        ),
        AlgebraicTypeUse::String => f.write_str("string"),
        AlgebraicTypeUse::Ref(r) => write!(f, "{}.{}", namespace, type_ref_name(module, *r)),
        AlgebraicTypeUse::Primitive(prim) => f.write_str(match prim {
            PrimitiveType::Bool => "bool",
            PrimitiveType::I8 => "sbyte",
            PrimitiveType::U8 => "byte",
            PrimitiveType::I16 => "short",
            PrimitiveType::U16 => "ushort",
            PrimitiveType::I32 => "int",
            PrimitiveType::U32 => "uint",
            PrimitiveType::I64 => "long",
            PrimitiveType::U64 => "ulong",
            PrimitiveType::I128 => "I128",
            PrimitiveType::U128 => "U128",
            PrimitiveType::I256 => "I256",
            PrimitiveType::U256 => "U256",
            PrimitiveType::F32 => "float",
            PrimitiveType::F64 => "double",
        }),
        AlgebraicTypeUse::Never => unimplemented!(),
    })
}

fn default_init(ctx: &TypespaceForGenerate, ty: &AlgebraicTypeUse) -> Option<&'static str> {
    match ty {
        // Options (`T?`) have a default value of null which is fine for us.
        AlgebraicTypeUse::Option(_) => None,
        AlgebraicTypeUse::Ref(r) => match &ctx[*r] {
            // TODO: generate some proper default here (what would it be for tagged enums?).
            AlgebraicTypeDef::Sum(_) => Some("null!"),
            // Simple enums have their own default (variant with value of zero).
            AlgebraicTypeDef::PlainEnum(_) => None,
            AlgebraicTypeDef::Product(_) => Some("new()"),
        },
        // See Sum(_) handling above.
        AlgebraicTypeUse::ScheduleAt => Some("null!"),
        AlgebraicTypeUse::Array(_) => Some("new()"),
        // Strings must have explicit default value of "".
        AlgebraicTypeUse::String => Some(r#""""#),
        // Primitives are initialized to zero automatically.
        AlgebraicTypeUse::Primitive(_) => None,
        // Result<,> must be explicitly initialized.
        AlgebraicTypeUse::Result { .. } => Some("default!"),
        // these are structs, they are initialized to zero-filled automatically
        AlgebraicTypeUse::Unit
        | AlgebraicTypeUse::Identity
        | AlgebraicTypeUse::ConnectionId
        | AlgebraicTypeUse::Timestamp
        | AlgebraicTypeUse::TimeDuration
        | AlgebraicTypeUse::Uuid
        | AlgebraicTypeUse::FileRef
        | AlgebraicTypeUse::FileId => None,
        AlgebraicTypeUse::Never => unimplemented!("never types are not yet supported in C# output"),
    }
}

struct CsharpAutogen {
    output: CodeIndenter<String>,
}

impl Deref for CsharpAutogen {
    type Target = CodeIndenter<String>;

    fn deref(&self) -> &Self::Target {
        &self.output
    }
}

impl std::ops::DerefMut for CsharpAutogen {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.output
    }
}

impl CsharpAutogen {
    pub fn new(namespace: &str, extra_usings: &[&str], include_version: bool) -> Self {
        let mut output = CodeIndenter::new(String::new(), INDENT);

        print_auto_generated_file_comment(&mut output);
        if include_version {
            print_auto_generated_version_comment(&mut output);
        }

        writeln!(output, "#nullable enable");
        writeln!(output);

        writeln!(output, "using System;");
        // Don't emit `using SpacetimeDB;` if we are going to be nested in the SpacetimeDB namespace.
        if namespace
            .split('.')
            .next()
            .expect("split always returns at least one string")
            != "SpacetimeDB"
        {
            writeln!(output, "using SpacetimeDB;");
        }
        for extra_using in extra_usings {
            writeln!(output, "using {extra_using};");
        }
        writeln!(output);

        writeln!(output, "namespace {namespace}");
        writeln!(output, "{{");
        output.indent(1);

        Self { output }
    }

    pub fn new_receiver(namespace: &str) -> Self {
        let mut output = CodeIndenter::new(String::new(), INDENT);

        print_auto_generated_file_comment(&mut output);
        writeln!(output, "#nullable enable");
        writeln!(output);
        writeln!(output, "namespace {namespace}");
        writeln!(output, "{{");
        output.indent(1);

        Self { output }
    }

    pub fn into_inner(mut self) -> String {
        self.dedent(1);
        writeln!(self, "}}");

        self.output.into_inner()
    }
}

fn autogen_csharp_sum(module: &ModuleDef, sum_type_name: String, sum_type: &SumTypeDef, namespace: &str) -> String {
    let mut output = CsharpAutogen::new(namespace, &[], false);

    writeln!(output, "[SpacetimeDB.Type]");
    write_sum(module, &mut output, &sum_type_name, sum_type, TypeContext::Client);

    output.into_inner()
}

/// Writes a sum type's declaration, without its `[Type]` attribute.
fn write_sum(
    module: &ModuleDef,
    output: &mut CodeIndenter<String>,
    sum_type_name: &str,
    sum_type: &SumTypeDef,
    ctx: TypeContext,
) {
    let stdb = match ctx {
        TypeContext::Client => "SpacetimeDB.",
        TypeContext::Receiver { .. } => "global::SpacetimeDB.",
    };
    write!(output, "public partial record {sum_type_name} : {stdb}TaggedEnum<(");
    {
        indent_scope!(output);
        for (i, (variant_name, variant_ty)) in sum_type.variants.iter().enumerate() {
            if i != 0 {
                write!(output, ",");
            }
            writeln!(output);
            let variant_name = variant_name.deref().to_case(Case::Pascal);
            write!(output, "{} {variant_name}", ty_fmt_in(module, variant_ty, ctx));
        }
        // If we have fewer than 2 variants, we need to add some dummy variants to make the tuple work.
        match sum_type.variants.len() {
            0 => {
                writeln!(output);
                writeln!(output, "{stdb}Unit _Reserved1,");
                write!(output, "{stdb}Unit _Reserved2");
            }
            1 => {
                writeln!(output, ",");
                write!(output, "{stdb}Unit _Reserved");
            }
            _ => {}
        }
    }
    writeln!(output);
    writeln!(output, ")>;");
}

fn autogen_csharp_plain_enum(enum_type_name: String, enum_type: &PlainEnumTypeDef, namespace: &str) -> String {
    let mut output = CsharpAutogen::new(namespace, &[], false);

    writeln!(output, "[SpacetimeDB.Type]");
    write_plain_enum(&mut output, &enum_type_name, enum_type);

    output.into_inner()
}

/// Writes a plain enum's declaration, without its `[Type]` attribute.
fn write_plain_enum(output: &mut CodeIndenter<String>, enum_type_name: &str, enum_type: &PlainEnumTypeDef) {
    writeln!(output, "public enum {enum_type_name}");
    indented_block(output, |output| {
        for variant in &*enum_type.variants {
            let variant = variant.deref().to_case(Case::Pascal);
            writeln!(output, "{variant},");
        }
    });
}

fn autogen_csharp_tuple(
    module: &ModuleDef,
    name: String,
    tuple: &ProductTypeDef,
    namespace: &str,
    classes_only: bool,
    burst: bool,
) -> String {
    let mut output = CsharpAutogen::new(
        namespace,
        &["System.Collections.Generic", "System.Runtime.Serialization"],
        false,
    );

    if burst {
        // Unity-only, so there's no class version.
        write_csharp_product(
            module,
            &mut output,
            name,
            tuple,
            "",
            TypeContext::Client,
            ProductKind::Burst,
            |_| {},
        );
    } else if classes_only {
        autogen_csharp_product_common(module, &mut output, name, tuple, "", TypeContext::Client, |_| {});
    } else if tuple.recursive {
        writeln!(output, "#if SPACETIME_STRUCT_{name}");
        writeln!(
            output,
            "#error {name} refers to itself, directly or through other types, so it can't be a struct. Remove SPACETIME_STRUCT_{name}."
        );
        writeln!(output, "#endif");
        write_csharp_product(
            module,
            &mut output,
            name,
            tuple,
            "",
            TypeContext::Client,
            ProductKind::Class,
            |_| {},
        );
    } else {
        writeln!(
            output,
            "#if (SPACETIME_STRUCT_TYPES || SPACETIME_STRUCT_{name}) && !SPACETIME_CLASS_{name}"
        );
        write_csharp_product(
            module,
            &mut output,
            name.clone(),
            tuple,
            "",
            TypeContext::Client,
            ProductKind::Struct,
            |_| {},
        );
        writeln!(output, "#else");
        write_csharp_product(
            module,
            &mut output,
            name,
            tuple,
            "",
            TypeContext::Client,
            ProductKind::Class,
            |_| {},
        );
        writeln!(output, "#endif");
    }

    output.into_inner()
}

/// Whether a product type is written as a C# class or struct.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ProductKind {
    Class,
    Struct,
    /// A Burst-compatible struct (see [`burst_types`]). The BSATN source generator writes its `Dispose`.
    Burst,
}

/// Writes a product type's declaration as a class. In client bindings it includes the `[Type]` attribute
/// and data contract; in receiver bindings the caller writes the `[Type]` attribute.
fn autogen_csharp_product_common(
    module: &ModuleDef,
    output: &mut CodeIndenter<String>,
    name: String,
    product_type: &ProductTypeDef,
    base: &str,
    ctx: TypeContext,
    extra_body: impl FnOnce(&mut CodeIndenter<String>),
) {
    write_csharp_product(
        module,
        output,
        name,
        product_type,
        base,
        ctx,
        ProductKind::Class,
        extra_body,
    );
}

/// Writes a product type's declaration as `kind`. See [`autogen_csharp_product_common`].
///
/// A struct can't have a base type, and gets no parameterless constructor: C# 9, which Unity uses,
/// doesn't allow declaring one on a struct. Its `default` therefore leaves `string` and `List` fields null.
#[allow(clippy::too_many_arguments)]
fn write_csharp_product(
    module: &ModuleDef,
    output: &mut CodeIndenter<String>,
    name: String,
    product_type: &ProductTypeDef,
    base: &str,
    ctx: TypeContext,
    kind: ProductKind,
    extra_body: impl FnOnce(&mut CodeIndenter<String>),
) {
    let client = matches!(ctx, TypeContext::Client);
    if client {
        writeln!(output, "[SpacetimeDB.Type]");
        writeln!(output, "[DataContract]");
    }
    match kind {
        ProductKind::Class => write!(output, "public sealed partial class {name}"),
        ProductKind::Struct => {
            assert!(base.is_empty(), "a struct can't have a base type");
            write!(output, "public partial struct {name}")
        }
        ProductKind::Burst => {
            assert!(base.is_empty(), "a struct can't have a base type");
            write!(output, "public partial struct {name} : global::SpacetimeDB.INativeRow")
        }
    }
    if !base.is_empty() {
        write!(output, " : {base}");
    }
    writeln!(output);
    indented_block(output, |output| {
        let fields = product_type
            .into_iter()
            .map(|(orig_name, ty)| {
                if client {
                    writeln!(output, "[DataMember(Name = \"{orig_name}\")]");
                }

                let field_name = orig_name.deref().to_case(Case::Pascal);
                let ty = match kind {
                    ProductKind::Burst => native_ty_fmt(module, ty),
                    ProductKind::Class | ProductKind::Struct => ty_fmt_in(module, ty, ctx).to_string(),
                };

                writeln!(output, "public {ty} {field_name};");

                (field_name, ty)
            })
            .collect::<Vec<_>>();

        // If we don't have any fields, the default constructor is fine, otherwise we need to generate our own.
        if !fields.is_empty() {
            writeln!(output);

            // Generate fully-parameterized constructor.
            write!(output, "public {name}(");
            if fields.len() > 1 {
                writeln!(output);
            }
            {
                indent_scope!(output);
                for (i, (field_name, ty)) in fields.iter().enumerate() {
                    if i != 0 {
                        writeln!(output, ",");
                    }
                    write!(output, "{ty} {field_name}");
                }
            }
            if fields.len() > 1 {
                writeln!(output);
            }
            writeln!(output, ")");
            indented_block(output, |output| {
                for (field_name, _ty) in fields.iter() {
                    writeln!(output, "this.{field_name} = {field_name};");
                }
            });

            if kind == ProductKind::Class {
                writeln!(output);

                // Generate default constructor.
                writeln!(output, "public {name}()");
                indented_block(output, |output| {
                    for ((field_name, _ty), (_field, field_ty)) in fields.iter().zip(product_type) {
                        if let Some(default) = default_init(module.typespace_for_generate(), field_ty) {
                            writeln!(output, "this.{field_name} = {default};");
                        }
                    }
                });
            }
        }

        extra_body(output);
    });
}

fn autogen_csharp_proc_return(
    module: &ModuleDef,
    output: &mut CodeIndenter<String>,
    name: String,
    return_type: &AlgebraicTypeUse,
    namespace: &str,
) {
    writeln!(output, "[SpacetimeDB.Type]");
    writeln!(output, "[DataContract]");
    write!(output, "public sealed partial class {name}");
    writeln!(output);
    indented_block(output, |output| {
        // Generate the single field for the return value
        writeln!(output, "[DataMember(Name = \"Value\")]");
        let field_name = "Value".to_string();
        let ty = ty_fmt_with_ns(module, return_type, namespace).to_string();
        writeln!(output, "public {ty} {field_name};");

        writeln!(output);

        // Generate fully-parameterized constructor.
        writeln!(output, "public {name}({ty} {field_name})");
        indented_block(output, |output| {
            writeln!(output, "this.{field_name} = {field_name};");
        });
        writeln!(output);

        // Generate default constructor.
        writeln!(output, "public {name}()");
        indented_block(output, |output| {
            if let Some(default) = default_init(module.typespace_for_generate(), return_type) {
                writeln!(output, "this.{field_name} = {default};");
            }
        });
    });
}

/// Writes a unique index's `Find`, which returns the matching row or `null`.
///
/// It is generated per index rather than inherited from `UniqueIndexBase`: there, `Row` is a type
/// parameter without a `class` constraint, so `Row?` can't mean `Nullable<Row>` for struct rows.
/// Here `{row_type}?` is a nullable reference for a class row and `Nullable<T>` for a struct row.
fn emit_unique_index_find(output: &mut CodeIndenter<String>, row_type: &str, key_type: &str) {
    writeln!(
        output,
        "public {row_type}? Find({key_type} value) => TryFind(value, out var row) ? row : null;"
    );
}

fn indented_block<R>(output: &mut CodeIndenter<String>, f: impl FnOnce(&mut CodeIndenter<String>) -> R) -> R {
    writeln!(output, "{{");
    let res = f(&mut output.indented(1));
    writeln!(output, "}}");
    res
}

/// Builds C# function parameter and argument lists from an iterator of parameter names and types.
fn build_func_params_and_args<'a, I>(module: &ModuleDef, params_iter: I, namespace: &str) -> (String, String)
where
    I: Iterator<Item = &'a (Identifier, AlgebraicTypeUse)>,
{
    let mut func_params = String::new();
    let mut func_args = String::new();

    for (arg_i, (arg_name, arg_ty)) in params_iter.enumerate() {
        if arg_i != 0 {
            func_params.push_str(", ");
            func_args.push_str(", ");
        }

        let arg_type_str = ty_fmt_with_ns(module, arg_ty, namespace);
        let arg_name = arg_name.deref().to_case(Case::Camel);

        write!(func_params, "{arg_type_str} {arg_name}").unwrap();
        write!(func_args, "{arg_name}").unwrap();
    }

    (func_params, func_args)
}
