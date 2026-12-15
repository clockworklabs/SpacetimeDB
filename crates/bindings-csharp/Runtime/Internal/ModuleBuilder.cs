namespace SpacetimeDB.Internal;

using System;
using System.Buffers.Binary;
using System.Collections.Generic;
using System.Linq;
using SpacetimeDB.BSATN;

/// <summary>
/// Mutable schema registration state. Use a fresh builder for each independent registration;
/// builders and the mutable definitions they produce must not be shared between fixtures.
/// </summary>
public sealed class ModuleBuilder
{
    private Module.TypeRegistrar TypeRegistrar { get; }

    public ModuleBuilder() => TypeRegistrar = new Module.TypeRegistrar(this);

    private static class ReducerCache<R>
        where R : IReducer, new()
    {
        public static readonly R Instance = new();
    }

    private static class ProcedureCache<P>
        where P : IProcedure, new()
    {
        public static readonly P Instance = new();
    }

    private static class HttpHandlerCache<H>
        where H : IHttpHandler, new()
    {
        public static readonly H Instance = new();
    }

    private static class ViewDispatcherCache<TDispatcher>
        where TDispatcher : IView, new()
    {
        public static readonly TDispatcher Instance = new();
    }

    private static class AnonymousViewDispatcherCache<TDispatcher>
        where TDispatcher : IAnonymousView, new()
    {
        public static readonly TDispatcher Instance = new();
    }

    private readonly Typespace typespace = new();
    private readonly List<RawSubmoduleV10> submoduleDefs = [];
    private readonly List<RawMigrationDefV10> migrationDefs = [];
    private readonly List<RawTypeDefV10> typeDefs = [];
    private readonly List<RawTableDefV10> tableDefs = [];
    private readonly List<RawTableCachePolicyV10> tableCachePolicyDefs = [];
    private readonly List<RawScheduleDefV10> scheduleDefs = [];
    private readonly List<RawOutboxDefV10> outboxDefs = [];
    private readonly List<RawReducerDefV10> reducerDefs = [];
    private readonly List<RawLifeCycleReducerDefV10> lifecycleReducerDefs = [];
    private readonly List<RawProcedureDefV10> procedureDefs = [];
    private readonly List<RawHttpHandlerDefV10> httpHandlerDefs = [];
    private readonly List<RawHttpRouteDefV10> httpRouteDefs = [];
    private readonly List<RawViewDefV10> viewDefs = [];
    private readonly List<RawViewPrimaryKeyDefV10> viewPrimaryKeyDefs = [];
    private readonly List<RawEnvironmentDeclarationV10> environment = [];
    private readonly List<RawRowLevelSecurityDefV9> rowLevelSecurityDefs = [];
    private readonly Dictionary<string, List<RawColumnDefaultValueV10>> defaultValuesByTable =
        new(StringComparer.Ordinal);

    private SpacetimeDB.CaseConversionPolicy? caseConversionPolicy = null;
    private readonly List<ExplicitNameEntry> explicitNames = [];

    // Note: this intends to generate a valid identifier, but it's not guaranteed to be unique as it's not proper mangling.
    // Fix it up to a different mangling scheme if it causes problems.
    private static string GetFriendlyName(Type type) =>
        type.IsGenericType
            ? $"{type.Name[..type.Name.IndexOf('`')]}_{string.Join("_", type.GetGenericArguments().Select(GetFriendlyName))}"
            : type.Name;

    // Like Rust's `sats_name_to_scoped_name_v10`: split on "::" and "."; the last segment is the name.
    private static RawScopedTypeNameV10 MakeScopedTypeName(Type type, string? sourceName)
    {
        if (sourceName is null)
        {
            return new([], GetFriendlyName(type));
        }
        var scope = sourceName.Replace("::", ".").Split('.').ToList();
        var name = scope[^1];
        scope.RemoveAt(scope.Count - 1);
        return new(scope, name);
    }

    internal void RegisterSubmodule(RawSubmoduleV10 submodule) => submoduleDefs.Add(submodule);

    public void RegisterSubmodule(string accessor, string? name, ModuleBuilder child)
    {
        RegisterSubmodule(new RawSubmoduleV10(accessor, child.BuildModuleDefinition()));
        if (name is not null)
        {
            explicitNames.Add(new ExplicitNameEntry.Namespace(new NameMapping(accessor, name)));
        }
    }

    public void RegisterMigration(
        ReadOnlySpan<byte> schemaHash,
        Action<MigrationBuilder> describeDropped
    )
    {
        if (schemaHash.Length != 32)
        {
            throw new ArgumentException(
                $"A schema hash is 32 bytes, got {schemaHash.Length}",
                nameof(schemaHash)
            );
        }

        var hash = new SpacetimeDB.U256(
            upper: new SpacetimeDB.U128(
                upper: BinaryPrimitives.ReadUInt64LittleEndian(schemaHash[24..32]),
                lower: BinaryPrimitives.ReadUInt64LittleEndian(schemaHash[16..24])
            ),
            lower: new SpacetimeDB.U128(
                upper: BinaryPrimitives.ReadUInt64LittleEndian(schemaHash[8..16]),
                lower: BinaryPrimitives.ReadUInt64LittleEndian(schemaHash[0..8])
            )
        );
        var name = "migration_" + Convert.ToHexString(schemaHash).ToLowerInvariant();

        if (migrationDefs.Any(migration => migration.SchemaHash == hash))
        {
            throw new ArgumentException($"`{name}` is already registered", nameof(schemaHash));
        }

        var dropped = new MigrationBuilder();
        describeDropped(dropped);
        migrationDefs.Add(new RawMigrationDefV10(hash, name, dropped.Build()));
    }

    // Receives types to store the reference in the dictionary so that we can resolve it later and to avoid infinite recursion inside `makeType`.
    internal AlgebraicType.Ref RegisterType<T>(
        Dictionary<Type, AlgebraicType.Ref> types,
        Func<AlgebraicType.Ref, AlgebraicType> makeType,
        string? sourceName
    )
    {
        var typeList = typespace.Types;
        var typeRef = new AlgebraicType.Ref(typeList.Count);
        types.Add(typeof(T), typeRef);
        // Put a dummy self-reference just so that we get stable index even if `makeType` recursively adds more types.
        typeList.Add(typeRef);
        typeList[typeRef.Ref_] = makeType(typeRef);
        typeDefs.Add(
            new RawTypeDefV10(
                SourceName: MakeScopedTypeName(typeof(T), sourceName),
                Ty: (uint)typeRef.Ref_,
                CustomOrdering: true
            )
        );
        return typeRef;
    }

    public void RegisterReducer<R>()
        where R : IReducer, new()
    {
        var reducer = ReducerCache<R>.Instance;
        RegisterReducer(reducer.MakeReducerDef(TypeRegistrar), reducer.Lifecycle);
    }

    internal void RegisterReducer(RawReducerDefV10 reducer, Lifecycle? lifecycle)
    {
        reducerDefs.Add(reducer);
        if (lifecycle is { } lifecycleSpec)
        {
            lifecycleReducerDefs.Add(
                new RawLifeCycleReducerDefV10(lifecycleSpec, reducer.SourceName)
            );
            reducer.Visibility = FunctionVisibility.Private;
        }
    }

    public void RegisterProcedure<P>()
        where P : IProcedure, new()
    {
        var procedure = ProcedureCache<P>.Instance;
        RegisterProcedure(procedure.MakeProcedureDef(TypeRegistrar));
    }

    internal void RegisterProcedure(RawProcedureDefV10 procedure) => procedureDefs.Add(procedure);

    public void RegisterHttpHandler<H>()
        where H : IHttpHandler, new()
    {
        var handler = HttpHandlerCache<H>.Instance;
        RegisterHttpHandler(handler.MakeHandlerDef());
    }

    internal void RegisterHttpHandler(RawHttpHandlerDefV10 handler) => httpHandlerDefs.Add(handler);

    public void RegisterHttpRouter(SpacetimeDB.Router router)
    {
        foreach (var route in router.GetRoutes())
        {
            if (!HasHttpHandler(route.HandlerFunction))
            {
                throw new ArgumentException(
                    $"HTTP router references unknown handler `{route.HandlerFunction}`",
                    nameof(router)
                );
            }

            RegisterHttpRoute(
                new RawHttpRouteDefV10(
                    HandlerFunction: route.HandlerFunction,
                    Method: route.Method,
                    Path: route.Path
                )
            );
        }
    }

    internal bool HasHttpHandler(string sourceName) =>
        httpHandlerDefs.Any(handler => handler.SourceName == sourceName);

    internal void RegisterHttpRoute(RawHttpRouteDefV10 route) => httpRouteDefs.Add(route);

    public void RegisterTable<T, View>()
        where T : IStructuralReadWrite, new()
        where View : ITableView<View, T>, new() =>
        RegisterTable(View.MakeTableDesc(TypeRegistrar), View.MakeScheduleDesc(), View.CachePolicy);

    // For migration's dropped tables (without a table view type).
    internal void RegisterTable(
        Func<ITypeRegistrar, RawTableDefV10> makeTableDesc,
        TableCachePolicy cachePolicy
    ) => RegisterTable(makeTableDesc(TypeRegistrar), null, cachePolicy);

    internal void RegisterTable(
        RawTableDefV10 table,
        RawScheduleDefV10? schedule,
        TableCachePolicy cachePolicy = TableCachePolicy.RequiredInMemory
    )
    {
        tableDefs.Add(table);
        if (cachePolicy != TableCachePolicy.RequiredInMemory)
        {
            tableCachePolicyDefs.Add(new RawTableCachePolicyV10(table.SourceName, cachePolicy));
        }
        if (schedule is { } scheduleDef)
        {
            scheduleDefs.Add(scheduleDef);
        }
    }

    public void RegisterOutbox(RawOutboxDefV10 outbox) => outboxDefs.Add(outbox);

    public void RegisterView<TDispatcher>()
        where TDispatcher : IView, new()
    {
        var dispatcher = ViewDispatcherCache<TDispatcher>.Instance;
        var def = dispatcher.MakeViewDef(TypeRegistrar);
        RegisterView(def);
    }

    public void RegisterAnonymousView<TDispatcher>()
        where TDispatcher : IAnonymousView, new()
    {
        var dispatcher = AnonymousViewDispatcherCache<TDispatcher>.Instance;
        var def = dispatcher.MakeAnonymousViewDef(TypeRegistrar);
        RegisterView(def);
    }

    internal void RegisterView(RawViewDefV10 view)
    {
        // Several descriptors may share this builder. IDs are local to the composed
        // definition, with independent sequences for anonymous and sender views.
        view.Index = (uint)viewDefs.Count(previous => previous.IsAnonymous == view.IsAnonymous);
        viewDefs.Add(view);
    }

    public void RegisterEnvironment(RawEnvironmentDeclarationV10 declaration) =>
        environment.Add(declaration);

    public void RegisterViewPrimaryKey(string viewSourceName, IEnumerable<string> columns) =>
        viewPrimaryKeyDefs.Add(new RawViewPrimaryKeyDefV10(viewSourceName, [.. columns]));

    public void RegisterClientVisibilityFilter(Filter rlsFilter)
    {
        if (rlsFilter is Filter.Sql(var rlsSql))
        {
            RegisterRowLevelSecurity(new RawRowLevelSecurityDefV9 { Sql = rlsSql });
        }
        else
        {
            throw new Exception($"Unimplemented row level security type: {rlsFilter}");
        }
    }

    internal void RegisterRowLevelSecurity(RawRowLevelSecurityDefV9 rls) =>
        rowLevelSecurityDefs.Add(rls);

    public void RegisterTableDefaultValue(string table, ushort colId, byte[] value)
    {
        if (!defaultValuesByTable.TryGetValue(table, out var defaults))
        {
            defaults = [];
            defaultValuesByTable.Add(table, defaults);
        }
        defaults.Add(new RawColumnDefaultValueV10(colId, [.. value]));
    }

    public void SetCaseConversionPolicy(SpacetimeDB.CaseConversionPolicy policy) =>
        caseConversionPolicy = policy;

    public void RegisterExplicitTableName(string sourceName, string canonicalName) =>
        explicitNames.Add(new ExplicitNameEntry.Table(new NameMapping(sourceName, canonicalName)));

    public void RegisterExplicitFunctionName(string sourceName, string canonicalName) =>
        explicitNames.Add(
            new ExplicitNameEntry.Function(new NameMapping(sourceName, canonicalName))
        );

    public void RegisterExplicitIndexName(string sourceName, string canonicalName) =>
        explicitNames.Add(new ExplicitNameEntry.Index(new NameMapping(sourceName, canonicalName)));

    // The result retains builder-owned collections; this is not an immutable snapshot.
    // This is public only for Codegen.Tests: its schema check is compiled at test time into an
    // assembly that InternalsVisibleTo can't target. Not intended for module code. We may want to make it internal
    // and refactor Codegen.Tests in the future.
    [System.ComponentModel.EditorBrowsable(System.ComponentModel.EditorBrowsableState.Never)]
    public RawModuleDefV10 BuildModuleDefinition()
    {
        var builtTables = new List<RawTableDefV10>(tableDefs.Count);
        foreach (var table in tableDefs)
        {
            defaultValuesByTable.TryGetValue(table.SourceName, out var defaults);
            builtTables.Add(
                new RawTableDefV10(
                    SourceName: table.SourceName,
                    ProductTypeRef: table.ProductTypeRef,
                    PrimaryKey: table.PrimaryKey,
                    Indexes: table.Indexes,
                    Constraints: table.Constraints,
                    Sequences: table.Sequences,
                    TableType: table.TableType,
                    TableAccess: table.TableAccess,
                    DefaultValues: defaults is null ? [] : [.. defaults],
                    IsEvent: table.IsEvent
                )
            );
        }

        var internalFunctions = lifecycleReducerDefs
            .Select(l => l.FunctionName)
            .Concat(scheduleDefs.Select(s => s.FunctionName))
            .Concat(outboxDefs.Select(o => o.OnResultReducer).OfType<string>())
            .ToHashSet(StringComparer.Ordinal);

        foreach (var reducer in reducerDefs)
        {
            if (internalFunctions.Contains(reducer.SourceName))
            {
                reducer.Visibility = FunctionVisibility.Private;
            }
        }

        foreach (var procedure in procedureDefs)
        {
            if (internalFunctions.Contains(procedure.SourceName))
            {
                procedure.Visibility = FunctionVisibility.Private;
            }
        }

        var sections = new List<RawModuleDefV10Section>();

        if (typespace.Types.Count > 0)
        {
            sections.Add(new RawModuleDefV10Section.Typespace(typespace));
        }
        if (environment.Count > 0)
        {
            sections.Add(new RawModuleDefV10Section.Environment(environment));
        }
        if (submoduleDefs.Count > 0)
        {
            sections.Add(new RawModuleDefV10Section.Submodules([.. submoduleDefs]));
        }
        if (migrationDefs.Count > 0)
        {
            sections.Add(new RawModuleDefV10Section.Migrations(migrationDefs));
        }
        if (typeDefs.Count > 0)
        {
            sections.Add(new RawModuleDefV10Section.Types(typeDefs));
        }
        if (builtTables.Count > 0)
        {
            sections.Add(new RawModuleDefV10Section.Tables(builtTables));
        }
        if (reducerDefs.Count > 0)
        {
            sections.Add(new RawModuleDefV10Section.Reducers(reducerDefs));
        }
        if (procedureDefs.Count > 0)
        {
            sections.Add(new RawModuleDefV10Section.Procedures(procedureDefs));
        }
        if (httpHandlerDefs.Count > 0)
        {
            sections.Add(new RawModuleDefV10Section.HttpHandlers(httpHandlerDefs));
        }
        if (httpRouteDefs.Count > 0)
        {
            sections.Add(new RawModuleDefV10Section.HttpRoutes(httpRouteDefs));
        }
        if (viewDefs.Count > 0)
        {
            sections.Add(new RawModuleDefV10Section.Views(viewDefs));
        }
        if (viewPrimaryKeyDefs.Count > 0)
        {
            sections.Add(new RawModuleDefV10Section.ViewPrimaryKeys(viewPrimaryKeyDefs));
        }
        if (scheduleDefs.Count > 0)
        {
            sections.Add(new RawModuleDefV10Section.Schedules(scheduleDefs));
        }
        if (tableCachePolicyDefs.Count > 0)
        {
            sections.Add(new RawModuleDefV10Section.TableCachePolicies(tableCachePolicyDefs));
        }
        if (lifecycleReducerDefs.Count > 0)
        {
            sections.Add(new RawModuleDefV10Section.LifeCycleReducers(lifecycleReducerDefs));
        }
        if (outboxDefs.Count > 0)
        {
            sections.Add(new RawModuleDefV10Section.Outboxes(outboxDefs));
        }
        // TODO: Add sections for Event tables and Case conversion policy (mirrors Rust `raw_def/v10.rs` TODO).
        if (caseConversionPolicy is { } policy)
        {
            sections.Add(new RawModuleDefV10Section.CaseConversionPolicy(policy));
        }
        if (explicitNames.Count > 0)
        {
            sections.Add(
                new RawModuleDefV10Section.ExplicitNames(new ExplicitNames([.. explicitNames]))
            );
        }
        if (rowLevelSecurityDefs.Count > 0)
        {
            sections.Add(new RawModuleDefV10Section.RowLevelSecurity(rowLevelSecurityDefs));
        }

        return new RawModuleDefV10(sections);
    }
}
