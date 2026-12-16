namespace SpacetimeDB.Internal;

using System;
using System.Collections.Generic;
using System.Linq;
using System.Runtime.InteropServices;
using SpacetimeDB;
using SpacetimeDB.BSATN;
#if NET10_0_OR_GREATER
using AnonymousViewContextType = SpacetimeDB.AnonymousViewContext;
using HandlerContextType = SpacetimeDB.HandlerContext;
using ProcedureContextType = SpacetimeDB.ProcedureContext;
using ReducerContextType = SpacetimeDB.ReducerContext;
using ViewContextType = SpacetimeDB.ViewContext;
#else
using AnonymousViewContextType = SpacetimeDB.Internal.IAnonymousViewContext;
using HandlerContextType = SpacetimeDB.HandlerContextBase;
using ProcedureContextType = SpacetimeDB.Internal.IProcedureContext;
using ReducerContextType = SpacetimeDB.Internal.IReducerContext;
using ViewContextType = SpacetimeDB.Internal.IViewContext;
#endif

public static class Module
{
    // Workaround for NativeAOT-LLVM IL scanner bug:
    // The scanner fails to compute vtables for TaggedEnum<T> base types when
    // concrete subtypes are only encountered indirectly (e.g., through Equals
    // calls on types containing TaggedEnum fields). This occurs when no user
    // table has indexes/primary keys, so RawIndexAlgorithm is never directly
    // constructed in user code.
    // By referencing concrete TaggedEnum subtypes here, we ensure the IL scanner
    // always processes their vtables. One variant per TaggedEnum is sufficient.
    [System.Runtime.CompilerServices.MethodImpl(
        System.Runtime.CompilerServices.MethodImplOptions.NoInlining
    )]
    private static void EnsureNativeAotTypeRoots()
    {
        // These constructions are never executed at runtime — they exist solely
        // to make the IL scanner compute vtables for TaggedEnum subtypes.
        // The condition is always false but the scanner must assume it could be true.
#pragma warning disable IDE0078 // Keep this opaque to the NativeAOT IL scanner.
        if (Environment.TickCount < 0 && Environment.TickCount > 0)
#pragma warning restore IDE0078
        {
            _ = new RawIndexAlgorithm.BTree(null!);
            _ = new RawConstraintDataV9.Unique(null!);
            _ = new RawModuleDef.V10(null!);
            _ = new RawModuleDefV10Section.Typespace(null!);
            _ = new RawModuleDefV10Section.ViewPrimaryKeys(null!);
            _ = new ExplicitNameEntry.Table(null!);
            _ = new MiscModuleExport.TypeAlias(null!);
            _ = new RawMiscModuleExportV9.ColumnDefaultValue(null!);
            _ = new SpacetimeDB.Filter.Sql(null!);
            _ = new ViewResultHeader.RowData(default);
        }
    }

    public static readonly ModuleBuilder RootBuilder = new();

    private static NamespaceRegistry? namespaces;

    private static NamespaceRegistry Namespaces =>
        namespaces
        ?? throw new InvalidOperationException("Module namespaces have not been installed.");

    public static int InstanceCount => Namespaces.InstanceCount;

    public static int ResolveInstance(int contextInstance, string assemblyIdentity) =>
        Namespaces.ResolveInstance(contextInstance, assemblyIdentity);

    public static string ResolveName(int instanceId, string localName) =>
        Namespaces.Resolve(instanceId, localName);

    internal static int[] BindNamespace(string? assemblyIdentity, string accessor) =>
        Namespaces.BindNamespace(assemblyIdentity, accessor);

    public static void InstallNamespaces(NamespaceRegistry registry)
    {
        if (namespaces is not null)
        {
            throw new InvalidOperationException("Module namespaces have already been installed.");
        }

        namespaces = registry;
    }

    public static string ResolveName(string assemblyIdentity, string localName) =>
        Namespaces.Resolve(assemblyIdentity, localName);

    public static string ResolveFunctionName(
        string assemblyIdentity,
        string sourceName,
        string? explicitName
    ) => Namespaces.ResolveFunction(assemblyIdentity, sourceName, explicitName);

    public static string ResolveFunctionName(
        int instanceId,
        string sourceName,
        string? explicitName
    ) => Namespaces.ResolveFunction(instanceId, sourceName, explicitName);

    public static SqlTableName ResolveSqlName(string assemblyIdentity, string localName) =>
        Namespaces.ResolveSqlName(assemblyIdentity, localName);

    public static SqlTableName ResolveSqlName(int instanceId, string localName) =>
        Namespaces.ResolveSqlName(instanceId, localName);

#if !NET10_0_OR_GREATER
    private static Func<
        Identity,
        ConnectionId?,
        Random,
        Timestamp,
        IReducerContext
    >? newReducerContext;
    private static Func<Identity, IViewContext>? newViewContext;
    private static Func<IAnonymousViewContext>? newAnonymousViewContext;
    private static Func<
        Identity,
        string?,
        Random,
        Timestamp,
        SpacetimeDB.HandlerContextBase
    >? newHandlerContext;

    private static Func<
        Identity,
        ConnectionId?,
        Random,
        Timestamp,
        IProcedureContext
    >? newProcedureContext;

    public static void SetReducerContextConstructor(
        Func<Identity, ConnectionId?, Random, Timestamp, IReducerContext> ctor
    ) => newReducerContext = ctor;

    public static void SetProcedureContextConstructor(
        Func<Identity, ConnectionId?, Random, Timestamp, IProcedureContext> ctor
    ) => newProcedureContext = ctor;

    public static void SetHandlerContextConstructor(
        Func<Identity, string?, Random, Timestamp, SpacetimeDB.HandlerContextBase> ctor
    ) => newHandlerContext = ctor;

    public static void SetViewContextConstructor(Func<Identity, IViewContext> ctor) =>
        newViewContext = ctor;

    public static void SetAnonymousViewContextConstructor(Func<IAnonymousViewContext> ctor) =>
        newAnonymousViewContext = ctor;
#endif

    public readonly struct TypeRegistrar : ITypeRegistrar
    {
        private readonly Dictionary<Type, AlgebraicType.Ref> types = [];
        private readonly ModuleBuilder target;

        public TypeRegistrar()
            : this(RootBuilder) { }

        internal TypeRegistrar(ModuleBuilder target) => this.target = target;

        // Registers type in the module definition.
        //
        // To avoid issues with self-recursion during registration as well as unnecessary construction
        // of algebraic types for types that have already been registered, we accept a factory
        // returning an AlgebraicType instead of the AlgebraicType itself.
        //
        // The factory callback will be called with the allocated type reference that can be used for
        // e.g. self-recursion even before the algebraic type itself is constructed.
        public AlgebraicType.Ref RegisterType<T>(
            Func<AlgebraicType.Ref, AlgebraicType> makeType,
            string? sourceName = null
        )
        {
            if (types.TryGetValue(typeof(T), out var existingTypeRef))
            {
                return existingTypeRef;
            }

            // Passes types down to register the type reference in the dictionary so that we can resolve it later and to avoid infinite recursion inside `makeType`.
            return target.RegisterType<T>(types, makeType, sourceName);
        }
    }

    public static void RegisterReducer<R>()
        where R : IReducer, new() => RootBuilder.RegisterReducer<R>();

    public static void RegisterProcedure<P>()
        where P : IProcedure, new() => RootBuilder.RegisterProcedure<P>();

    public static void RegisterHttpHandler<H>()
        where H : IHttpHandler, new() => RootBuilder.RegisterHttpHandler<H>();

    public static void RegisterHttpRouter(SpacetimeDB.Router router) =>
        RootBuilder.RegisterHttpRouter(router);

    public static void RegisterTable<T, View>()
        where T : IStructuralReadWrite, new()
        where View : ITableView<View, T>, new() => RootBuilder.RegisterTable<T, View>();

    public static void RegisterView<TDispatcher>()
        where TDispatcher : IView, new() => RootBuilder.RegisterView<TDispatcher>();

    public static void RegisterAnonymousView<TDispatcher>()
        where TDispatcher : IAnonymousView, new() =>
        RootBuilder.RegisterAnonymousView<TDispatcher>();

    public static void RegisterEnvironment(RawEnvironmentDeclarationV10 declaration) =>
        RootBuilder.RegisterEnvironment(declaration);

    public static void RegisterViewPrimaryKey(string viewSourceName, string[] columns) =>
        RootBuilder.RegisterViewPrimaryKey(viewSourceName, columns);

    public static void RegisterClientVisibilityFilter(Filter rlsFilter) =>
        RootBuilder.RegisterClientVisibilityFilter(rlsFilter);

    public static void RegisterTableDefaultValue(string table, ushort colId, byte[] value) =>
        RootBuilder.RegisterTableDefaultValue(table, colId, value);

    public static void SetCaseConversionPolicy(SpacetimeDB.CaseConversionPolicy policy) =>
        RootBuilder.SetCaseConversionPolicy(policy);

    public static void RegisterExplicitTableName(string sourceName, string canonicalName) =>
        RootBuilder.RegisterExplicitTableName(sourceName, canonicalName);

    public static void RegisterExplicitFunctionName(string sourceName, string canonicalName) =>
        RootBuilder.RegisterExplicitFunctionName(sourceName, canonicalName);

    public static void RegisterExplicitIndexName(string sourceName, string canonicalName) =>
        RootBuilder.RegisterExplicitIndexName(sourceName, canonicalName);

    public static byte[] Consume(this BytesSource source)
    {
        var buffer = Array.Empty<byte>();
        using var stream = source.Consume(ref buffer);
        return stream.ToArray();
    }

    internal static MemoryStream Consume(this BytesSource source, ref byte[] buffer)
    {
        if (source == BytesSource.INVALID)
        {
            return new();
        }

        var len = (uint)0;
        var ret = FFI.bytes_source_remaining_length(source, ref len);
        switch (ret)
        {
            case Errno.OK:
                break;
            case Errno.NO_SUCH_BYTES:
                throw new NoSuchBytesException();
            default:
                throw new UnknownException(ret);
        }

        var requiredLen = checked((int)len);
        if (buffer.Length < requiredLen)
        {
            Array.Resize(ref buffer, requiredLen);
        }

        var written = 0;
        while (true)
        {
            var spare = buffer.AsSpan(written);
            var buf_len = spare.Length;
            ret = FFI.bytes_source_read(source, spare, ref buf_len);
            written += buf_len;
            switch (ret)
            {
                case Errno.EXHAUSTED:
                    return new MemoryStream(
                        buffer,
                        0,
                        written,
                        writable: false,
                        publiclyVisible: true
                    );
                case Errno.OK when written == buffer.Length:
                    Array.Resize(ref buffer, buffer.Length + 1024);
                    break;
                case Errno.OK:
                    break;
                case Errno.NO_SUCH_BYTES:
                    throw new NoSuchBytesException();
                default:
                    throw new UnknownException(ret);
            }
        }
    }

    public static void WriteBytes(BytesSink sink, ReadOnlySpan<byte> bytes) => sink.Write(bytes);

    public static MemoryStream ConsumeBytes(BytesSource source, ref byte[] buffer) =>
        source.Consume(ref buffer);

    public static SpacetimeDB.HttpRequest ReadHttpRequest(
        BytesSource request,
        ref byte[] requestBuffer,
        BytesSource requestBody,
        ref byte[] requestBodyBuffer
    )
    {
        using var stream = ConsumeBytes(request, ref requestBuffer);
        using var reader = new BinaryReader(stream);
        var requestWire = new HttpRequestWire.BSATN().Read(reader);
        EnsureNoUnreadBytes(stream, "HTTP handler request");

        using var requestBodyStream = ConsumeBytes(requestBody, ref requestBodyBuffer);
        return SpacetimeDB.HttpClient.FromWire(requestWire, requestBodyStream.ToArray());
    }

    public static void WriteHttpResponse(
        BytesSink responseSink,
        BytesSink responseBodySink,
        SpacetimeDB.HttpResponse response
    )
    {
        var (responseWire, responseBody) = SpacetimeDB.HttpClient.ToWire(response);
        responseSink.Write(
            IStructuralReadWrite.ToBytes(new HttpResponseWire.BSATN(), responseWire)
        );
        responseBodySink.Write(responseBody);
    }

    public static ReducerContextType CreateReducerContext(
        ulong sender_0,
        ulong sender_1,
        ulong sender_2,
        ulong sender_3,
        ulong conn_id_0,
        ulong conn_id_1,
        Timestamp timestamp
    ) =>
        CreateReducerContext(
            sender_0,
            sender_1,
            sender_2,
            sender_3,
            conn_id_0,
            conn_id_1,
            timestamp,
            0
        );

    public static ReducerContextType CreateReducerContext(
        ulong sender_0,
        ulong sender_1,
        ulong sender_2,
        ulong sender_3,
        ulong conn_id_0,
        ulong conn_id_1,
        Timestamp timestamp,
        int instanceId
    )
    {
        var senderIdentity = Identity.From(
            MemoryMarshal.AsBytes([sender_0, sender_1, sender_2, sender_3])
        );
        var connectionId = ConnectionId.From(MemoryMarshal.AsBytes([conn_id_0, conn_id_1]));
        var random = new Random((int)timestamp.MicrosecondsSinceUnixEpoch);
        var time = timestamp.ToStd();

#if NET10_0_OR_GREATER
        return new ReducerContext(
            senderIdentity,
            connectionId,
            random,
            time,
            instanceId: instanceId
        );
#else
        return newReducerContext!(senderIdentity, connectionId, random, time);
#endif
    }

    public static ProcedureContextType CreateProcedureContext(
        ulong sender_0,
        ulong sender_1,
        ulong sender_2,
        ulong sender_3,
        ulong conn_id_0,
        ulong conn_id_1,
        Timestamp timestamp
    ) =>
        CreateProcedureContext(
            sender_0,
            sender_1,
            sender_2,
            sender_3,
            conn_id_0,
            conn_id_1,
            timestamp,
            0
        );

    public static ProcedureContextType CreateProcedureContext(
        ulong sender_0,
        ulong sender_1,
        ulong sender_2,
        ulong sender_3,
        ulong conn_id_0,
        ulong conn_id_1,
        Timestamp timestamp,
        int instanceId
    )
    {
        var sender = Identity.From(MemoryMarshal.AsBytes([sender_0, sender_1, sender_2, sender_3]));
        var connectionId = ConnectionId.From(MemoryMarshal.AsBytes([conn_id_0, conn_id_1]));
        var random = new Random((int)timestamp.MicrosecondsSinceUnixEpoch);
        var time = timestamp.ToStd();

#if NET10_0_OR_GREATER
        return new ProcedureContext(sender, connectionId, random, time, instanceId);
#else
        return newProcedureContext!(sender, connectionId, random, time);
#endif
    }

    public static HandlerContextType CreateHandlerContext(
        ulong sender_0,
        ulong sender_1,
        ulong sender_2,
        ulong sender_3,
        BytesSource sender_jwt,
        Timestamp timestamp
    )
    {
        var sender = Identity.From(MemoryMarshal.AsBytes([sender_0, sender_1, sender_2, sender_3]));
        // Read the JWT now, since the host reuses bytes source ids in later calls.
        var senderJwt = AuthCtx.ReadJwt(sender_jwt);
        var random = new Random((int)timestamp.MicrosecondsSinceUnixEpoch);
        var time = timestamp.ToStd();
#if NET10_0_OR_GREATER
        return new HandlerContext(sender, senderJwt, random, time);
#else
        return newHandlerContext!(sender, senderJwt, random, time);
#endif
    }

    public static ViewContextType CreateViewContext(
        ulong sender_0,
        ulong sender_1,
        ulong sender_2,
        ulong sender_3
    ) => CreateViewContext(sender_0, sender_1, sender_2, sender_3, 0);

    public static ViewContextType CreateViewContext(
        ulong sender_0,
        ulong sender_1,
        ulong sender_2,
        ulong sender_3,
        int instanceId
    )
    {
        var sender = Identity.From(MemoryMarshal.AsBytes([sender_0, sender_1, sender_2, sender_3]));
#if NET10_0_OR_GREATER
        return new ViewContext(sender, LocalReadOnly.ForInstance(instanceId));
#else
        return newViewContext!(sender);
#endif
    }

    public static AnonymousViewContextType CreateAnonymousViewContext() =>
        CreateAnonymousViewContext(0);

    public static AnonymousViewContextType CreateAnonymousViewContext(int instanceId)
    {
#if NET10_0_OR_GREATER
        return new AnonymousViewContext(LocalReadOnly.ForInstance(instanceId));
#else
        return newAnonymousViewContext!();
#endif
    }

#if NET10_0_OR_GREATER
    public static int GetInstanceId(Local? db) => db?.InstanceId ?? 0;

    public static int GetInstanceId(LocalReadOnly? db) => db?.InstanceId ?? 0;

    public static int GetInstanceId(QueryBuilder from) => from.InstanceId;

    public static int GetInstanceId(ReducerContext context) => context.ModuleInstanceId;

    public static int GetInstanceId(ProcedureContext context) => context.ModuleInstanceId;

    public static int GetInstanceId(ViewContext context) => context.ModuleInstanceId;

    public static int GetInstanceId(AnonymousViewContext context) => context.ModuleInstanceId;
#endif

    public static void EnsureNoUnreadBytes(MemoryStream stream, string description)
    {
        if (stream.Position != stream.Length)
        {
            throw new Exception($"Unrecognised extra bytes in the {description}");
        }
    }

    public static Errno WriteReducerError(BytesSink error, Exception e)
    {
        var error_str = e.Message ?? e.GetType().FullName ?? e.GetType().Name;
        var error_bytes = System.Text.Encoding.UTF8.GetBytes(error_str);
        error.Write(error_bytes);
        return Errno.HOST_CALL_FAILURE;
    }

    private static void Write(this BytesSink sink, ReadOnlySpan<byte> bytes)
    {
        while (!bytes.IsEmpty)
        {
            var written = bytes.Length;
            FFI.bytes_sink_write(sink, bytes, ref written);
            bytes = bytes[written..];
        }
    }

#pragma warning disable IDE1006 // Naming Styles - methods below are meant for FFI.

    public static void __describe_module__(BytesSink description)
    {
        EnsureNativeAotTypeRoots();
        try
        {
            var module = RootBuilder.BuildModuleDefinition();
            WarnIgnoredRoutes(module, "");
            RawModuleDef versioned = new RawModuleDef.V10(module);
            var moduleBytes = IStructuralReadWrite.ToBytes(new RawModuleDef.BSATN(), versioned);
            description.Write(moduleBytes);
        }
        catch (Exception e)
        {
            Log.Error($"Error while describing the module: {e}");
        }
    }

    private static void WarnIgnoredRoutes(RawModuleDefV10 module, string path)
    {
        foreach (var section in module.Sections.OfType<RawModuleDefV10Section.Submodules>())
        {
            foreach (var child in section.Submodules_)
            {
                var childPath = path.Length == 0 ? child.Namespace : path + "." + child.Namespace;
                if (
                    child
                        .Module.Sections.OfType<RawModuleDefV10Section.HttpRoutes>()
                        .Any(routes => routes.HttpRoutes_.Count > 0)
                )
                {
                    Log.Warn(
                        $"HTTP routes declared in submodule '{childPath}' are ignored. Define HTTP routes in the root module instead."
                    );
                }
                WarnIgnoredRoutes(child.Module, childPath);
            }
        }
    }
}

/// <summary>
/// Read-write database access for procedure contexts.
/// The code generator will extend this partial class with table accessors.
/// </summary>
public partial class Local
{
#if NET10_0_OR_GREATER
    internal int InstanceId { get; init; }
#endif
#if NET10_0_OR_GREATER && !SPACETIMEDB_WASM_RUNTIME
    internal DatabaseAccess? Access { get; init; }

    public Local() { }

    internal Local(DatabaseAccess access) => Access = access;
#endif
}

/// <summary>
/// Read-only database access for view contexts.
/// On .NET 10 the generator provides assembly-scoped extension properties.
/// On .NET 8 generated modules declare their own type with table accessors.
/// </summary>
public sealed partial class LocalReadOnly
{
#if NET10_0_OR_GREATER
    internal int InstanceId { get; init; }

    private static readonly LocalReadOnly Root = new();

    private static LocalReadOnly?[] Instances => field ??= new LocalReadOnly?[Module.InstanceCount];

    internal static LocalReadOnly ForInstance(int instanceId) =>
        instanceId == 0 ? Root : Instances[instanceId] ??= new() { InstanceId = instanceId };
#endif
#if NET10_0_OR_GREATER && !SPACETIMEDB_WASM_RUNTIME
    internal DatabaseAccess? Access { get; init; }

    public LocalReadOnly() { }

    internal LocalReadOnly(DatabaseAccess access) => Access = access;
#endif
}
