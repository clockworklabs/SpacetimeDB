namespace SpacetimeDB.Codegen;

using System;
using System.Collections.Generic;
using System.Collections.Immutable;
using System.Linq;
using System.Text.RegularExpressions;
using System.Threading;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;
using SpacetimeDB.Internal;
using static Utils;

/// <summary>
/// Represents column attributes parsed from field attributes in table classes.
/// Used to track metadata like primary keys, unique constraints, and default values.
/// </summary>
/// <param name="Mask">Bitmask representing the column attributes (PrimaryKey, Unique, etc.)</param>
/// <param name="Table">Optional table name if the attribute is table-specific</param>
/// <param name="Value">Optional value for attributes like Default that carry additional data</param>
readonly record struct ColumnAttr(ColumnAttrs Mask, string? Table = null, string? Value = null)
{
    // Maps attribute type names to their corresponding attribute types
    private static readonly ImmutableDictionary<string, System.Type> AttrTypes = ImmutableArray
        .Create(
            typeof(AutoIncAttribute),
            typeof(PrimaryKeyAttribute),
            typeof(UniqueAttribute),
            typeof(DefaultAttribute)
        )
        .ToImmutableDictionary(t => t.FullName!);

    /// <summary>
    /// Parses a Roslyn AttributeData into a ColumnAttr instance.
    /// </summary>
    /// <param name="attrData">The attribute data to parse</param>
    /// <returns>A ColumnAttr instance representing the parsed attribute, or default if the attribute type is not recognized</returns>
    public static ColumnAttr Parse(AttributeData attrData)
    {
        if (
            attrData.AttributeClass is not { } attrClass
            || !AttrTypes.TryGetValue(attrClass.ToString(), out var attrType)
        )
        {
            return default;
        }

        // Special handling for DefaultAttribute as it contains an additional value
        if (attrClass.ToString() == typeof(DefaultAttribute).FullName)
        {
            var defaultAttr = attrData.ParseAs<DefaultAttribute>(attrType);
            return new(defaultAttr.Mask, defaultAttr.Table, defaultAttr.Value);
        }

        // Handle standard column attributes (PrimaryKey, Unique, AutoInc)
        var attr = attrData.ParseAs<ColumnAttribute>(attrType);
        return new(attr.Mask, attr.Table);
    }
}

record SettingsDeclaration
{
    public readonly string FullName;
    public readonly string? CaseConversionPolicy;

    private static readonly string[] CaseConversionPolicyTypeNames =
    [
        "SpacetimeDB.CaseConversionPolicy",
        "SpacetimeDB.Internal.CaseConversionPolicy", // backward compat
    ];

    public SettingsDeclaration(GeneratorAttributeSyntaxContext context, DiagReporter diag)
    {
        var fieldSymbol = (IFieldSymbol)context.TargetSymbol;
        FullName = SymbolToName(fieldSymbol);

        if (!fieldSymbol.IsConst)
        {
            diag.Report(ErrorDescriptor.SettingsMustBeConstCaseConversionPolicy, fieldSymbol);
            return;
        }
        if (!CaseConversionPolicyTypeNames.Contains(fieldSymbol.Type.ToString()))
        {
            diag.Report(ErrorDescriptor.SettingsMustBeConstCaseConversionPolicy, fieldSymbol);
            return;
        }
        if (fieldSymbol.ConstantValue is null)
        {
            diag.Report(ErrorDescriptor.SettingsMustBeConstCaseConversionPolicy, fieldSymbol);
            return;
        }

        try
        {
            var n = Convert.ToInt32(fieldSymbol.ConstantValue);
            CaseConversionPolicy = n switch
            {
                0 => "None",
                1 => "SnakeCase",
                2 => "CamelCase",
                3 => "PascalCase",
                _ => null,
            };
        }
        catch
        {
            CaseConversionPolicy = null;
        }

        if (CaseConversionPolicy is null)
        {
            diag.Report(ErrorDescriptor.SettingsMustBeConstCaseConversionPolicy, fieldSymbol);
        }
    }
}

/// <summary>
/// Represents a reference to a column in a table, combining its index and name.
/// Used to maintain references to columns for indexing and querying purposes.
/// </summary>
/// <param name="Index">The zero-based index of the column in the table</param>
/// <param name="Name">The name of the column as defined in the source code</param>
record ColumnRef(int Index, string Name);

/// <summary>
/// A <c>[Target]</c> (when <paramref name="Param"/> is null) or <c>[Param]</c> on an outbox column.
/// </summary>
record OutboxColumnAttr(string? Table, string? Param)
{
    private static readonly string TargetAttrName = typeof(TargetAttribute).FullName!;
    private static readonly string ParamAttrName = typeof(ParamAttribute).FullName!;

    public static OutboxColumnAttr? Parse(AttributeData data)
    {
        var name = data.AttributeClass?.ToString();
        if (name == TargetAttrName)
        {
            return new(data.ParseAs<TargetAttribute>().Table, null);
        }
        if (name == ParamAttrName)
        {
            var param = data.ParseAs<ParamAttribute>();
            return new(param.Table, param.Name);
        }
        return null;
    }

    public bool AppliesTo(string table) => Table is null || Table == table;
}

/// <summary>
/// A reducer's <c>[OnResult]</c>: the outbox row type's full name, and the outbox accessor if given.
/// </summary>
record OnResultRef(string Row, string? Table);

/// <summary>
/// The resolved outbox of a table accessor: everything <c>RawOutboxDefV10</c> needs except the
/// <c>on_result</c> reducer, which is attached at registration.
/// </summary>
record OutboxInfo(
    string RemoteReducer,
    string SignatureHash,
    int TargetColumn,
    EquatableArray<int> ArgColumns
)
{
    public string GenerateRegistration(string tableName, string? onResultReducer)
    {
        // The hash is a `Hash`: a U256 read from its 32 bytes (64 hex digits) in little-endian
        // order. Word(n) is the ulong made of bytes n..n+7, most significant byte first.
        string Word(int offset) =>
            "0x"
            + string.Concat(
                Enumerable.Range(0, 8).Select(i => SignatureHash.Substring((offset + 7 - i) * 2, 2))
            )
            + "UL";
        var hash =
            $"new global::SpacetimeDB.U256(new global::SpacetimeDB.U128({Word(24)}, {Word(16)}), new global::SpacetimeDB.U128({Word(8)}, {Word(0)}))";
        var onResult = onResultReducer is null
            ? "null"
            : SymbolDisplay.FormatLiteral(onResultReducer, true);
        return $"builder.RegisterOutbox(new global::SpacetimeDB.Internal.RawOutboxDefV10({SymbolDisplay.FormatLiteral(tableName, true)}, {SymbolDisplay.FormatLiteral(RemoteReducer, true)}, {TargetColumn}, [{string.Join(", ", ArgColumns)}], {onResult}, {hash}));";
    }
}

static class ColumnTypeValidation
{
    public static bool IsInteger(ITypeSymbol type) =>
        type.SpecialType switch
        {
            SpecialType.System_Byte
            or SpecialType.System_SByte
            or SpecialType.System_Int16
            or SpecialType.System_UInt16
            or SpecialType.System_Int32
            or SpecialType.System_UInt32
            or SpecialType.System_Int64
            or SpecialType.System_UInt64 => true,
            SpecialType.None => type.ToString()
                is "System.Int128"
                    or "System.UInt128"
                    or "SpacetimeDB.I128"
                    or "SpacetimeDB.U128"
                    or "SpacetimeDB.I256"
                    or "SpacetimeDB.U256",
            _ => false,
        };

    public static bool IsNoPayloadEnum(ITypeSymbol type)
    {
        if (type.TypeKind == Microsoft.CodeAnalysis.TypeKind.Enum)
        {
            return true;
        }

        if (type.BaseType?.OriginalDefinition.ToString() != "SpacetimeDB.TaggedEnum<Variants>")
        {
            return false;
        }

        return type.BaseType.TypeArguments.FirstOrDefault()
                is INamedTypeSymbol { IsTupleType: true, TupleElements: var variants }
            && variants.All(field => field.Type.ToString() == "SpacetimeDB.Unit");
    }

    public static bool IsEquatable(ITypeSymbol type) =>
        (
            IsInteger(type)
            || IsNoPayloadEnum(type)
            || type.SpecialType switch
            {
                SpecialType.System_String or SpecialType.System_Boolean => true,
                SpecialType.None => type.ToString()
                    is "SpacetimeDB.ConnectionId"
                        or "SpacetimeDB.Identity"
                        or "SpacetimeDB.Timestamp"
                        or "SpacetimeDB.Uuid",
                _ => false,
            }
        )
        && type.NullableAnnotation != NullableAnnotation.Annotated;
}

/// <summary>
/// Represents the declaration of a column in a table.
/// Contains metadata and attributes for the column, including its type, constraints, and indexes.
/// </summary>
record ColumnDeclaration : MemberDeclaration
{
    public readonly EquatableArray<ColumnAttr> Attrs;
    public readonly EquatableArray<TableIndex> Indexes;
    public readonly bool IsEquatable;
    public readonly string FullTableName;
    public readonly int ColumnIndex;
    public readonly string? ColumnDefaultValue;
    public readonly EquatableArray<OutboxColumnAttr> OutboxAttrs;

    // A helper to combine multiple column attributes into a single mask.
    // Note: it doesn't check the table names, this is left up to the caller.
    private static ColumnAttrs CombineColumnAttrs(IEnumerable<ColumnAttr> attrs) =>
        attrs.Aggregate(ColumnAttrs.UnSet, (mask, attr) => mask | attr.Mask);

    public ColumnDeclaration(string tableName, int index, IFieldSymbol field, DiagReporter diag)
        : base(field, diag)
    {
        FullTableName = tableName;
        ColumnIndex = index;

        Attrs = new(
            field
                .GetAttributes()
                .Select(ColumnAttr.Parse)
                .Where(a => a.Mask != ColumnAttrs.UnSet)
                .GroupBy(
                    a => a.Table,
                    (key, group) => new ColumnAttr(CombineColumnAttrs(group), key)
                )
                .ToImmutableArray()
        );

        Indexes = new(
            field
                .GetAttributes()
                .Where(TableIndex.CanParse)
                .Select(a => new TableIndex(new ColumnRef(index, field.Name), a, diag))
                .ToImmutableArray()
        );

        ColumnDefaultValue = field
            .GetAttributes()
            .Select(ColumnAttr.Parse)
            .Where(a => a.Mask == ColumnAttrs.Default)
            .Select(a => a.Value)
            .ToList()
            .FirstOrDefault();

        OutboxAttrs = new(
            field
                .GetAttributes()
                .Select(OutboxColumnAttr.Parse)
                .OfType<OutboxColumnAttr>()
                .ToImmutableArray()
        );

        var type = field.Type;

        var attrs = CombineColumnAttrs(Attrs);

        if (attrs.HasFlag(ColumnAttrs.AutoInc) && !ColumnTypeValidation.IsInteger(type))
        {
            diag.Report(ErrorDescriptor.AutoIncNotInteger, field);
        }

        IsEquatable = ColumnTypeValidation.IsEquatable(type);

        if (attrs.HasFlag(ColumnAttrs.Unique) && !IsEquatable)
        {
            diag.Report(ErrorDescriptor.UniqueNotEquatable, field);
        }

        if (
            attrs.HasFlag(ColumnAttrs.Default)
            && (
                attrs.HasFlag(ColumnAttrs.AutoInc)
                || attrs.HasFlag(ColumnAttrs.PrimaryKey)
                || attrs.HasFlag(ColumnAttrs.Unique)
            )
        )
        {
            diag.Report(ErrorDescriptor.IncompatibleDefaultAttributesCombination, field);
        }

        if (MigrationDeclaration.GetDropped(field) is { } dropped)
        {
            if (attrs.HasFlag(ColumnAttrs.Default))
            {
                diag.Report(ErrorDescriptor.DroppedColumnDefault, field);
            }
            if (MigrationDeclaration.FindTypeOutsideDropped(type, dropped) is { } outside)
            {
                diag.Report(ErrorDescriptor.DroppedColumnTypeOutsideDropped, (field, outside));
            }
        }
    }

    // A column that `[Outbox]` declares (with no field in the source)
    public ColumnDeclaration(
        string tableName,
        int index,
        string name,
        ITypeSymbol type,
        ColumnAttrs attrs,
        OutboxColumnAttr? outboxAttr,
        ISymbol location,
        DiagReporter diag
    )
        : base(name, TypeUse.Parse(location, type, diag))
    {
        FullTableName = tableName;
        ColumnIndex = index;
        Attrs = new(
            attrs == ColumnAttrs.UnSet
                ? ImmutableArray<ColumnAttr>.Empty
                : ImmutableArray.Create(new ColumnAttr(attrs))
        );
        Indexes = new(ImmutableArray<TableIndex>.Empty);
        OutboxAttrs = new(
            outboxAttr is null
                ? ImmutableArray<OutboxColumnAttr>.Empty
                : ImmutableArray.Create(outboxAttr)
        );
        IsEquatable = ColumnTypeValidation.IsEquatable(type);
    }

    public ColumnAttrs GetAttrs(TableAccessor tableAccessor) =>
        CombineColumnAttrs(Attrs.Where(x => x.Table == null || x.Table == tableAccessor.Name));

    // For the `TableDesc` constructor.
    public string GenerateColumnDef() =>
        $"new (nameof({Identifier}), BSATN.{Identifier}{TypeUse.BsatnFieldSuffix}.GetAlgebraicType(registrar))";
}

record Scheduled(string ReducerName, int ScheduledAtColumn);

record TableAccessor
{
    public readonly string Name;
    public readonly string? CanonicalName;
    public readonly bool IsPublic;
    public readonly bool IsEvent;
    public readonly TableCachePolicy CachePolicy;
    public readonly Scheduled? Scheduled;

    /// <summary>Whether the table declares an <c>Outbox</c>, even an invalid one.</summary>
    public readonly bool IsOutbox;

    /// <summary>The resolved outbox, or null if there is none or it has errors.</summary>
    public readonly OutboxInfo? Outbox;

    public string Identifier => EscapeIdentifier(Name);

    public TableAccessor(TableDeclaration table, AttributeData data, DiagReporter diag)
    {
        if (data.AttributeClass?.ToString() == typeof(OutboxAttribute).FullName)
        {
            var outbox = data.ParseAs<OutboxAttribute>();
            Name = outbox.Accessor ?? table.ShortName;
            CanonicalName = outbox.Name;
            IsPublic = outbox.Public;
            IsOutbox = true;
            // Without generated columns, it already has an error, and no columns to check.
            if (table.HasGeneratedColumns && data.GetTypeArgument("reducer") is { } outboxReducer)
            {
                Outbox = ResolveOutbox(table, outboxReducer, scheduled: false, data, diag);
            }
            return;
        }

        var attr = data.ParseAs<TableAttribute>();

        Name = attr.Accessor ?? table.ShortName;
        CanonicalName = attr.Name;
        IsPublic = attr.Public;
        IsEvent = attr.Event;
        CachePolicy = attr.CachePolicy;
        if (table.isDropped && attr.Scheduled is not null)
        {
            diag.Report(ErrorDescriptor.DroppedTableScheduled, (data, Name));
        }
        else if (
            attr.Scheduled is { } reducer
            && table.GetColumnIndex(data, attr.ScheduledAt, diag) is { } scheduledAtIndex
        )
        {
            try
            {
                Scheduled = new(reducer, scheduledAtIndex);
                if (
                    table.GetPrimaryKey(this) is not { } pk
                    || table.Members[pk].Type.Name != "ulong"
                )
                {
                    throw new InvalidOperationException(
                        $"{Name} is a scheduled table but doesn't have a primary key of type `ulong`."
                    );
                }
                if (
                    table.Members[Scheduled.ScheduledAtColumn].Type.Name != "SpacetimeDB.ScheduleAt"
                )
                {
                    throw new InvalidOperationException(
                        $"{Name}.{attr.ScheduledAt} is marked with `ScheduledAt`, but doesn't have the expected type `SpacetimeDB.ScheduleAt`."
                    );
                }
            }
            catch (Exception e)
            {
                diag.Report(ErrorDescriptor.InvalidScheduledDeclaration, (data, e.Message));
            }
        }

        if (data.GetTypeArgument(nameof(TableAttribute.Outbox)) is { } receiver)
        {
            IsOutbox = true;
            Outbox = ResolveOutbox(table, receiver, attr.Scheduled is not null, data, diag);
        }
    }

    /// <summary>Whether a type is a reducer's marker class from receiver bindings.</summary>
    public static bool IsReceiver(INamedTypeSymbol type) =>
        type.AllInterfaces.Any(i => i.ToString() == "SpacetimeDB.Internal.IOutboxReceiver");

    /// <summary>A receiver marker class's fields: one per reducer parameter, in order.</summary>
    public static IEnumerable<IFieldSymbol> ReceiverParameters(INamedTypeSymbol receiver) =>
        receiver
            .GetMembers()
            .OfType<IFieldSymbol>()
            .Where(f => !f.IsConst && !f.IsStatic && !f.IsImplicitlyDeclared);

    /// <summary>
    /// Validates an outbox table against its receiver reducer's marker class from receiver
    /// bindings, and matches the reducer's parameters to columns. Reports every problem.
    /// </summary>
    private OutboxInfo? ResolveOutbox(
        TableDeclaration table,
        INamedTypeSymbol receiver,
        bool scheduled,
        AttributeData data,
        DiagReporter diag
    )
    {
        var errors = 0;
        void Error(string message)
        {
            errors++;
            diag.Report(ErrorDescriptor.InvalidOutboxDeclaration, (data, message));
        }

        string? Constant(string name) =>
            receiver.GetMembers(name).OfType<IFieldSymbol>().FirstOrDefault()
                is { IsConst: true, ConstantValue: string value }
                ? value
                : null;
        if (
            !IsReceiver(receiver)
            || Constant("ReducerName") is not { } reducerName
            || Constant("SignatureHash") is not { Length: 64 } signatureHash
            || !signatureHash.All(c => c is >= '0' and <= '9' or >= 'a' and <= 'f')
        )
        {
            Error(
                $"{Name}: Outbox type {receiver} is not a reducer from receiver bindings. Generate them with `spacetime generate --bindings module` and use one of their `Reducers` classes."
            );
            return null;
        }

        if (IsEvent)
        {
            Error($"{Name} is an outbox table, so it can't also be an event table.");
        }
        if (scheduled)
        {
            Error($"{Name} is an outbox table, so it can't also be a scheduled table.");
        }

        var primaryKey = table.GetPrimaryKey(this);
        if (
            primaryKey is not { } pk
            || table.Members[pk].Type.Name != "ulong"
            || !table.Members[pk].GetAttrs(this).HasFlag(ColumnAttrs.AutoInc)
        )
        {
            Error($"{Name} is an outbox table, so it needs a [PrimaryKey, AutoInc] ulong column.");
        }

        var identity = $"{SymbolToName(receiver.ContainingNamespace)}.Identity";
        var targets = table
            .Members.Where(m => m.OutboxAttrs.Any(a => a.Param is null && a.AppliesTo(Name)))
            .ToArray();
        if (targets.Length != 1)
        {
            Error(
                $"{Name} is an outbox table, so it needs exactly one [Target] column of type {identity}, but it has {targets.Length}."
            );
        }
        else if (targets[0].Type.Name != identity)
        {
            Error(
                $"{Name}.{targets[0].Name} is the [Target] column, so it must have type {identity}, not {targets[0].Type.Name}."
            );
        }

        var parameters = ReceiverParameters(receiver).ToArray();
        // The name each column answers to: its [Param] for this table, else its snake_case name.
        var columnNames = new string[table.Members.Length];
        for (var i = 0; i < columnNames.Length; i++)
        {
            var member = table.Members[i];
            var explicitNames = member
                .OutboxAttrs.Where(a => a.Param is not null && a.AppliesTo(Name))
                .Select(a => a.Param!)
                .Distinct()
                .ToArray();
            if (explicitNames.Length > 1)
            {
                Error(
                    $"{Name}.{member.Name} is marked with several [Param]s: {string.Join(", ", explicitNames.Select(n => $"\"{n}\""))}. Keep one."
                );
            }
            var explicitName = explicitNames.FirstOrDefault();
            if (explicitName is not null && parameters.All(p => p.Name != explicitName))
            {
                Error(
                    $"{Name}.{member.Name} is marked [Param(\"{explicitName}\")], but {reducerName} has no parameter named `{explicitName}`."
                );
            }
            columnNames[i] = explicitName ?? SnakeCase(member.Name);
        }

        var argColumns = ImmutableArray.CreateBuilder<int>();
        foreach (var parameter in parameters)
        {
            var matches = Enumerable
                .Range(0, columnNames.Length)
                .Where(i => columnNames[i] == parameter.Name)
                .ToArray();
            var parameterType = SymbolToName(parameter.Type);
            if (matches.Length == 0)
            {
                Error(
                    $"{Name} has no column for parameter `{parameter.Name}` of {reducerName}. Add a column named like it, or mark one with [Param(\"{parameter.Name}\")]."
                );
            }
            else if (matches.Length > 1)
            {
                Error(
                    $"{Name} has several columns for parameter `{parameter.Name}` of {reducerName}: {string.Join(", ", matches.Select(i => table.Members[i].Name))}."
                );
            }
            else if (table.Members[matches[0]] is var column && column.Type.Name != parameterType)
            {
                Error(
                    $"{Name}.{column.Name} has type {column.Type.Name}, but parameter `{parameter.Name}` of {reducerName} has type {parameterType}."
                );
            }
            else
            {
                argColumns.Add(matches[0]);
            }
        }

        return errors == 0
            ? new(reducerName, signatureHash, targets[0].ColumnIndex, new(argColumns.ToImmutable()))
            : null;
    }
}

enum TableIndexType
{
    BTree,
    Direct,
}

/// <summary>
/// Represents an index on a database table accessor, used to optimize queries.
/// Supports B-tree and direct indexing.
/// </summary>
record TableIndex
{
    public readonly EquatableArray<ColumnRef> Columns;
    public readonly string? Table;
    public readonly string AccessorName;
    public readonly string? CanonicalName;
    public readonly TableIndexType Type;

    public string AccessorIdentifier => EscapeIdentifier(AccessorName);

    // See: bindings_sys::index_id_from_name for documentation of this format.
    // Guaranteed not to contain quotes, so does not need to be escaped when embedded in a string.
    private readonly string StandardNameSuffix;

    /// <summary>
    /// Primary constructor that initializes all fields.
    /// Other constructors delegate to this one to avoid code duplication.
    /// </summary>
    /// <param name="accessorName">Name to use when accessing this index. If null, will be generated from column names.</param>
    /// <param name="canonicalName">Explicit canonical name override for this index, if any.</param>
    /// <param name="columns">The columns that make up this index.</param>
    /// <param name="tableName">The name of the table this index belongs to, if any.</param>
    /// <param name="type">The index algorithm.</param>
    private TableIndex(
        string? accessorName,
        string? canonicalName,
        ImmutableArray<ColumnRef> columns,
        string? tableName,
        TableIndexType type
    )
    {
        Columns = new(columns);
        Table = tableName;
        var columnNames = string.Join("_", columns.Select(c => c.Name));
        AccessorName = accessorName ?? columnNames;
        CanonicalName = canonicalName;
        Type = type;
        StandardNameSuffix = $"_{columnNames}_idx_{Type.ToString().ToLowerInvariant()}";
    }

    /// <summary>
    /// Creates a B-tree index on a single column with auto-generated name.
    /// </summary>
    /// <param name="col">The column to index.</param>
    public TableIndex(ColumnRef col)
        : this(
            null,
            null,
            ImmutableArray.Create(col),
            null,
            TableIndexType.BTree // this might become hash in the future
        ) { }

    /// <summary>
    /// Creates an index with the given attribute and columns.
    /// Used internally by other constructors that parse attributes.
    /// </summary>
    private TableIndex(
        global::SpacetimeDB.Index.BTreeAttribute attr,
        ImmutableArray<ColumnRef> columns
    )
        : this(attr.Accessor, attr.Name, columns, attr.Table, TableIndexType.BTree) { }

    /// <summary>
    /// Creates an index from a table declaration and attribute data.
    /// Validates the index configuration and reports any errors through the diag reporter.
    /// </summary>
    private TableIndex(
        TableDeclaration table,
        global::SpacetimeDB.Index.BTreeAttribute attr,
        AttributeData data,
        DiagReporter diag
    )
        : this(
            attr,
            attr.Columns.Select(name => new ColumnRef(
                    table.GetColumnIndex(data, name, diag) ?? -1,
                    name
                ))
                .Where(c => c.Index != -1)
                .ToImmutableArray()
        )
    {
        if (string.IsNullOrWhiteSpace(attr.Accessor))
        {
            diag.Report(ErrorDescriptor.TableLevelIndexMissingAccessor, data);
        }

        if (attr.Columns.Length == 0)
        {
            diag.Report(ErrorDescriptor.EmptyIndexColumns, data);
        }
    }

    /// <summary>
    /// Creates an index by parsing attribute data from a table declaration.
    /// </summary>
    public TableIndex(TableDeclaration table, AttributeData data, DiagReporter diag)
        : this(table, data.ParseAs<global::SpacetimeDB.Index.BTreeAttribute>(), data, diag) { }

    /// <summary>
    /// Creates an index for a single column with attribute data.
    /// Validates that no additional columns were specified in the attribute.
    /// </summary>
    private TableIndex(
        ColumnRef column,
        global::SpacetimeDB.Index.BTreeAttribute attr,
        AttributeData data,
        DiagReporter diag
    )
        : this(attr, ImmutableArray.Create(column))
    {
        if (attr.Columns.Length != 0)
        {
            diag.Report(ErrorDescriptor.UnexpectedIndexColumns, data);
        }
    }

    /// <summary>
    /// Creates an index for a single column by parsing attribute data.
    /// </summary>
    public TableIndex(ColumnRef col, AttributeData data, DiagReporter diag)
        : this(col, data.ParseAs<global::SpacetimeDB.Index.BTreeAttribute>(), data, diag) { }

    public TableIndex(global::SpacetimeDB.Index.DirectAttribute attr, ColumnRef col)
        : this(
            attr.Accessor,
            attr.Name,
            ImmutableArray.Create(col),
            attr.Table,
            TableIndexType.Direct
        ) { }

    // `FullName` and Roslyn have different ways of representing nested types in full names -
    // one uses a `Parent+Child` syntax, the other uses `Parent.Child`.
    // Manually fixup one to the other.
    private static readonly string BTreeAttrName =
        typeof(global::SpacetimeDB.Index.BTreeAttribute).FullName.Replace('+', '.');

    private static readonly string DirectAttrName =
        typeof(global::SpacetimeDB.Index.DirectAttribute).FullName.Replace('+', '.');

    public static bool CanParse(AttributeData data) =>
        data.AttributeClass?.ToString() == BTreeAttrName;

    public static bool IsDirectAttribute(AttributeData data) =>
        data.AttributeClass?.ToString() == DirectAttrName;

    public bool AppliesTo(TableAccessor table) => Table is null || Table == table.Name;

    public bool IndexesOnly(int column) =>
        Columns.Array.Length == 1 && Columns.Array[0].Index == column;

    public string GenerateIndexDef(TableAccessor tableAccessor)
    {
        var columns =
            Type == TableIndexType.Direct
                ? $"{Columns.Array[0].Index}"
                : $"[{string.Join(", ", Columns.Select(c => c.Index))}]";
        return $$"""
            new(
                SourceName: "{{StandardIndexName(tableAccessor)}}",
                AccessorName: "{{AccessorName}}",
                Algorithm: new SpacetimeDB.Internal.RawIndexAlgorithm.{{Type}}({{columns}})
            )
            """;
    }

    public string StandardIndexName(TableAccessor tableAccessor) =>
        tableAccessor.Name + StandardNameSuffix;
}

/// <summary>
/// Represents a table declaration in a module.
/// Handles table metadata, accessors, indexes, and column declarations for code generation.
/// </summary>
record TableDeclaration : BaseTypeDeclaration<ColumnDeclaration>
{
    public readonly Accessibility Visibility;
    public readonly EquatableArray<TableAccessor> TableAccessors;
    public readonly EquatableArray<TableIndex> Indexes;

    public readonly bool HasGeneratedColumns; // Whether `[Outbox]` declares the columns

    /// <summary>Whether this is one of a migration's dropped tables, not a table of the module.</summary>
    public readonly bool isDropped;

    /// <summary>
    /// Whether this is declared in a migration, so it's not a table of the module: either one of
    /// its dropped tables, or a table outside Dropped, which is reported.
    /// </summary>
    public readonly bool isInMigration;

    /// <summary>The migration's Dropped class, for a dropped table.</summary>
    private readonly Scope? droppedScope;

    /// <summary>The full name of the migration class, for a dropped table.</summary>
    private readonly string? droppedMigration;

    private readonly bool isRowStruct;
    private readonly string assemblyIdentity;
    private readonly bool sharedContexts;
    private readonly bool managedAccess;
    private readonly string handlesNamespace;

    private string TableHandlesNamespace => handlesNamespace + ".TableHandles";
    private string ViewHandlesNamespace => handlesNamespace + ".ViewHandles";

    private string LookupName(string localName) =>
        sharedContexts
            ? $"global::SpacetimeDB.Internal.Module.ResolveName({SymbolDisplay.FormatLiteral(assemblyIdentity, true)}, {SymbolDisplay.FormatLiteral(localName, true)})"
            : SymbolDisplay.FormatLiteral(localName, true);

    private string HandleLookupName(string localName) =>
        sharedContexts
            ? $"global::SpacetimeDB.Internal.Module.ResolveName(instanceId, {SymbolDisplay.FormatLiteral(localName, true)})"
            : LookupName(localName);

    private string HandleCache(string typeName) =>
        $$"""
            private static readonly {{typeName}}?[] __instances = new {{typeName}}?[global::SpacetimeDB.Internal.Module.InstanceCount];
            private readonly int __instanceId;
            static {{typeName}}() { }

            [global::System.Runtime.CompilerServices.MethodImpl(global::System.Runtime.CompilerServices.MethodImplOptions.AggressiveInlining)]
            public static {{typeName}} __GetInstance(int contextInstance) =>
                __instances[contextInstance] ??= __CreateInstance(contextInstance);

            private static {{typeName}} __CreateInstance(int contextInstance)
            {
                var instanceId = global::SpacetimeDB.Internal.Module.ResolveInstance(contextInstance, {{SymbolDisplay.FormatLiteral(
                assemblyIdentity,
                true
            )}});
                return __instances[instanceId] ??= new(instanceId);
            }
            """;

    private string IndexInstanceCache(string typeName, string identifier) =>
        sharedContexts && !managedAccess
            ? $$"""
                private {{typeName}}? __{{identifier.TrimStart('@')}};
                """
            : "";

    private string IndexInstance(
        string identifier,
        bool writable = false,
        bool primaryKey = false
    ) =>
        managedAccess ? "new(__access)"
        : sharedContexts
            ? writable
                    ? $"__state.__index_{identifier.TrimStart('@')} ??= new(__state.InstanceId{(primaryKey ? ", __state" : "")})"
                : $"__{identifier.TrimStart('@')} ??= new(__instanceId)"
        : "new()";

    private IEnumerable<string> WritableIndexCaches(TableAccessor table)
    {
        foreach (var (_, index) in GetUniqueIndexes(table).Where(u => u.Constraint.Col.IsEquatable))
        {
            var identifier = index.AccessorIdentifier;
            yield return $"internal {identifier}UniqueIndex? __index_{identifier.TrimStart('@')};";
        }
        foreach (var index in GetNonUniqueIndexes(table).Where(i => i.AccessorName.Length != 0))
        {
            var identifier = index.AccessorIdentifier;
            yield return $"internal {identifier}Index? __index_{identifier.TrimStart('@')};";
        }
    }

    private string ManagedIndexConstructor(string typeName, string name) =>
        managedAccess
            ? $"internal {typeName}(global::SpacetimeDB.Internal.TableAccessor accessor) : base(accessor, {SymbolDisplay.FormatLiteral(name, true)}) {{ }}"
            : "";

    // Generated next to `Find` for the same reason `Find` is: `Row?` means `Nullable<Row>` for
    // struct rows and a nullable reference for class rows, so each needs its own body.
    private string UniqueIndexLookupMethods(string globalName, string keyType) =>
        (
            isRowStruct
                ? $$"""
                    public bool TryFind({{keyType}} key, out {{globalName}} row)
                    {
                        var found = FindSingle(key);
                        row = found.GetValueOrDefault();
                        return found.HasValue;
                    }
                    """
                : $$"""
                    public bool TryFind({{keyType}} key, [global::System.Diagnostics.CodeAnalysis.MaybeNullWhen(false)] out {{globalName}} row)
                    {
                        row = FindSingle(key);
                        return row is not null;
                    }
                    """
        ) + $"\npublic bool Contains({keyType} key) => FindSingle(key) is not null;";

    private string ManagedTableAccess(string name, string owner = "db") =>
        managedAccess
            ? $"new global::SpacetimeDB.Internal.TableAccessor({owner}, {SymbolDisplay.FormatLiteral(assemblyIdentity, true)}, {SymbolDisplay.FormatLiteral(name, true)})"
            : "";

    public int? GetColumnIndex(AttributeData attrContext, string name, DiagReporter diag)
    {
        var index = Members
            .Select((col, i) => (col, i))
            .FirstOrDefault(pair => pair.col.Name == name);
        if (index.col is null)
        {
            diag.Report(ErrorDescriptor.UnknownColumn, (attrContext, name, ShortName));
            return null;
        }
        return index.i;
    }

    public TableDeclaration(GeneratorAttributeSyntaxContext context, DiagReporter diag)
        : base(context, diag)
    {
        var typeSyntax = (TypeDeclarationSyntax)context.TargetNode;

        var compilation = context.SemanticModel.Compilation;
        assemblyIdentity = compilation.Assembly.Identity.ToString();
        sharedContexts = Module.UsesSharedContexts(compilation);
        managedAccess = Module.UsesManagedAccess(compilation);
        handlesNamespace = sharedContexts
            ? Module.AssemblyNamespace(compilation.Assembly)
            : "SpacetimeDB.Internal";

        isRowStruct = ((INamedTypeSymbol)context.TargetSymbol).IsValueType;
        if (MigrationDeclaration.GetDropped(context.TargetSymbol) is { } dropped)
        {
            isDropped = true;
            isInMigration = true;
            droppedMigration = SymbolToName(dropped.ContainingType);
            // The handle goes in the Dropped class, however deep the table is nested in it.
            droppedScope = new Scope(
                typeSyntax
                    .Ancestors()
                    .OfType<TypeDeclarationSyntax>()
                    .First(declaration =>
                        SymbolEqualityComparer.Default.Equals(
                            context.SemanticModel.GetDeclaredSymbol(declaration),
                            dropped
                        )
                    )
            );
        }
        else if (MigrationDeclaration.GetMigration(context.TargetSymbol) is { } migration)
        {
            isInMigration = true;
            diag.Report(
                ErrorDescriptor.TableInMigrationOutsideDropped,
                ((INamedTypeSymbol)context.TargetSymbol, migration)
            );
        }

        if (Kind is TypeKind.Sum)
        {
            diag.Report(ErrorDescriptor.TableTaggedEnum, typeSyntax);
        }

        var container = context.TargetSymbol;
        Visibility = container.DeclaredAccessibility;
        while (container != null)
        {
            switch (container.DeclaredAccessibility)
            {
                case Accessibility.ProtectedAndInternal:
                case Accessibility.NotApplicable:
                case Accessibility.Internal:
                case Accessibility.Public:
                    if (Visibility < container.DeclaredAccessibility)
                    {
                        Visibility = container.DeclaredAccessibility;
                    }
                    break;
                default:
                    diag.Report(ErrorDescriptor.InvalidTableVisibility, typeSyntax);
                    throw new Exception(
                        "Table row type visibility must be public or internal, including containing types."
                    );
            }

            container = container.ContainingType;
        }

        var outbox = context.Attributes.FirstOrDefault(a =>
            a.AttributeClass?.ToString() == typeof(OutboxAttribute).FullName
        );
        if (outbox is not null)
        {
            if (Members.Length != 0)
            {
                diag.Report(
                    ErrorDescriptor.InvalidOutboxDeclaration,
                    (
                        outbox,
                        $"{ShortName} has [Outbox], which declares its columns, so it can't declare fields. Remove them, or declare it with [Table(Outbox = ...)] instead."
                    )
                );
            }
            else if (
                outbox.GetTypeArgument("reducer") is { } receiver
                && GenerateOutboxColumns(
                    (INamedTypeSymbol)context.TargetSymbol,
                    receiver,
                    outbox,
                    compilation,
                    diag
                )
                    is { } columns
            )
            {
                Members = new(columns);
                HasGeneratedColumns = true;
            }
        }

        TableAccessors = new(
            context.Attributes.Select(a => new TableAccessor(this, a, diag)).ToImmutableArray()
        );
        foreach (var member in Members)
        {
            foreach (var attr in member.OutboxAttrs)
            {
                if (!TableAccessors.Any(t => t.IsOutbox && attr.AppliesTo(t.Name)))
                {
                    diag.Report(
                        ErrorDescriptor.OutboxAttributeWithoutOutbox,
                        (
                            ((INamedTypeSymbol)context.TargetSymbol)
                                .GetMembers(member.Name)
                                .OfType<IFieldSymbol>()
                                .First(),
                            attr.Param is null ? "Target" : "Param"
                        )
                    );
                }
            }
        }
        var tableIndexes = context
            .TargetSymbol.GetAttributes()
            .Where(TableIndex.CanParse)
            .Select(a => new TableIndex(this, a, diag))
            .ToImmutableArray();
        Indexes = new(
            tableIndexes.AddRange(
                ParseDirectIndexes((INamedTypeSymbol)context.TargetSymbol, tableIndexes, diag)
            )
        );
        if (sharedContexts)
        {
            ValidateGeneratedNames(diag, typeSyntax.GetLocation());
        }
    }

    private IEnumerable<TableIndex> ParseDirectIndexes(
        INamedTypeSymbol row,
        ImmutableArray<TableIndex> tableIndexes,
        DiagReporter diag
    )
    {
        foreach (var field in row.GetMembers().OfType<IFieldSymbol>())
        {
            var attributes = field.GetAttributes().Where(TableIndex.IsDirectAttribute).ToArray();
            if (attributes.Length == 0)
            {
                continue;
            }
            var column = Members.FirstOrDefault(col => col.Name == field.Name);
            var indexedTables = new HashSet<string>();
            foreach (var data in attributes)
            {
                void Error(string message) =>
                    diag.Report(ErrorDescriptor.InvalidDirectIndex, (data, message));

                if (column is null)
                {
                    Error(
                        $"A direct index must be declared on a table column. '{field.Name}' is not a table column."
                    );
                    continue;
                }
                if (
                    field.Type.SpecialType
                    is not (
                        SpecialType.System_Byte
                        or SpecialType.System_UInt16
                        or SpecialType.System_UInt32
                        or SpecialType.System_UInt64
                    )
                )
                {
                    Error(
                        $"A direct index requires a byte, ushort, uint, or ulong column. '{field.Name}' has type '{field.Type}'."
                    );
                    continue;
                }

                var attr = data.ParseAs<global::SpacetimeDB.Index.DirectAttribute>();
                if (
                    attr.Accessor is { } accessor
                    && (
                        !SyntaxFacts.IsValidIdentifier(accessor)
                        || accessor.StartsWith("@", StringComparison.Ordinal)
                    )
                )
                {
                    Error($"The direct index accessor '{accessor}' must be a C# identifier.");
                    continue;
                }
                var index = new TableIndex(attr, new ColumnRef(column.ColumnIndex, column.Name));
                var tables = TableAccessors.Where(index.AppliesTo).ToArray();
                if (tables.Length == 0)
                {
                    Error(
                        $"Unknown table accessor '{attr.Table}' for the direct index on '{field.Name}'."
                    );
                    continue;
                }
                if (!string.IsNullOrEmpty(attr.Name) && tables.Length > 1)
                {
                    Error(
                        $"Specify Table when setting Name on the direct index on '{field.Name}' for a row shared by multiple tables."
                    );
                    continue;
                }

                var valid = true;
                foreach (var table in tables)
                {
                    var target = $"'{table.Name}.{field.Name}'";
                    if (!column.GetAttrs(table).HasFlag(ColumnAttrs.Unique))
                    {
                        Error($"A direct index requires [PrimaryKey] or [Unique] on {target}.");
                    }
                    else if (table.CachePolicy != TableCachePolicy.RequiredInMemory)
                    {
                        Error(
                            $"A direct index on {target} requires CachePolicy = RequiredInMemory."
                        );
                    }
                    else if (
                        tableIndexes
                            .Concat(column.Indexes)
                            .Any(i => i.AppliesTo(table) && i.IndexesOnly(column.ColumnIndex))
                    )
                    {
                        Error(
                            $"Replace the single-column B-tree index on {target} with the direct index."
                        );
                    }
                    else if (indexedTables.Contains(table.Name))
                    {
                        Error($"Only one direct index can be declared on {target}.");
                    }
                    else
                    {
                        continue;
                    }
                    valid = false;
                }
                if (valid)
                {
                    indexedTables.UnionWith(tables.Select(table => table.Name));
                    yield return index;
                }
            }
        }
    }

    /// <summary>
    /// The columns of an <c>[Outbox]</c> table: <c>MsgId</c>, <c>Target</c>, and each of the
    /// receiver's parameters in Pascal case, marked <c>[Param]</c> with the parameter's name.
    /// Null, after reporting it, if a column can't have its name.
    /// </summary>
    private ImmutableArray<ColumnDeclaration>? GenerateOutboxColumns(
        INamedTypeSymbol row,
        INamedTypeSymbol receiver,
        AttributeData outbox,
        Compilation compilation,
        DiagReporter diag
    )
    {
        // An invalid receiver gets no columns; the outbox validation reports it.
        if (
            !TableAccessor.IsReceiver(receiver)
            || receiver.ContainingNamespace.GetTypeMembers("Identity").FirstOrDefault()
                is not { } identity
        )
        {
            return ImmutableArray<ColumnDeclaration>.Empty;
        }

        var columns = ImmutableArray.CreateBuilder<ColumnDeclaration>();
        // C# forbids a field named like its struct or like another member, and the serializer
        // generates some of those.
        var taken = new HashSet<string>(GeneratedMemberNames) { row.Name };
        bool TryAdd(
            string name,
            ITypeSymbol type,
            ColumnAttrs attrs,
            OutboxColumnAttr? outboxAttr,
            ISymbol location,
            string? parameter
        )
        {
            if (taken.Add(name))
            {
                columns.Add(
                    new(FullName, columns.Count, name, type, attrs, outboxAttr, location, diag)
                );
                return true;
            }
            var forParameter = parameter is null
                ? ""
                : $" for parameter `{parameter}` of {receiver.Name}";
            diag.Report(
                ErrorDescriptor.InvalidOutboxDeclaration,
                (
                    outbox,
                    $"[Outbox] can't name a column {name}{forParameter}, because {row.Name} already uses that name. Declare the outbox table with [Table(Outbox = ...)] instead, and give the columns other names."
                )
            );
            return false;
        }

        if (
            !TryAdd(
                "MsgId",
                compilation.GetSpecialType(SpecialType.System_UInt64),
                ColumnAttrs.PrimaryKeyAuto,
                null,
                row,
                null
            ) || !TryAdd("Target", identity, ColumnAttrs.UnSet, new(null, null), row, null)
        )
        {
            return null;
        }
        foreach (var parameter in TableAccessor.ReceiverParameters(receiver))
        {
            var name = string.Concat(
                parameter
                    .Name.Split('_')
                    .Where(part => part.Length != 0)
                    .Select(part => char.ToUpperInvariant(part[0]) + part[1..])
            );
            if (
                !TryAdd(
                    name,
                    parameter.Type,
                    ColumnAttrs.UnSet,
                    new(null, parameter.Name),
                    parameter,
                    parameter.Name
                )
            )
            {
                return null;
            }
        }
        return columns.ToImmutable();
    }

    /// <summary>The row type's BSATN code, plus the fields of an <c>[Outbox]</c> table.</summary>
    public Scope.Extensions ToRowExtensions()
    {
        var extensions = ToExtensions();
        if (HasGeneratedColumns)
        {
            extensions.Contents.Insert(
                0,
                string.Concat(Members.Select(c => $"public {c.Type.Name} {c.Identifier};\n"))
            );
        }
        return extensions;
    }

    private void ValidateGeneratedNames(DiagReporter diag, Location location)
    {
        var names = new GeneratedNames(
            (scope, name, first, second) =>
                diag.Report(
                    ErrorDescriptor.GeneratedNameCollision,
                    (location, scope, name, first, second)
                )
        );
        foreach (var table in TableAccessors)
        {
            var owner = $"table '{table.Name}' on '{FullName}'";
            var writable = $"{TableHandlesNamespace}.{table.Name}";
            var readOnly = $"{ViewHandlesNamespace}.{table.Name}ReadOnly";
            names.Add(writable, table.Identifier, "enclosing table handle");
            names.Add(readOnly, table.Identifier + "ReadOnly", "enclosing read-only handle");
            foreach (
                var member in new[]
                {
                    "LookupName",
                    "ReadGenFields",
                    "MakeTableDesc",
                    "MakeScheduleDesc",
                    "Count",
                    "Iter",
                    "Insert",
                    "Delete",
                    "Clear",
                    "__access",
                    "__GetInstance",
                    "__CreateInstance",
                    "__instances",
                    "__instanceId",
                    "__state",
                    "__InstanceState",
                }
            )
                names.Add(writable, member, "generated table member");
            foreach (
                var member in new[]
                {
                    "__access",
                    "__GetInstance",
                    "__CreateInstance",
                    "__instances",
                    "__instanceId",
                    "Count",
                    "Iter",
                }
            )
                names.Add(readOnly, member, "generated read-only table member");
            if (table.IsOutbox)
            {
                names.Add(writable, "__ReadOnly", "generated outbox member");
                names.Add(writable + ".__InstanceState", "__readOnly", "generated outbox member");
            }

            void Index(string identifier, bool unique, string contributor)
            {
                foreach (var scope in new[] { writable, readOnly })
                {
                    names.Add(scope, identifier, contributor);
                    names.Add(
                        scope == writable ? writable + ".__InstanceState" : scope,
                        (scope == writable ? "__index_" : "__") + identifier.TrimStart('@'),
                        $"cache field for {contributor}"
                    );
                    names.Add(
                        scope,
                        identifier + (unique && scope == writable ? "UniqueIndex" : "Index"),
                        $"index type for {contributor}"
                    );
                }
            }
            foreach (
                var (constraint, index) in GetUniqueIndexes(table)
                    .Where(u => u.Constraint.Col.IsEquatable)
            )
                Index(
                    index.AccessorIdentifier,
                    true,
                    $"unique column '{constraint.Col.Name}' of {owner}"
                );
            foreach (var index in GetNonUniqueIndexes(table).Where(i => i.AccessorName.Length != 0))
                Index(index.AccessorIdentifier, false, $"index '{index.AccessorName}' of {owner}");

            foreach (var container in new[] { "Tables", "ReadOnlyTables", "Queries" })
                if (table.Name == container || table.Name == "__owner")
                {
                    names.Add(container, table.Identifier, "generated descriptor member");
                }

            foreach (var container in new[] { "Tables", "ReadOnlyTables", "Queries" })
                names.Add(container, table.Identifier, owner);
            foreach (var container in new[] { "Tables", "ReadOnlyTables" })
            {
                if (table.Name == "__instanceId")
                {
                    names.Add(container, "__instanceId", "generated instance field");
                }
            }
            if (table.Name is "GetType" or "ToString" or "Equals" or "GetHashCode")
            {
                diag.Report(
                    ErrorDescriptor.GeneratedNameCollision,
                    (
                        location,
                        "context database/query receiver",
                        table.Name,
                        "existing receiver member",
                        owner
                    )
                );
            }

            var cols = table.Identifier + "Cols";
            names.Add(cols, cols, "enclosing query columns type");
            foreach (var column in Members)
                names.Add(cols, column.Identifier, $"column '{column.Name}' of {owner}");
            var ixCols = table.Identifier + "IxCols";
            names.Add(ixCols, ixCols, "enclosing indexed query columns type");
            var indexedPositions = new HashSet<int>(
                GetConstraints(table, ColumnAttrs.PrimaryKey | ColumnAttrs.Unique)
                    .Select(c => c.Pos)
            );
            foreach (var index in GetIndexes(table))
            foreach (var column in index.Columns.Array)
                indexedPositions.Add(column.Index);
            foreach (var position in indexedPositions)
            {
                var column = Members[position];
                names.Add(ixCols, column.Identifier, $"indexed column '{column.Name}' of {owner}");
            }
        }
    }

    protected override ColumnDeclaration ConvertMember(
        int index,
        IFieldSymbol field,
        DiagReporter diag
    ) => new(FullName, index, field, diag);

    public IEnumerable<string> GenerateTableAccessorFilters(TableAccessor tableAccessor)
    {
        var vis = SyntaxFacts.GetText(Visibility);
        var globalName = $"global::{FullName}";

        var uniqueIndexBase =
            "global::SpacetimeDB.Internal." + (isRowStruct ? "UniqueIndex" : "RefUniqueIndex");

        foreach (var (ct, index) in GetUniqueIndexes(tableAccessor))
        {
            var f = ct.Col;
            if (!f.IsEquatable)
            {
                // Skip - we already emitted diagnostic for this during parsing, and generated code would
                // only produce a lot of noisy typechecking errors.
                continue;
            }
            var identifier = index.AccessorIdentifier;
            var standardIndexName = index.StandardIndexName(tableAccessor);
            var primaryKey = ct.Attr.HasFlag(ColumnAttrs.PrimaryKey);
            var instanceTable = sharedContexts && !managedAccess && primaryKey;
            var updateMethod = primaryKey
                ? $"public {globalName} Update({globalName} row) => DoUpdate(row{(instanceTable ? ", __table" : "")});"
                : "";
            yield return $$"""
                {{vis}} sealed class {{identifier}}UniqueIndex : {{uniqueIndexBase}}<{{tableAccessor.Identifier}}, {{globalName}}, {{f.Type.Name}}, {{f.Type.BSATNName}}> {
                    {{(instanceTable ? "private readonly global::SpacetimeDB.Internal.TableHandle __table;" : "")}}
                    {{(managedAccess ? ManagedIndexConstructor(identifier + "UniqueIndex", standardIndexName) : $"internal {identifier}UniqueIndex({(sharedContexts ? "int instanceId" + (instanceTable ? ", global::SpacetimeDB.Internal.TableHandle table" : "") : "")}) : base({HandleLookupName(standardIndexName)}) {{ {(instanceTable ? "__table = table;" : "")} }}")}}
                    // Important: don't move this to the base class.
                    // C# generics don't play well with nullable types and can't accept both struct-type-based and class-type-based
                    // `globalName` in one generic definition, leading to buggy `Row?` expansion for either one or another.
                    public {{globalName}}? Find({{f.Type.Name}} key) => FindSingle(key);
                    {{UniqueIndexLookupMethods(globalName, f.Type.Name)}}
                    {{updateMethod}}
                }
                {{vis}} {{identifier}}UniqueIndex {{identifier}} => {{IndexInstance(
                    identifier, writable: true, primaryKey: primaryKey
                )}};
                """;
        }

        foreach (var index in GetNonUniqueIndexes(tableAccessor))
        {
            var name = index.AccessorName;
            var identifierName = index.AccessorIdentifier;

            // Skip bad declarations. Empty name means no columns, which we have already reported with a meaningful error.
            // Emitting this will result in further compilation errors due to missing property name.
            if (name == "")
            {
                continue;
            }

            var members = index.Columns.Select(c => Members[c.Index]).ToArray();
            var standardIndexName = index.StandardIndexName(tableAccessor);

            yield return managedAccess
                ? $$"""
                    {{vis}} sealed class {{identifierName}}Index : SpacetimeDB.Internal.IndexBase<{{globalName}}> {
                        {{ManagedIndexConstructor(identifierName + "Index", standardIndexName)}}
                    """
                : $$"""
                    {{vis}} sealed class {{identifierName}}Index({{(sharedContexts ? "int instanceId" : "")}}) : SpacetimeDB.Internal.IndexBase<{{globalName}}>({{HandleLookupName(
                    standardIndexName
                )}}) {
                """;

            for (var n = 0; n < members.Length; n++)
            {
                var types = string.Join(
                    ", ",
                    members.Take(n + 1).Select(m => $"{m.Type.Name}, {m.Type.BSATNName}")
                );
                var scalars = members.Take(n).Select(m => $"{m.Type.Name} {m.Identifier}");
                var lastScalar = $"{members[n].Type.Name} {members[n].Identifier}";
                var lastBounds =
                    $"global::SpacetimeDB.Bound<{members[n].Type.Name}> {members[n].Identifier}";
                var argsScalar = string.Join(", ", scalars.Append(lastScalar));
                var argsBounds = string.Join(", ", scalars.Append(lastBounds));
                string argName;
                if (n > 0)
                {
                    argName = "f";
                    argsScalar = $"({argsScalar}) f";
                    argsBounds = $"({argsBounds}) f";
                }
                else
                {
                    argName = members[0].Identifier;
                }

                yield return $$"""
                        public IEnumerable<{{globalName}}> Filter({{argsScalar}}) =>
                            DoFilter(new SpacetimeDB.Internal.BTreeIndexBounds<{{types}}>({{argName}}));

                        public ulong Delete({{argsScalar}}) =>
                            DoDelete(new SpacetimeDB.Internal.BTreeIndexBounds<{{types}}>({{argName}}));

                        public IEnumerable<{{globalName}}> Filter({{argsBounds}}) =>
                            DoFilter(new SpacetimeDB.Internal.BTreeIndexBounds<{{types}}>({{argName}}));

                        public ulong Delete({{argsBounds}}) =>
                            DoDelete(new SpacetimeDB.Internal.BTreeIndexBounds<{{types}}>({{argName}}));
                    
                    """;
            }

            yield return $"}}\n {vis} {identifierName}Index {identifierName} => {IndexInstance(identifierName, writable: true)};\n";
        }
    }

    /// <param name="tableAccessor">The table accessor to generate the indexes for.</param>
    /// <param name="handleType">The read-only table handle the indexes belong to.</param>
    /// <param name="dropped">
    /// Whether the indexes belong to a dropped table. Those are only read by a migration, which
    /// runs in the root module, so they look up <c>dropped.</c> names, and each handle caches its
    /// indexes itself rather than per instance.
    /// </param>
    private IEnumerable<string> GenerateReadOnlyAccessorFilters(
        TableAccessor tableAccessor,
        string handleType,
        bool dropped = false
    )
    {
        var vis = SyntaxFacts.GetText(Visibility);
        var globalName = $"global::{FullName}";

        string Constructor(string typeName, string indexName) =>
            dropped
                ? $"internal {typeName}() : base({SymbolDisplay.FormatLiteral(DroppedPrefix + indexName, true)}) {{ }}"
            : managedAccess ? ManagedIndexConstructor(typeName, indexName)
            : $"internal {typeName}({(sharedContexts ? "int instanceId" : "")}) : base({HandleLookupName(indexName)}) {{ }}";
        // Constructing an index looks it up by name in the host, so a dropped handle keeps the ones
        // it has constructed, for migrations that look rows up in a loop.
        string Cache(string typeName, string identifier) =>
            dropped
                ? $"private {typeName}? {DroppedCacheField(identifier)};"
                : IndexInstanceCache(typeName, identifier);
        string Instance(string identifier) =>
            dropped ? $"{DroppedCacheField(identifier)} ??= new()" : IndexInstance(identifier);

        var uniqueIndexBase = isRowStruct
            ? "global::SpacetimeDB.Internal.ReadOnlyUniqueIndex"
            : "global::SpacetimeDB.Internal.ReadOnlyRefUniqueIndex";

        foreach (var (ct, index) in GetUniqueIndexes(tableAccessor))
        {
            var f = ct.Col;
            if (!f.IsEquatable)
            {
                continue;
            }

            var identifier = index.AccessorIdentifier;
            var standardIndexName = index.StandardIndexName(tableAccessor);

            yield return $$$"""
                public sealed class {{{identifier}}}Index
                    : {{{uniqueIndexBase}}}<
                          {{{handleType}}},
                          {{{globalName}}},
                          {{{f.Type.Name}}},
                          {{{f.Type.BSATNName}}}>
                {
                    {{{Constructor(identifier + "Index", standardIndexName)}}}

                    public {{{globalName}}}? Find({{{f.Type.Name}}} key) => FindSingle(key);
                    {{{UniqueIndexLookupMethods(globalName, f.Type.Name)}}}
                }

                {{{Cache(identifier + "Index", identifier)}}}
                public {{{identifier}}}Index {{{identifier}}} => {{{Instance(identifier)}}};
                """;
        }

        foreach (var index in GetNonUniqueIndexes(tableAccessor))
        {
            if (string.IsNullOrEmpty(index.AccessorName))
            {
                continue;
            }

            var members = index.Columns.Select(c => Members[c.Index]).ToArray();
            var standardIndexName = index.StandardIndexName(tableAccessor);
            var name = index.AccessorName;
            var identifierName = index.AccessorIdentifier;

            var blocks = new List<string>
            {
                $$$"""
                    public sealed class {{{identifierName}}}Index
                    : global::SpacetimeDB.Internal.ReadOnlyIndexBase<{{{globalName}}}>
                    {
                    {{{Constructor(identifierName + "Index", standardIndexName)}}}
                    """,
            };

            for (var n = 0; n < members.Length; n++)
            {
                var declaringMembers = members.Take(n + 1).ToArray();
                var types = string.Join(
                    ", ",
                    declaringMembers.Select(m => $"{m.Type.Name}, {m.Type.BSATNName}")
                );
                var scalarArgs = string.Join(
                    ", ",
                    declaringMembers.Select(m => $"{m.Type.Name} {m.Identifier}")
                );
                var boundsArgs = string.Join(
                    ", ",
                    declaringMembers
                        .Take(n)
                        .Select(m => $"{m.Type.Name} {m.Identifier}")
                        .Append(
                            $"global::SpacetimeDB.Bound<{declaringMembers[^1].Type.Name}> {declaringMembers[^1].Identifier}"
                        )
                );

                var ctorArg = n == 0 ? declaringMembers[0].Identifier : "f";

                if (n > 0)
                {
                    scalarArgs = $"({scalarArgs}) f";
                    boundsArgs = $"({boundsArgs}) f";
                }

                blocks.Add(
                    $$$"""
                    public IEnumerable<{{{globalName}}}> Filter({{{scalarArgs}}}) =>
                        DoFilter(new global::SpacetimeDB.Internal.BTreeIndexBounds<{{{types}}}>({{{ctorArg}}}));

                    public IEnumerable<{{{globalName}}}> Filter({{{boundsArgs}}}) =>
                        DoFilter(new global::SpacetimeDB.Internal.BTreeIndexBounds<{{{types}}}>({{{ctorArg}}}));
                    """
                );
            }

            blocks.Add(
                $"}}\n{Cache(identifierName + "Index", identifierName)}\n{vis} {identifierName}Index {identifierName} => {Instance(identifierName)};"
            );
            yield return string.Join("\n", blocks);
        }
    }

    /// <summary>
    /// Represents a generated accessor for a table, providing different access patterns
    /// and visibility levels for the underlying table data.
    /// </summary>
    /// <param name="TableAccessorName">Name of the generated accessor type</param>
    /// <param name="TableName">Fully qualified name of the table type</param>
    /// <param name="TableAccessor">C# source code for the accessor implementation</param>
    /// <param name="Getter">C# property getter for accessing the accessor</param>
    /// <param name="DescriptorGetter">Getter using the assembly descriptor's owner</param>
    /// <param name="Outbox">The accessor's outbox, if it's a valid outbox table</param>
    public record struct GeneratedTableAccessor(
        string TableAccessorName,
        string TableName,
        string TableAccessor,
        string Getter,
        string DescriptorGetter,
        OutboxInfo? Outbox = null
    );

    /// <summary>
    /// An outbox handle's index lookups, forwarded to the table's read-only view so that
    /// they can't delete or update rows, like Rust's <c>OutboxTable</c>.
    /// </summary>
    private IEnumerable<string> GenerateOutboxIndexForwarders(TableAccessor tableAccessor)
    {
        var vis = SyntaxFacts.GetText(Visibility);
        var readOnly = $"global::{ViewHandlesNamespace}.{tableAccessor.Identifier}ReadOnly";
        yield return managedAccess ? $"private {readOnly} __ReadOnly => new(__access);"
        : sharedContexts
            ? $"private {readOnly} __ReadOnly => __state.__readOnly ??= new(__state.InstanceId);"
        : $"private static {readOnly}? __readOnly;\nprivate {readOnly} __ReadOnly => __readOnly ??= new();";
        foreach (
            var identifier in GetUniqueIndexes(tableAccessor)
                .Where(u => u.Constraint.Col.IsEquatable)
                .Select(u => u.Index.AccessorIdentifier)
                .Concat(
                    GetNonUniqueIndexes(tableAccessor)
                        .Where(i => i.AccessorName.Length != 0)
                        .Select(i => i.AccessorIdentifier)
                )
        )
        {
            yield return $"{vis} {readOnly}.{identifier}Index {identifier} => __ReadOnly.{identifier};";
        }
    }

    /// <summary>
    /// Generates accessor implementations for all table accessors defined in this table declaration.
    /// Each accessor represents a different way to access or filter the table's data.
    /// </summary>
    /// <returns>Collection of Accessor records containing generated code for each accessor</returns>
    public IEnumerable<GeneratedTableAccessor> GenerateTableAccessors()
    {
        // Don't try to generate accessors if this table is a sum type.
        // We already emitted a diagnostic, and attempting to generate accessors will only result in more noisy errors.
        if (Kind is TypeKind.Sum)
        {
            yield break;
        }
        foreach (var v in TableAccessors)
        {
            var autoIncFields = Members.Where(m => m.GetAttrs(v).HasFlag(ColumnAttrs.AutoInc));

            var globalName = $"global::{FullName}";
            var accessorIdentifier = v.Identifier;
            var iTable =
                $"global::SpacetimeDB.Internal.ITableView<{accessorIdentifier}, {globalName}>";
            var cachePolicy =
                v.CachePolicy == TableCachePolicy.RequiredInMemory
                    ? ""
                    : $"\n\npublic static SpacetimeDB.TableCachePolicy CachePolicy => SpacetimeDB.TableCachePolicy.{v.CachePolicy};";
            var tableArgument =
                managedAccess ? "__access"
                : sharedContexts ? "__state"
                : "";
            var rowArgument =
                managedAccess ? "__access, row"
                : sharedContexts ? "row, __state"
                : "row";
            var stateCaches = v.IsOutbox
                ? $"internal global::{ViewHandlesNamespace}.{accessorIdentifier}ReadOnly? __readOnly;"
                : string.Join("\n", WritableIndexCaches(v));
            // Outboxes can only insert, like Rust's `OutboxTable`; the host removes delivered rows.
            var operations = v.IsOutbox
                ? $$"""
                    bool {{iTable}}.Delete({{globalName}} row) => throw new global::System.NotSupportedException("Rows can't be deleted from outbox table {{v.Name}}.");
                    ulong {{iTable}}.Clear() => throw new global::System.NotSupportedException("Outbox table {{v.Name}} can't be cleared.");

                    {{string.Join("\n", GenerateOutboxIndexForwarders(v))}}
                    """
                : $$"""
                    public bool Delete({{globalName}} row) => {{iTable}}.DoDelete({{rowArgument}});
                    public ulong Clear() => {{iTable}}.DoClear({{tableArgument}});

                    {{string.Join("\n", GenerateTableAccessorFilters(v))}}
                    """;
            var instanceMembers =
                sharedContexts && !managedAccess
                    ? $$"""
                    private sealed class __InstanceState(int instanceId) : global::SpacetimeDB.Internal.TableHandle({{HandleLookupName(
                        v.Name
                    )}})
                    {
                        internal readonly int InstanceId = instanceId;
                        {{stateCaches}}
                    }

                    private static readonly __InstanceState?[] __instances = new __InstanceState?[global::SpacetimeDB.Internal.Module.InstanceCount];
                    private readonly __InstanceState __state;
                    static {{accessorIdentifier}}() { }
                    public {{accessorIdentifier}}() : this(__GetInstance(0).__state) { }
                    private {{accessorIdentifier}}(__InstanceState state) { __state = state; }

                    [global::System.Runtime.CompilerServices.MethodImpl(global::System.Runtime.CompilerServices.MethodImplOptions.AggressiveInlining)]
                    public static {{accessorIdentifier}} __GetInstance(int contextInstance) => new(__instances[contextInstance] ??= __CreateInstance(contextInstance));

                    private static __InstanceState __CreateInstance(int contextInstance)
                    {
                        var instanceId = global::SpacetimeDB.Internal.Module.ResolveInstance(contextInstance, {{SymbolDisplay.FormatLiteral(
                        assemblyIdentity,
                        true
                    )}});
                        return __instances[instanceId] ??= new(instanceId);
                    }
                    """
                    : "";
            yield return new(
                v.Name,
                globalName,
                $$$"""
            {{{SyntaxFacts.GetText(Visibility)}}} readonly struct {{{accessorIdentifier}}} : {{{iTable}}} {
                {{{instanceMembers}}}
                {{{(managedAccess ? $"private readonly global::SpacetimeDB.Internal.TableAccessor __access; internal {accessorIdentifier}(global::SpacetimeDB.Internal.TableAccessor access) => __access = access;" : "")}}}
                public static {{{globalName}}} ReadGenFields(System.IO.BinaryReader reader, {{{globalName}}} row) {
                    {{{string.Join(
                        "\n",
                        autoIncFields.Select(m =>
                            $$"""
                            if (row.{{m.Identifier}} == default)
                            {
                                row.{{m.Identifier}} = {{globalName}}.BSATN.{{m.Identifier}}{{TypeUse.BsatnFieldSuffix}}.Read(reader);
                            }
                            """
                        )
                    )}}}
                    return row;
                }

                public static SpacetimeDB.Internal.RawTableDefV10 MakeTableDesc(SpacetimeDB.BSATN.ITypeRegistrar registrar) => {{{GenerateTableDesc(v)}}};

                public static SpacetimeDB.Internal.RawScheduleDefV10? MakeScheduleDesc() => {{{(
                        v.Scheduled is { } scheduled
                        ? $"{iTable}.MakeSchedule(\"{scheduled.ReducerName}\", {scheduled.ScheduledAtColumn})"
                        : "null"
                    )}}};{{{cachePolicy}}}

                /// <summary>
                /// Returns the number of rows in this table.
                ///
                /// This reads datastore metadata, so it runs in constant time.
                /// It also takes into account modifications by the current transaction.
                /// </summary>
                public ulong Count => {{{iTable}}}.DoCount({{{tableArgument}}});
                public IEnumerable<{{{globalName}}}> Iter() => {{{iTable}}}.DoIter({{{tableArgument}}});
                public {{{globalName}}} Insert({{{globalName}}} row) => {{{iTable}}}.DoInsert({{{rowArgument}}});
                {{{operations}}}
            }
            """,
                $"{SyntaxFacts.GetText(Visibility)} global::{TableHandlesNamespace}.{accessorIdentifier} {accessorIdentifier} => {(managedAccess ? $"new({ManagedTableAccess(v.Name)})" : sharedContexts ? $"global::{TableHandlesNamespace}.{accessorIdentifier}.__GetInstance(global::SpacetimeDB.Internal.Module.GetInstanceId(db))" : "new()")};",
                $"{SyntaxFacts.GetText(Visibility)} global::{TableHandlesNamespace}.{accessorIdentifier} {accessorIdentifier} => {(managedAccess ? $"new({ManagedTableAccess(v.Name, "__owner")})" : sharedContexts ? $"global::{TableHandlesNamespace}.{accessorIdentifier}.__GetInstance(__instanceId)" : "new()")};",
                v.Outbox
            );
        }
    }

    public record struct GeneratedReadOnlyAccessor(
        string TableAccessorName,
        string TableName,
        string ReadOnlyAccessor,
        string ReadOnlyGetter,
        string DescriptorGetter
    );

    public IEnumerable<GeneratedReadOnlyAccessor> GenerateReadOnlyAccessors()
    {
        if (Kind is TypeKind.Sum)
        {
            yield break;
        }

        foreach (var accessor in TableAccessors)
        {
            var globalName = $"global::{FullName}";
            var accessorIdentifier = accessor.Identifier;

            var readOnlyIndexDecls = string.Join(
                "\n",
                GenerateReadOnlyAccessorFilters(
                    accessor,
                    $"global::{ViewHandlesNamespace}.{accessorIdentifier}ReadOnly"
                )
            );
            var visibility = SyntaxFacts.GetText(Visibility);
            yield return new(
                accessor.Name,
                globalName,
                $$$"""
                {{{visibility}}} sealed class {{{accessorIdentifier}}}ReadOnly
                    : global::SpacetimeDB.Internal.ReadOnlyTableView<{{{globalName}}}>
                {
                    {{{(
                    managedAccess
                        ? $"internal {accessorIdentifier}ReadOnly(global::SpacetimeDB.Internal.TableAccessor access) : base(access) {{ }}"
                        : (sharedContexts ? HandleCache(accessorIdentifier + "ReadOnly") : "")
                            + $"internal {accessorIdentifier}ReadOnly({(sharedContexts ? "int instanceId" : "")}) : base({HandleLookupName(accessor.Name)}) {{ {(sharedContexts ? "__instanceId = instanceId;" : "")} }}"
                )}}}

                    /// <summary>
                    /// Returns the number of rows in this table.
                    ///
                    /// This reads datastore metadata, so it runs in constant time.
                    /// It also takes into account modifications by the current transaction.
                    /// </summary>
                    public ulong Count => DoCount();

                    {{{readOnlyIndexDecls}}}
                }
                """,
                $"{visibility} global::{ViewHandlesNamespace}.{accessorIdentifier}ReadOnly {accessorIdentifier} => {(managedAccess ? $"new({ManagedTableAccess(accessor.Name)})" : sharedContexts ? $"global::{ViewHandlesNamespace}.{accessorIdentifier}ReadOnly.__GetInstance(global::SpacetimeDB.Internal.Module.GetInstanceId(db))" : "new()")};",
                $"{visibility} global::{ViewHandlesNamespace}.{accessorIdentifier}ReadOnly {accessorIdentifier} => {(managedAccess ? $"new({ManagedTableAccess(accessor.Name, "__owner")})" : sharedContexts ? $"global::{ViewHandlesNamespace}.{accessorIdentifier}ReadOnly.__GetInstance(__instanceId)" : "new()")};"
            );
        }
    }

    /// <summary>
    /// During a migration, the host moves each dropped table and its indexes under <c>dropped.</c>,
    /// so that the new tables can take their names.
    /// </summary>
    private const string DroppedPrefix = "dropped.";

    /// <summary>
    /// The field caching a dropped table's handle in <c>Dropped.Local</c>, or one of its indexes in
    /// the handle. Constructing either looks it up by name in the host, and a <c>Dropped.Local</c>
    /// only lives for one migration.
    /// </summary>
    private static string DroppedCacheField(string identifier) => $"__{identifier.TrimStart('@')}";

    /// <summary>
    /// Generates a dropped table's read-only handle in its migration's <c>Dropped.Local</c>,
    /// which <c>MigrationContext.Dropped</c> returns.
    /// </summary>
    /// <remarks>
    /// Like Rust, the handle looks the table up by <c>dropped.</c> and its accessor. The host
    /// renames the table with its canonical name and removes its accessor names, so this only
    /// finds tables whose accessor is their canonical name.
    /// </remarks>
    public IEnumerable<Scope.Extensions> GenerateDroppedHandle()
    {
        if (droppedScope is not { } scope || Kind is TypeKind.Sum)
        {
            yield break;
        }

        var extensions = new Scope.Extensions(scope, FullName + ".DroppedHandle");
        var globalName = $"global::{FullName}";
        var visibility = SyntaxFacts.GetText(Visibility);
        foreach (var accessor in TableAccessors)
        {
            var handle = accessor.Identifier + "ReadOnly";
            var lookupName = SymbolDisplay.FormatLiteral(DroppedPrefix + accessor.Name, true);
            var indexes = string.Join(
                "\n",
                GenerateReadOnlyAccessorFilters(accessor, handle, dropped: true)
            );
            extensions.Contents.Append(
                $$"""
                partial class Local
                {
                    {{visibility}} sealed class {{handle}} : global::SpacetimeDB.Internal.ReadOnlyTableView<{{globalName}}>
                    {
                        internal {{handle}}() : base({{lookupName}}) { }

                        internal static SpacetimeDB.Internal.RawTableDefV10 MakeTableDesc(SpacetimeDB.BSATN.ITypeRegistrar registrar) => {{GenerateTableDesc(
                    accessor
                )}};

                        /// <summary>
                        /// Returns the number of rows in this table.
                        ///
                        /// This reads datastore metadata, so it runs in constant time.
                        /// </summary>
                        public ulong Count => DoCount();

                        /// <summary>
                        /// Returns every row of this table. Unlike a view, a migration can scan
                        /// whole tables, since it has to copy their rows.
                        /// </summary>
                        public global::System.Collections.Generic.IEnumerable<{{globalName}}> Iter() => DoIter();

                        {{indexes}}
                    }

                    private {{handle}}? {{DroppedCacheField(accessor.Identifier)}};
                    {{visibility}} {{handle}} {{accessor.Identifier}} => {{DroppedCacheField(accessor.Identifier)}} ??= new();
                }
                
                """
            );
        }
        yield return extensions;
    }

    /// <summary>A dropped table's registration in its migration's dropped definition.</summary>
    /// <param name="Migration">The full name of the migration class.</param>
    /// <param name="Accessor">The table's accessor, which orders the registrations.</param>
    /// <param name="Code">The statements that register the table with a <c>MigrationBuilder dropped</c>.</param>
    public readonly record struct DroppedTableRegistration(
        string Migration,
        string Accessor,
        string Code
    );

    /// <summary>Registers a dropped table the way the root module registers its tables.</summary>
    public IEnumerable<DroppedTableRegistration> GenerateDroppedRegistrations()
    {
        if (droppedMigration is null || Kind is TypeKind.Sum)
        {
            yield break;
        }

        static string Literal(string value) => SymbolDisplay.FormatLiteral(value, true);

        foreach (var accessor in TableAccessors)
        {
            var handle = $"global::{droppedMigration}.Dropped.Local.{accessor.Identifier}ReadOnly";
            var lines = new List<string>();
            if (!string.IsNullOrEmpty(accessor.CanonicalName))
            {
                lines.Add(
                    $"dropped.RegisterExplicitTableName({Literal(accessor.Name)}, {Literal(accessor.CanonicalName!)});"
                );
            }
            lines.AddRange(
                GetIndexes(accessor)
                    .Where(ix => !string.IsNullOrEmpty(ix.CanonicalName))
                    .Select(ix =>
                        $"dropped.RegisterExplicitIndexName({Literal(ix.StandardIndexName(accessor))}, {Literal(ix.CanonicalName!)});"
                    )
            );
            lines.Add(
                accessor.CachePolicy == TableCachePolicy.RequiredInMemory
                    ? $"dropped.RegisterTable({handle}.MakeTableDesc);"
                    : $"dropped.RegisterTable({handle}.MakeTableDesc, SpacetimeDB.TableCachePolicy.{accessor.CachePolicy});"
            );
            yield return new(droppedMigration, accessor.Name, string.Join("\n", lines));
        }
    }

    // useExtensions means we're in a .NET 10 context
    public IEnumerable<string> GenerateQueryBuilderMembers(bool useExtensions = false)
    {
        if (Kind is TypeKind.Sum)
        {
            yield break;
        }

        var vis = SyntaxFacts.GetText(Visibility);
        var globalRowName = $"global::{FullName}";

        foreach (var accessor in TableAccessors)
        {
            var accessorIdentifier = accessor.Identifier;
            var tableName = accessor.Name;
            var colsTypeName = $"{accessorIdentifier}Cols";
            var ixColsTypeName = $"{accessorIdentifier}IxCols";

            string ColDecl(ColumnDeclaration col)
            {
                var typeName = col.Type.Name;
                var isNullable = typeName.EndsWith("?", StringComparison.Ordinal);
                var valueTypeName = isNullable ? typeName[..^1] : typeName;
                return $"public readonly global::SpacetimeDB.Col<{globalRowName}, {valueTypeName}> {col.Identifier};";
            }

            string ColInit(ColumnDeclaration col)
            {
                var typeName = col.Type.Name;
                var isNullable = typeName.EndsWith("?", StringComparison.Ordinal);
                var valueTypeName = isNullable ? typeName[..^1] : typeName;
                return $"{col.Identifier} = new global::SpacetimeDB.Col<{globalRowName}, {valueTypeName}>(tableName, \"{col.Name}\");";
            }

            var colsDecls = string.Join("\n    ", Members.Select(ColDecl));
            var colsInits = string.Join("\n        ", Members.Select(ColInit));

            var ixPositions = new HashSet<int>();
            foreach (var c in GetConstraints(accessor, ColumnAttrs.PrimaryKey | ColumnAttrs.Unique))
            {
                ixPositions.Add(c.Pos);
            }

            foreach (var ix in GetIndexes(accessor))
            {
                foreach (var colRef in ix.Columns.Array)
                {
                    ixPositions.Add(colRef.Index);
                }
            }

            var ixMembers = Members
                .Select((m, i) => (m, i))
                .Where(pair => ixPositions.Contains(pair.i))
                .Select(pair => pair.m)
                .ToArray();

            string IxColDecl(ColumnDeclaration col)
            {
                var typeName = col.Type.Name;
                var isNullable = typeName.EndsWith("?", StringComparison.Ordinal);
                var valueTypeName = isNullable ? typeName[..^1] : typeName;
                return $"public readonly global::SpacetimeDB.IxCol<{globalRowName}, {valueTypeName}> {col.Identifier};";
            }

            string IxColInit(ColumnDeclaration col)
            {
                var typeName = col.Type.Name;
                var isNullable = typeName.EndsWith("?", StringComparison.Ordinal);
                var valueTypeName = isNullable ? typeName[..^1] : typeName;
                return $"{col.Identifier} = new global::SpacetimeDB.IxCol<{globalRowName}, {valueTypeName}>(tableName, \"{col.Name}\");";
            }

            var ixColsDecls = string.Join("\n    ", ixMembers.Select(IxColDecl));
            var ixColsInits = string.Join("\n        ", ixMembers.Select(IxColInit));
            var nameType = useExtensions ? "global::SpacetimeDB.SqlTableName" : "string";
            var queryType =
                $"global::SpacetimeDB.Table<{globalRowName}, {colsTypeName}, {ixColsTypeName}>";
            // WASM AOT resolves SQL names per instance; managed access asks the query owner.
            var sqlNameCache = managedAccess
                ? ""
                : $$"""
                    private static global::SpacetimeDB.SqlTableName?[] {{accessorIdentifier}}SqlNames => field ??= new global::SpacetimeDB.SqlTableName?[global::SpacetimeDB.Internal.Module.InstanceCount];

                    private static global::SpacetimeDB.SqlTableName {{accessorIdentifier}}SqlName(int contextInstance)
                    {
                        var names = {{accessorIdentifier}}SqlNames;
                        if (names[contextInstance] is { } name)
                        {
                            return name;
                        }
                        var instanceId = global::SpacetimeDB.Internal.Module.ResolveInstance(contextInstance, {{SymbolDisplay.FormatLiteral(
                        assemblyIdentity,
                        true
                    )}});
                        var resolvedName = names[instanceId] ??= global::SpacetimeDB.Internal.Module.ResolveSqlName(instanceId, {{SymbolDisplay.FormatLiteral(
                        tableName,
                        true
                    )}});
                        names[contextInstance] = resolvedName;
                        return resolvedName;
                    }
                    """;
            var queryMember = useExtensions
                ? $$"""
                    public static partial class AssemblyDescriptor
                    {
                        {{sqlNameCache}}

                        public readonly partial struct Queries
                        {
                            {{vis}} {{queryType}} {{accessorIdentifier}}()
                            {
                                var tableName = {{(
                        managedAccess
                            ? $"__owner.ResolveTableName({SymbolDisplay.FormatLiteral(assemblyIdentity, true)}, {SymbolDisplay.FormatLiteral(tableName, true)})"
                            : $"{accessorIdentifier}SqlName(__instanceId)"
                    )}};
                                return new(tableName, new {{colsTypeName}}(tableName), new {{ixColsTypeName}}(tableName));
                            }
                        }
                    }

                    public static partial class QueryTableExtensions
                    {
                        extension(global::SpacetimeDB.QueryBuilder from)
                        {
                            {{vis}} {{queryType}} {{accessorIdentifier}}() => new AssemblyDescriptor.Queries(from).{{accessorIdentifier}}();
                        }
                    }
                    """
                : $$"""
                    public readonly partial struct QueryBuilder
                    {
                        {{vis}} {{queryType}} {{accessorIdentifier}}() =>
                            new("{{tableName}}", new {{colsTypeName}}("{{tableName}}"), new {{ixColsTypeName}}("{{tableName}}"));
                    }
                    """;

            yield return $$"""
                {{vis}} readonly struct {{colsTypeName}}
                {
                    {{colsDecls}}

                    internal {{colsTypeName}}({{nameType}} tableName)
                    {
                        {{colsInits}}
                    }
                }

                {{vis}} readonly struct {{ixColsTypeName}}
                {
                    {{ixColsDecls}}

                    internal {{ixColsTypeName}}({{nameType}} tableName)
                    {
                        {{ixColsInits}}
                    }
                }

                {{queryMember}}
                """;
        }
    }

    /// <summary>
    /// Represents a default value for a table field, used during table creation.
    /// </summary>
    /// <param name="TableName">Name of the table containing the field</param>
    /// <param name="ColumnId">Index of the column in the table</param>
    /// <param name="Value">String representation of the default value</param>
    /// <param name="BSATNTypeName">BSATN Type name of the default value</param>
    public record struct FieldDefaultValue(
        string TableName,
        string ColumnId,
        string Value,
        string BSATNTypeName
    );

    /// <summary>
    /// Generates default values for table fields with the [Default] attribute.
    /// These values are used when creating new rows without explicit values for the corresponding fields.
    /// </summary>
    /// <returns>Collection of default values for fields that specify them</returns>
    public IEnumerable<FieldDefaultValue> GenerateDefaultValues()
    {
        if (Kind is TypeKind.Sum)
        {
            yield break;
        }

        foreach (var tableAccessor in TableAccessors)
        {
            var members = string.Join(", ", Members.Select(m => m.Name));
            var fieldsWithDefaultValues = Members.Where(m =>
                m.GetAttrs(tableAccessor).HasFlag(ColumnAttrs.Default)
            );
            var defaultValueAttributes = string.Join(
                ", ",
                Members
                    .Where(m => m.GetAttrs(tableAccessor).HasFlag(ColumnAttrs.Default))
                    .Select(m => m.Attrs.FirstOrDefault(a => a.Mask == ColumnAttrs.Default))
            );

            var withDefaultValues =
                fieldsWithDefaultValues as ColumnDeclaration[] ?? [.. fieldsWithDefaultValues];
            foreach (var fieldsWithDefaultValue in withDefaultValues)
            {
                if (
                    fieldsWithDefaultValue.ColumnDefaultValue != null
                    && fieldsWithDefaultValue.Type.BSATNName != ""
                )
                {
                    // For enums, we'll need to wrap the default value in the enum type.
                    if (fieldsWithDefaultValue.Type.BSATNName.StartsWith("SpacetimeDB.BSATN.Enum"))
                    {
                        yield return new FieldDefaultValue(
                            tableAccessor.Name,
                            fieldsWithDefaultValue.ColumnIndex.ToString(),
                            $"({fieldsWithDefaultValue.Type.Name}){fieldsWithDefaultValue.ColumnDefaultValue}",
                            fieldsWithDefaultValue.Type.BSATNName
                        );
                    }
                    else
                    {
                        yield return new FieldDefaultValue(
                            tableAccessor.Name,
                            fieldsWithDefaultValue.ColumnIndex.ToString(),
                            fieldsWithDefaultValue.ColumnDefaultValue,
                            fieldsWithDefaultValue.Type.BSATNName
                        );
                    }
                }
            }
        }
    }

    public record Constraint(ColumnDeclaration Col, int Pos, ColumnAttrs Attr);

    public IEnumerable<Constraint> GetConstraints(
        TableAccessor tableAccessor,
        ColumnAttrs filterByAttr = ~ColumnAttrs.UnSet
    ) =>
        Members
            // Important: the position must be stored here, before filtering.
            .Select((col, pos) => new Constraint(col, pos, col.GetAttrs(tableAccessor)))
            .Where(c => c.Attr.HasFlag(filterByAttr));

    public IEnumerable<TableIndex> GetIndexes(TableAccessor tableAccessor) =>
        Indexes.Concat(Members.SelectMany(m => m.Indexes)).Where(i => i.AppliesTo(tableAccessor));

    /// <summary>
    /// The unique columns with their index. Like Rust, a declared single-column index on a
    /// unique column is that column's unique index, so it keeps the declared accessor.
    /// </summary>
    public IEnumerable<(Constraint Constraint, TableIndex Index)> GetUniqueIndexes(
        TableAccessor tableAccessor
    ) =>
        GetConstraints(tableAccessor, ColumnAttrs.Unique)
            .Select(c =>
                (
                    c,
                    GetIndexes(tableAccessor).FirstOrDefault(i => i.IndexesOnly(c.Pos))
                        ?? new TableIndex(new ColumnRef(c.Pos, c.Col.Name))
                )
            );

    /// <summary>The indexes that aren't a unique column's index.</summary>
    public IEnumerable<TableIndex> GetNonUniqueIndexes(TableAccessor tableAccessor)
    {
        var unique = GetUniqueIndexes(tableAccessor).Select(u => u.Index).ToArray();
        return GetIndexes(tableAccessor).Where(i => !unique.Contains(i));
    }

    // Reimplementation of V8 -> V9 constraint conversion in Rust.
    // See https://github.com/clockworklabs/SpacetimeDB/blob/13a800e9f88cbe885b98eab9e45b0fcfd3ab7014/crates/schema/src/def/validate/v8.rs#L74-L78
    // and https://github.com/clockworklabs/SpacetimeDB/blob/13a800e9f88cbe885b98eab9e45b0fcfd3ab7014/crates/lib/src/db/raw_def/v8.rs#L460-L510
    private string GenConstraintList(
        TableAccessor tableAccessor,
        ColumnAttrs filterByAttr,
        string makeConstraintFn
    ) =>
        $$"""
        [
            {{string.Join(
                ",\n",
                GetConstraints(tableAccessor, filterByAttr)
                    .Select(pair => $"{makeConstraintFn}({pair.Pos})")
            )}}
        ]
        """;

    /// <summary>
    /// The <c>RawTableDefV10</c> expression that a table's <c>MakeTableDesc</c> returns, for the
    /// module's tables and a migration's dropped tables.
    /// </summary>
    private string GenerateTableDesc(TableAccessor tableAccessor) =>
        $$"""
        new (
            SourceName: {{SymbolDisplay.FormatLiteral(tableAccessor.Name, true)}},
            ProductTypeRef: (uint) new global::{{FullName}}.BSATN().GetAlgebraicType(registrar).Ref_,
            PrimaryKey: [{{GetPrimaryKey(tableAccessor)?.ToString() ?? ""}}],
            Indexes: [
                {{string.Join(
                    ",\n",
                    GetUniqueIndexes(tableAccessor)
                        .Select(u => u.Index)
                        .Concat(GetNonUniqueIndexes(tableAccessor))
                        .Select(b => b.GenerateIndexDef(tableAccessor))
                )}}
            ],
            Constraints: {{GenConstraintList(tableAccessor, ColumnAttrs.Unique, "global::SpacetimeDB.Internal.TableDefs.MakeUniqueConstraint")}},
            Sequences: {{GenConstraintList(tableAccessor, ColumnAttrs.AutoInc, "global::SpacetimeDB.Internal.TableDefs.MakeSequence")}},
            TableType: SpacetimeDB.Internal.TableType.User,
            TableAccess: SpacetimeDB.Internal.TableAccess.{{(tableAccessor.IsPublic ? "Public" : "Private")}},
            DefaultValues: [],
            IsEvent: {{(tableAccessor.IsEvent ? "true" : "false")}}
        )
        """;

    internal int? GetPrimaryKey(TableAccessor tableAccessor) =>
        GetConstraints(tableAccessor, ColumnAttrs.PrimaryKey)
            .Select(c => (int?)c.Pos)
            .SingleOrDefault();
}

/// <summary>
/// Represents a view method declaration in a module.
/// </summary>
record ViewDeclaration
{
    public readonly string Name;
    public readonly string? CanonicalName;
    public readonly string? PrimaryKey;
    public readonly string FullName;
    public readonly bool IsAnonymous;
    public readonly bool IsPublic;
    public readonly bool ReturnsQuery;
    public readonly bool ReturnsEnumerable;
    public readonly TypeUse ReturnType;
    public readonly TypeUse? QueryRowType;
    public readonly EquatableArray<MemberDeclaration> Parameters;
    public readonly Scope Scope;
    private readonly bool sharedContexts;

    private static ITypeSymbol? NullableElementType(ITypeSymbol type) =>
        type switch
        {
            INamedTypeSymbol
            {
                OriginalDefinition.SpecialType: SpecialType.System_Nullable_T
            } nullable => nullable.TypeArguments[0],
            _ when IsNullableReferenceType(type) => type.WithNullableAnnotation(
                NullableAnnotation.None
            ),
            _ => null,
        };

    private static IFieldSymbol? FindPrimaryKeyField(ITypeSymbol rowType, string primaryKey) =>
        SpacetimeDbFieldDiscovery.FindSpacetimeDbField(rowType, primaryKey);

    private static SyntaxNode FindAttributeNamedArgumentExpression(
        AttributeData attrData,
        string argumentName,
        SyntaxNode fallback
    )
    {
        if (
            attrData.ApplicationSyntaxReference?.GetSyntax() is AttributeSyntax
            {
                ArgumentList: { } argumentList
            }
        )
        {
            foreach (var argument in argumentList.Arguments)
            {
                if (argument.NameEquals?.Name.Identifier.ValueText == argumentName)
                {
                    return argument.Expression;
                }
            }
        }

        return fallback;
    }

    private static string EscapeStringLiteral(string s) =>
        s.Replace("\\", "\\\\")
            .Replace("\"", "\\\"")
            .Replace("\r", "\\r")
            .Replace("\n", "\\n")
            .Replace("\t", "\\t");

    public ViewDeclaration(GeneratorAttributeSyntaxContext context, DiagReporter diag)
    {
        sharedContexts = Module.UsesSharedContexts(context.SemanticModel.Compilation);
        var methodSyntax = (MethodDeclarationSyntax)context.TargetNode;
        var method = (IMethodSymbol)context.TargetSymbol;
        MigrationDeclaration.ReportIfInDropped(method, "View", diag);
        var attrData = context.Attributes.Single();
        var attr = attrData.ParseAs<ViewAttribute>();
        var hasContextParam = method.Parameters.Length > 0;
        var firstParamType = hasContextParam ? method.Parameters[0].Type : null;
        var isAnonymousContext = firstParamType?.Name == "AnonymousViewContext";

        if (string.IsNullOrEmpty(attr.Accessor))
        {
            diag.Report(ErrorDescriptor.ViewMustHaveName, methodSyntax);
        }
        // TODO: Remove once Views support Private: Views must be Public currently
        if (!attr.Public)
        {
            diag.Report(ErrorDescriptor.ViewMustBePublic, methodSyntax);
        }

        Name = attr.Accessor ?? method.Name;
        CanonicalName = attr.Name;
        PrimaryKey = string.IsNullOrEmpty(attr.PrimaryKey) ? null : attr.PrimaryKey;
        FullName = SymbolToName(method);
        IsPublic = attr.Public;
        IsAnonymous = isAnonymousContext;

        ReturnsQuery = false;
        ReturnsEnumerable = false;
        ITypeSymbol? returnRowType = null;
        INamedTypeSymbol? iquery = null;
        if (
            method.ReturnType is INamedTypeSymbol
            {
                Name: "IQuery",
                ContainingNamespace: { Name: "SpacetimeDB" },
                TypeArguments: [var _]
            } directIQuery
        )
        {
            iquery = directIQuery;
        }
        else
        {
            iquery = method
                .ReturnType.AllInterfaces.OfType<INamedTypeSymbol>()
                .FirstOrDefault(i =>
                    i
                        is {
                            Name: "IQuery",
                            ContainingNamespace: { Name: "SpacetimeDB" },
                            TypeArguments.Length: 1
                        }
                );
        }

        if (iquery is { TypeArguments: [var queryRowType] })
        {
            ReturnsQuery = true;
            var rowType = TypeUse.Parse(method, queryRowType, diag);
            QueryRowType = rowType;
            ReturnType = rowType;
            returnRowType = queryRowType;
        }
        else if (
            method.ReturnType
                is INamedTypeSymbol
                {
                    OriginalDefinition: var originalDefinition,
                    TypeArguments: [var enumerableElementType]
                }
            && originalDefinition.ToString() == "System.Collections.Generic.IEnumerable<T>"
        )
        {
            ReturnsEnumerable = true;
            var elementType = TypeUse.Parse(method, enumerableElementType, diag);
            var elementTypeName = SymbolToName(enumerableElementType);
            var listTypeName = $"System.Collections.Generic.List<{elementTypeName}>";
            var listTypeInfo =
                $"SpacetimeDB.BSATN.List<{elementTypeName}, {elementType.BSATNName}>";
            ReturnType = new ListUse(listTypeName, listTypeInfo, elementType);
            returnRowType = enumerableElementType;
        }
        else
        {
            QueryRowType = null;
            ReturnType = TypeUse.Parse(method, method.ReturnType, diag);

            if (
                method.ReturnType
                    is INamedTypeSymbol
                    {
                        OriginalDefinition: var listDefinition,
                        TypeArguments: [var listElementType],
                    }
                && listDefinition.ToString() == "System.Collections.Generic.List<T>"
            )
            {
                ReturnsEnumerable = true;
                returnRowType = listElementType;
            }
            else if (NullableElementType(method.ReturnType) is { } optionElementType)
            {
                returnRowType = optionElementType;
            }
        }
        Scope = new Scope(methodSyntax.Parent as MemberDeclarationSyntax);

        if (method.Parameters.Length == 0)
        {
            diag.Report(ErrorDescriptor.ViewContextParam, methodSyntax);
        }
        else if (
            method.Parameters[0].Type
            is not INamedTypeSymbol { Name: "ViewContext" or "AnonymousViewContext" }
        )
        {
            diag.Report(ErrorDescriptor.ViewContextParam, methodSyntax);
        }

        // Validate return type: must be List<T>, T?, or IEnumerable<T>
        var isOption =
            ReturnType.BSATNName.Contains("SpacetimeDB.BSATN.ValueOption")
            || ReturnType.BSATNName.Contains("SpacetimeDB.BSATN.RefOption");

        if (!ReturnsQuery && !ReturnsEnumerable && !isOption)
        {
            diag.Report(ErrorDescriptor.ViewInvalidReturn, methodSyntax);
        }

        if (PrimaryKey is { } primaryKey && returnRowType is { } rowTypeForPrimaryKey)
        {
            var primaryKeySyntax = FindAttributeNamedArgumentExpression(
                attrData,
                nameof(ViewAttribute.PrimaryKey),
                methodSyntax
            );

            if (FindPrimaryKeyField(rowTypeForPrimaryKey, primaryKey) is not { } field)
            {
                diag.Report(
                    ErrorDescriptor.ViewPrimaryKeyColumnNotFound,
                    (methodSyntax, primaryKeySyntax, primaryKey, SymbolToName(rowTypeForPrimaryKey))
                );
            }
            else if (!ColumnTypeValidation.IsEquatable(field.Type))
            {
                diag.Report(
                    ErrorDescriptor.ViewPrimaryKeyNotFilterable,
                    (methodSyntax, primaryKeySyntax, primaryKey, SymbolToName(field.Type))
                );
            }
        }

        Parameters = new(
            method
                .Parameters.Skip(1)
                .Select(p => new MemberDeclaration(p, p.Type, diag))
                .ToImmutableArray()
        );
    }

    public string GenerateViewDef(uint Index)
    {
        var returnTypeExpr = ReturnsQuery
            ? $"global::SpacetimeDB.BSATN.AlgebraicType.MakeQueryBuilderProductType(new {QueryRowType!.BSATNName}().GetAlgebraicType(registrar))"
            : $"new {ReturnType.BSATNName}().GetAlgebraicType(registrar)";
        return $$$"""
            new global::SpacetimeDB.Internal.RawViewDefV10(
                SourceName: "{{{Name}}}",
                Index: {{{Index}}},
                IsPublic: {{{IsPublic.ToString().ToLower()}}},
                IsAnonymous: {{{IsAnonymous.ToString().ToLower()}}},
                Params: [{{{MemberDeclaration.GenerateDefs(Parameters)}}}],
                ReturnType: {{{returnTypeExpr}}}
            );
            """;
    }

    public string? GenerateViewPrimaryKeyRegistration()
    {
        if (PrimaryKey is null)
        {
            return null;
        }

        return $"builder.RegisterViewPrimaryKey(\"{EscapeStringLiteral(Name)}\", [\"{EscapeStringLiteral(PrimaryKey)}\"]);";
    }

    /// <summary>
    /// Generates the class responsible for evaluating a view.
    /// If this is an anonymous view, the index corresponds to the position of this dispatcher in the `viewDispatchers` list of `RegisterView`.
    /// Otherwise it corresponds to the position of this dispatcher in the `anonymousViewDispatchers` list of `RegisterAnonymousView`.
    /// </summary>
    public string GenerateDispatcherClass(uint index)
    {
        var makeViewDefMethod = IsAnonymous ? "MakeAnonymousViewDef" : "MakeViewDef";

        var interfaceName = IsAnonymous
            ? "global::SpacetimeDB.Internal.IAnonymousView"
            : "global::SpacetimeDB.Internal.IView";
        var concreteContext = IsAnonymous
            ? "SpacetimeDB.AnonymousViewContext"
            : "SpacetimeDB.ViewContext";
        // On .NET 10 the runtime creates the concrete context, so no cast is needed.
        var parameterContext =
            sharedContexts ? concreteContext
            : IsAnonymous ? "global::SpacetimeDB.Internal.IAnonymousViewContext"
            : "global::SpacetimeDB.Internal.IViewContext";
        var contextArgument = sharedContexts ? "ctx" : $"({concreteContext})ctx";

        var isOption =
            ReturnType.BSATNName.Contains("SpacetimeDB.BSATN.ValueOption")
            || ReturnType.BSATNName.Contains("SpacetimeDB.BSATN.RefOption");

        var writeOutput =
            ReturnsQuery
                ? $$$"""
                        var header = new global::SpacetimeDB.Internal.ViewResultHeader.RawSql(returnValue.ToSql());
                        var headerRW = new global::SpacetimeDB.Internal.ViewResultHeader.BSATN();
                        using var output = new System.IO.MemoryStream();
                        using var writer = new System.IO.BinaryWriter(output);
                        headerRW.Write(writer, header);
                        return output.ToArray();
                    """
            : isOption
                ? $$$"""
                        var listSerializer = {{{ReturnType.BSATNName}}}.GetListSerializer();
                        var listValue = ModuleRegistration.ToListOrEmpty(returnValue);
                        var header = new global::SpacetimeDB.Internal.ViewResultHeader.RowData(default);
                        var headerRW = new global::SpacetimeDB.Internal.ViewResultHeader.BSATN();
                        using var output = new System.IO.MemoryStream();
                        using var writer = new System.IO.BinaryWriter(output);
                        headerRW.Write(writer, header);
                        listSerializer.Write(writer, listValue);
                        return output.ToArray();
                    """
            : ReturnsEnumerable
                ? $$$"""
                        var listSerializer = new {{{ReturnType.BSATNName}}}();
                        var listValue = global::System.Linq.Enumerable.ToList(returnValue);
                        var header = new global::SpacetimeDB.Internal.ViewResultHeader.RowData(default);
                        var headerRW = new global::SpacetimeDB.Internal.ViewResultHeader.BSATN();
                        using var output = new System.IO.MemoryStream();
                        using var writer = new System.IO.BinaryWriter(output);
                        headerRW.Write(writer, header);
                        listSerializer.Write(writer, listValue);
                        return output.ToArray();
                    """
            : $$$"""
                    {{{ReturnType.BSATNName}}} returnRW = new();
                    var header = new global::SpacetimeDB.Internal.ViewResultHeader.RowData(default);
                    var headerRW = new global::SpacetimeDB.Internal.ViewResultHeader.BSATN();
                    using var output = new System.IO.MemoryStream();
                    using var writer = new System.IO.BinaryWriter(output);
                    headerRW.Write(writer, header);
                    returnRW.Write(writer, returnValue);
                    return output.ToArray();            
                """;

        // Read each arg inline, as reducers do, so a param's name can't collide with a local.
        var invocationArgs = string.Concat(
            Parameters.Select(p => $", {p.Identifier}{TypeUse.BsatnFieldSuffix}.Read(reader)")
        );
        return $$$"""
            sealed class {{{Name}}}ViewDispatcher : {{{interfaceName}}} {
                {{{MemberDeclaration.GenerateBsatnFields(Accessibility.Private, Parameters)}}}
                
                public SpacetimeDB.Internal.RawViewDefV10 {{{makeViewDefMethod}}}(SpacetimeDB.BSATN.ITypeRegistrar registrar)
                    => {{{GenerateViewDef(index)}}}

                public static byte[] Invoke(
                    System.IO.BinaryReader reader,
                    {{{parameterContext}}} ctx
                ) {
                    try {
                        var returnValue = {{{FullName}}}({{{contextArgument}}}{{{invocationArgs}}});
                        {{{writeOutput}}}
                    } catch (System.Exception e) {
                        global::SpacetimeDB.Log.Error("Error in view '{{{Name}}}': " + e);
                        throw;
                    }
                }
            }
            """;
    }
}

/// <summary>
/// Represents a reducer method declaration in a module.
/// </summary>
record ReducerDeclaration
{
    private readonly bool managedAccess;
    private readonly bool sharedContexts;
    private readonly string? declaringAssembly;
    public readonly string Name;
    public readonly string? CanonicalName;
    public readonly ReducerKind Kind;
    public readonly string FullName;
    public readonly EquatableArray<MemberDeclaration> Args;
    public readonly Scope Scope;
    private readonly bool HasWrongSignature;

    /// <summary>The outbox this reducer handles results for.</summary>
    public readonly OnResultRef? OnResult;

    public string Identifier => EscapeIdentifier(Name);

    public ReducerDeclaration(GeneratorAttributeSyntaxContext context, DiagReporter diag)
    {
        managedAccess = Module.UsesManagedAccess(context.SemanticModel.Compilation);
        sharedContexts = Module.UsesSharedContexts(context.SemanticModel.Compilation);
        declaringAssembly = sharedContexts
            ? context.SemanticModel.Compilation.Assembly.Identity.ToString()
            : null;
        var methodSyntax = (MethodDeclarationSyntax)context.TargetNode;
        var method = (IMethodSymbol)context.TargetSymbol;
        MigrationDeclaration.ReportIfInDropped(method, "Reducer", diag);
        var attr = context.Attributes.Single().ParseAs<ReducerAttribute>();

        if (!method.ReturnsVoid)
        {
            diag.Report(ErrorDescriptor.ReducerReturnType, methodSyntax);
        }

        if (
            method.Parameters.FirstOrDefault()?.Type
            is not INamedTypeSymbol { Name: "ReducerContext" }
        )
        {
            diag.Report(ErrorDescriptor.ReducerContextParam, methodSyntax);
            HasWrongSignature = true;
        }

        Kind = attr.Kind;
        var onResultData = method
            .GetAttributes()
            .FirstOrDefault(a =>
                a.AttributeClass?.ToString() == typeof(OnResultAttribute).FullName
            );
        if (onResultData?.GetTypeArgument("row") is { } row)
        {
            OnResult = new(SymbolToName(row), onResultData.ParseAs<OnResultAttribute>().Table);
            if (Kind != ReducerKind.UserDefined)
            {
                diag.Report(
                    ErrorDescriptor.InvalidOnResult,
                    (methodSyntax, "[OnResult] reducers can't be lifecycle reducers.")
                );
            }
            var parameters = method.Parameters;
            if (
                parameters.Length != 3
                || !SymbolEqualityComparer.Default.Equals(parameters[1].Type, row)
                || SymbolToName(parameters[2].Type)
                    != "SpacetimeDB.Result<SpacetimeDB.Unit, string>"
            )
            {
                diag.Report(
                    ErrorDescriptor.InvalidOnResult,
                    (
                        methodSyntax,
                        $"[OnResult] reducers must take (ReducerContext ctx, {SymbolToName(row)} row, Result<Unit, string> result)."
                    )
                );
            }
        }

        Name = method.Name;
        if (Name.Length >= 2)
        {
            var prefix = Name[..2];
            // `On` is reserved for client callbacks; [OnResult] reducers are private, so
            // clients never see them.
            if (prefix is "__" || (prefix is "on" or "On" && OnResult is null))
            {
                diag.Report(ErrorDescriptor.ReducerReservedPrefix, (methodSyntax, prefix));
            }
        }

        CanonicalName = attr.Name;
        FullName = SymbolToName(method);
        Args = new(
            method
                .Parameters.Skip(1)
                .Select(p => new MemberDeclaration(p, p.Type, diag))
                .ToImmutableArray()
        );
        Scope = new Scope(methodSyntax.Parent as MemberDeclarationSyntax);
    }

    public string GenerateClass()
    {
        var invocation = HasWrongSignature
            ? "throw new System.InvalidOperationException()"
            : $"{FullName}({string.Join(
                ", ",
                Args.Select(a => $"{a.Identifier}{TypeUse.BsatnFieldSuffix}.Read(reader)")
                    .Prepend(sharedContexts ? "ctx" : "(SpacetimeDB.ReducerContext)ctx")
            )})";
        // On .NET 10 the runtime creates the concrete context, so no cast is needed.
        var contextType = sharedContexts
            ? "SpacetimeDB.ReducerContext"
            : "SpacetimeDB.Internal.IReducerContext";

        return $$"""
             sealed class {{Identifier}}: SpacetimeDB.Internal.IReducer {
                 {{MemberDeclaration.GenerateBsatnFields(Accessibility.Private, Args)}}

                 public SpacetimeDB.Internal.RawReducerDefV10 MakeReducerDef(SpacetimeDB.BSATN.ITypeRegistrar registrar) => new (
                     SourceName: nameof({{Identifier}}),
                     Params: [{{MemberDeclaration.GenerateDefs(Args)}}],
                     Visibility: SpacetimeDB.Internal.FunctionVisibility.ClientCallable,
                     OkReturnType: SpacetimeDB.BSATN.AlgebraicType.Unit,
                     ErrReturnType: new SpacetimeDB.BSATN.AlgebraicType.String(default)
                 );

                 public SpacetimeDB.Internal.Lifecycle? Lifecycle => {{Kind switch
        {
            ReducerKind.Init => "SpacetimeDB.Internal.Lifecycle.Init",
            ReducerKind.ClientConnected => "SpacetimeDB.Internal.Lifecycle.OnConnect",
            ReducerKind.ClientDisconnected => "SpacetimeDB.Internal.Lifecycle.OnDisconnect",
            _ => "null"
        }}};

                 public static void Invoke(BinaryReader reader, {{contextType}} ctx) {
                     {{invocation}};
                 }
             }
             """;
    }

    public Scope.Extensions GenerateSchedule()
    {
        var extensions = new Scope.Extensions(Scope, FullName);
        if (managedAccess)
        {
            extensions.Contents.Append(
                $$"""
                [System.Diagnostics.CodeAnalysis.Experimental("STDB_UNSTABLE")]
                public static void VolatileNonatomicScheduleImmediate{{Name}}({{string.Join(
                    ", ",
                    Args.Select(a => $"{a.Type.Name} {a.Identifier}")
                )}}) =>
                    throw new System.NotSupportedException("VolatileNonatomicScheduleImmediate is unavailable in managed module tests. Call the function directly.");

                [System.Diagnostics.CodeAnalysis.Experimental("STDB_UNSTABLE")]
                public static void VolatileNonatomicScheduleImmediate{{Name}}<__Context>(__Context __context{{string.Concat(
                    Args.Select(a => $", {a.Type.Name} {a.Identifier}")
                )}})
                    where __Context : global::SpacetimeDB.Internal.IModuleContext =>
                    throw new System.NotSupportedException("VolatileNonatomicScheduleImmediate is unavailable in managed module tests. Call the function directly.");
                """
            );
            return extensions;
        }
        var functionName = string.IsNullOrEmpty(CanonicalName)
            ? $"nameof({Identifier})"
            : SymbolDisplay.FormatLiteral(CanonicalName!, true);
        if (declaringAssembly is not null)
        {
            var cacheName = $"__Schedule{Name}Name";
            extensions.Contents.Append(
                $$"""
                private static string {{cacheName}} => field ??= global::SpacetimeDB.Internal.Module.ResolveFunctionName({{SymbolDisplay.FormatLiteral(
                    declaringAssembly,
                    true
                )}}, nameof({{Identifier}}), {{(string.IsNullOrEmpty(CanonicalName) ? "null" : SymbolDisplay.FormatLiteral(CanonicalName!, true))}});
                
                """
            );
            functionName = cacheName;
        }

        // Mark the API as unstable. We use name `STDB_UNSTABLE` because:
        // 1. It's a close equivalent of the `unstable` Cargo feature in Rust.
        // 2. Our diagnostic IDs use either BSATN or STDB prefix depending on the package.
        // 3. We don't expect to mark individual experimental features with numeric IDs, so we don't use the standard 1234 suffix.
        extensions.Contents.Append(
            $$"""
            [System.Diagnostics.CodeAnalysis.Experimental("STDB_UNSTABLE")]
            public static void VolatileNonatomicScheduleImmediate{{Name}}({{string.Join(
                ", ",
                Args.Select(a => $"{a.Type.Name} {a.Identifier}")
            )}}) {
                using var stream = new MemoryStream();
                using var writer = new BinaryWriter(stream);
                {{string.Join(
                    "\n",
                    Args.Select(a => $"new {a.Type.ToBSATNString()}().Write(writer, {a.Identifier});")
                )}}
                SpacetimeDB.Internal.IReducer.VolatileNonatomicScheduleImmediate({{functionName}}, stream);
            }
            """
        );

        if (declaringAssembly is not null)
        {
            extensions.Contents.Append(
                ImmediateSchedule.GenerateContextOverload(
                    Name,
                    Identifier,
                    declaringAssembly,
                    CanonicalName,
                    Args,
                    "SpacetimeDB.Internal.IReducer"
                )
            );
        }

        return extensions;
    }
}

/// <summary>
/// Represents a procedure method declaration in a module.
/// </summary>
record ProcedureDeclaration
{
    private readonly bool managedAccess;
    private readonly bool sharedContexts;
    private readonly string? declaringAssembly;
    public readonly string Name;
    public readonly string? CanonicalName;
    public readonly string FullName;
    public readonly EquatableArray<MemberDeclaration> Args;
    public readonly Scope Scope;
    private readonly bool HasWrongSignature;
    public readonly TypeUse ReturnType;
    private readonly bool HasTxWrapper;
    private readonly TypeUse? TxPayloadType;
    private readonly bool TxPayloadIsUnit;

    public string Identifier => EscapeIdentifier(Name);

    public ProcedureDeclaration(GeneratorAttributeSyntaxContext context, DiagReporter diag)
    {
        managedAccess = Module.UsesManagedAccess(context.SemanticModel.Compilation);
        sharedContexts = Module.UsesSharedContexts(context.SemanticModel.Compilation);
        declaringAssembly = sharedContexts
            ? context.SemanticModel.Compilation.Assembly.Identity.ToString()
            : null;
        var methodSyntax = (MethodDeclarationSyntax)context.TargetNode;
        var method = (IMethodSymbol)context.TargetSymbol;
        MigrationDeclaration.ReportIfInDropped(method, "Procedure", diag);
        var attr = context.Attributes.Single().ParseAs<ProcedureAttribute>();

        if (
            method.Parameters.FirstOrDefault()?.Type
            is not INamedTypeSymbol { Name: "ProcedureContext" }
        )
        {
            diag.Report(ErrorDescriptor.ProcedureContextParam, methodSyntax);
            HasWrongSignature = true;
        }

        Name = method.Name;
        if (Name.Length >= 2)
        {
            var prefix = Name[..2];
            if (prefix is "__" or "on" or "On")
            {
                diag.Report(ErrorDescriptor.ProcedureReservedPrefix, (methodSyntax, prefix));
            }
        }

        ReturnType = TypeUse.Parse(method, method.ReturnType, diag);

        if (
            method.ReturnType
                is INamedTypeSymbol
                {
                    Name: "TxOutcome",
                    ContainingType: { Name: "ProcedureContext" }
                } txOutcome
            && txOutcome.TypeArguments.Length == 1
        )
        {
            HasTxWrapper = true;
            TxPayloadType = TypeUse.Parse(method, txOutcome.TypeArguments[0], diag);
            TxPayloadIsUnit = TxPayloadType.BSATNName == "SpacetimeDB.BSATN.Unit";
        }
        else if (
            method.ReturnType
                is INamedTypeSymbol
                {
                    Name: "TxResult",
                    ContainingType: { Name: "ProcedureContext" }
                } txResult
            && txResult.TypeArguments.Length == 2
        )
        {
            HasTxWrapper = true;
            TxPayloadType = TypeUse.Parse(method, txResult.TypeArguments[0], diag);
            TxPayloadIsUnit = TxPayloadType.BSATNName == "SpacetimeDB.BSATN.Unit";
        }

        CanonicalName = attr.Name;

        FullName = SymbolToName(method);
        Args = new(
            method
                .Parameters.Skip(1)
                .Select(p => new MemberDeclaration(p, p.Type, diag))
                .ToImmutableArray()
        );
        Scope = new Scope(methodSyntax.Parent as MemberDeclarationSyntax);
    }

    public string GenerateClass()
    {
        var invocationArgs =
            Args.Length == 0 ? "" : ", " + string.Join(", ", Args.Select(a => a.Identifier));
        // On .NET 10 the runtime creates the concrete context, so no cast is needed.
        var contextType = sharedContexts
            ? "SpacetimeDB.ProcedureContext"
            : "SpacetimeDB.Internal.IProcedureContext";
        var contextArgument = sharedContexts ? "ctx" : "(SpacetimeDB.ProcedureContext)ctx";
        var invocation = $"{FullName}({contextArgument}{invocationArgs})";

        var txPayload = TxPayloadType ?? ReturnType;
        var txPayloadIsUnit = TxPayloadIsUnit;

        string[] bodyLines;

        if (HasWrongSignature)
        {
            bodyLines =
            [
                "throw new System.InvalidOperationException(\"Invalid procedure signature.\");",
            ];
        }
        else if (HasTxWrapper)
        {
            string[] successLines = txPayloadIsUnit
                ? ["return System.Array.Empty<byte>();"]
                :
                [
                    "using var output = new MemoryStream();",
                    "using var writer = new BinaryWriter(output);",
                    "__txReturnRW.Write(writer, outcome.Value!);",
                    "return output.ToArray();",
                ];

            bodyLines =
            [
                $"var outcome = {invocation};",
                "if (!outcome.IsSuccess)",
                "{",
                "    throw outcome.Error ?? new System.InvalidOperationException(\"Transaction failed.\");",
                "}",
                .. successLines,
            ];
        }
        else if (ReturnType.Name == "SpacetimeDB.Unit")
        {
            bodyLines = [$"{invocation};", "return System.Array.Empty<byte>();"];
        }
        else
        {
            var serializer = $"new {ReturnType.ToBSATNString()}()";
            bodyLines =
            [
                $"var result = {invocation};",
                "using var output = new MemoryStream();",
                "using var writer = new BinaryWriter(output);",
                $"{serializer}.Write(writer, result);",
                "return output.ToArray();",
            ];
        }

        var invokeBody = string.Join("\n", bodyLines.Select(line => $"                    {line}"));
        var paramReads =
            Args.Length == 0
                ? string.Empty
                : string.Join(
                    "\n",
                    Args.Select(a =>
                        $"                    var {a.Identifier} = {a.Identifier}{TypeUse.BsatnFieldSuffix}.Read(reader);"
                    )
                ) + "\n";

        var returnTypeExpr = HasTxWrapper
            ? (
                txPayloadIsUnit
                    ? "SpacetimeDB.BSATN.AlgebraicType.Unit"
                    : $"new {txPayload.ToBSATNString2()}().GetAlgebraicType(registrar)"
            )
            : (
                ReturnType.Name == "SpacetimeDB.Unit"
                    ? "SpacetimeDB.BSATN.AlgebraicType.Unit"
                    : $"new {ReturnType.ToBSATNString2()}().GetAlgebraicType(registrar)"
            );

        var classFields = MemberDeclaration.GenerateBsatnFields(Accessibility.Private, Args);
        if (HasTxWrapper && !txPayloadIsUnit)
        {
            classFields +=
                $"\n        private {txPayload.BSATNName} __txReturnRW = new {txPayload.BSATNName}();";
        }

        return $$$"""
            sealed class {{{Identifier}}} : SpacetimeDB.Internal.IProcedure {
                {{{classFields}}}

                public SpacetimeDB.Internal.RawProcedureDefV10 MakeProcedureDef(SpacetimeDB.BSATN.ITypeRegistrar registrar) => new(
                    SourceName: nameof({{{Identifier}}}),
                    Params: [{{{MemberDeclaration.GenerateDefs(Args)}}}],
                    ReturnType: {{{returnTypeExpr}}},
                    Visibility: SpacetimeDB.Internal.FunctionVisibility.ClientCallable
                );

                public static byte[] Invoke(BinaryReader reader, {{{contextType}}} ctx) {
                    {{{paramReads}}}{{{invokeBody}}}
                }
            }
            """;
    }

    public Scope.Extensions GenerateSchedule()
    {
        var extensions = new Scope.Extensions(Scope, FullName);
        var functionName = string.IsNullOrEmpty(CanonicalName)
            ? $"nameof({Identifier})"
            : SymbolDisplay.FormatLiteral(CanonicalName!, true);
        if (managedAccess)
        {
            extensions.Contents.Append(
                $$"""
                [System.Diagnostics.CodeAnalysis.Experimental("STDB_UNSTABLE")]
                public static void VolatileNonatomicScheduleImmediate{{Name}}({{string.Join(
                    ", ",
                    Args.Select(a => $"{a.Type.Name} {a.Identifier}")
                )}}) =>
                    throw new System.NotSupportedException("VolatileNonatomicScheduleImmediate is unavailable in managed module tests. Call the function directly.");

                [System.Diagnostics.CodeAnalysis.Experimental("STDB_UNSTABLE")]
                public static void VolatileNonatomicScheduleImmediate{{Name}}<__Context>(__Context __context{{string.Concat(
                    Args.Select(a => $", {a.Type.Name} {a.Identifier}")
                )}})
                    where __Context : global::SpacetimeDB.Internal.IModuleContext =>
                    throw new System.NotSupportedException("VolatileNonatomicScheduleImmediate is unavailable in managed module tests. Call the function directly.");
                """
            );
            return extensions;
        }
        if (declaringAssembly is not null)
        {
            var cacheName = $"__Schedule{Name}Name";
            extensions.Contents.Append(
                $$"""
                private static string {{cacheName}} => field ??= global::SpacetimeDB.Internal.Module.ResolveFunctionName({{SymbolDisplay.FormatLiteral(
                    declaringAssembly,
                    true
                )}}, nameof({{Identifier}}), {{(string.IsNullOrEmpty(CanonicalName) ? "null" : SymbolDisplay.FormatLiteral(CanonicalName!, true))}});
                
                """
            );
            functionName = cacheName;
        }

        // Mark the API as unstable. We use name `STDB_UNSTABLE` because:
        // 1. It's a close equivalent of the `unstable` Cargo feature in Rust.
        // 2. Our diagnostic IDs use either BSATN or STDB prefix depending on the package.
        // 3. We don't expect to mark individual experimental features with numeric IDs, so we don't use the standard 1234 suffix.
        extensions.Contents.Append(
            $$"""
            [System.Diagnostics.CodeAnalysis.Experimental("STDB_UNSTABLE")]
            public static void VolatileNonatomicScheduleImmediate{{Name}}({{string.Join(
                ", ",
                Args.Select(a => $"{a.Type.Name} {a.Identifier}")
            )}}) {
                using var stream = new MemoryStream();
                using var writer = new BinaryWriter(stream);
                {{string.Join(
                    "\n",
                    Args.Select(a => $"new {a.Type.ToBSATNString()}().Write(writer, {a.Identifier});")
                )}}
                SpacetimeDB.Internal.ProcedureExtensions.VolatileNonatomicScheduleImmediate({{functionName}}, stream);
            }
            """
        );

        if (declaringAssembly is not null)
        {
            extensions.Contents.Append(
                ImmediateSchedule.GenerateContextOverload(
                    Name,
                    Identifier,
                    declaringAssembly,
                    CanonicalName,
                    Args,
                    "SpacetimeDB.Internal.ProcedureExtensions"
                )
            );
        }

        return extensions;
    }
}

record HttpHandlerDeclaration
{
    public readonly string Name;
    public readonly string FullName;
    private readonly bool HasWrongSignature;
    private readonly bool sharedContexts;

    public string Identifier => EscapeIdentifier(Name);

    public HttpHandlerDeclaration(GeneratorAttributeSyntaxContext context, DiagReporter diag)
    {
        sharedContexts = Module.UsesSharedContexts(context.SemanticModel.Compilation);
        var methodSyntax = (MethodDeclarationSyntax)context.TargetNode;
        var method = (IMethodSymbol)context.TargetSymbol;
        MigrationDeclaration.ReportIfInDropped(method, "HTTP handler", diag);
        var compilation = context.SemanticModel.Compilation;

        if (method.Arity != 0 || method.Parameters.Length != 2)
        {
            diag.Report(ErrorDescriptor.HttpHandlerSignature, methodSyntax);
            HasWrongSignature = true;
        }

        if (
            method.Parameters.FirstOrDefault()?.Type
                is not INamedTypeSymbol
                {
                    Name: "HandlerContext",
                    Arity: 0,
                    ContainingType: null,
                    ContainingNamespace:
                    { Name: "SpacetimeDB", ContainingNamespace: { IsGlobalNamespace: true } }
                }
            && methodSyntax.ParameterList.Parameters.FirstOrDefault()?.Type
                is not IdentifierNameSyntax { Identifier.ValueText: "HandlerContext" }
            && methodSyntax.ParameterList.Parameters.FirstOrDefault()?.Type
                is not QualifiedNameSyntax
                {
                    Left: IdentifierNameSyntax { Identifier.ValueText: "SpacetimeDB" },
                    Right: IdentifierNameSyntax { Identifier.ValueText: "HandlerContext" }
                }
            && methodSyntax.ParameterList.Parameters.FirstOrDefault()?.Type
                is not QualifiedNameSyntax
                {
                    Left: AliasQualifiedNameSyntax
                    {
                        Alias.Identifier.ValueText: "global",
                        Name: IdentifierNameSyntax { Identifier.ValueText: "SpacetimeDB" }
                    },
                    Right: IdentifierNameSyntax { Identifier.ValueText: "HandlerContext" }
                }
        )
        {
            diag.Report(ErrorDescriptor.HttpHandlerContextParam, methodSyntax);
            HasWrongSignature = true;
        }

        if (
            method.Parameters.ElementAtOrDefault(1)?.Type is not { } requestType
            || compilation.GetTypeByMetadataName("SpacetimeDB.HttpRequest")
                is not { } expectedRequestType
            || !SymbolEqualityComparer.Default.Equals(requestType, expectedRequestType)
        )
        {
            diag.Report(ErrorDescriptor.HttpHandlerRequestParam, methodSyntax);
            HasWrongSignature = true;
        }

        if (
            compilation.GetTypeByMetadataName("SpacetimeDB.HttpResponse")
                is not { } expectedResponseType
            || !SymbolEqualityComparer.Default.Equals(method.ReturnType, expectedResponseType)
        )
        {
            diag.Report(ErrorDescriptor.HttpHandlerReturnType, methodSyntax);
            HasWrongSignature = true;
        }

        Name = method.Name;
        if (Name.Length >= 2)
        {
            var prefix = Name[..2];
            if (prefix is "__" or "on" or "On")
            {
                diag.Report(ErrorDescriptor.HttpHandlerReservedPrefix, (methodSyntax, prefix));
            }
        }

        FullName = SymbolToName(method);
    }

    public string GenerateClass()
    {
        var body =
            HasWrongSignature
                ? "throw new System.InvalidOperationException(\"Invalid HTTP handler signature.\");"
            : sharedContexts ? $"return {FullName}(ctx, request);"
            : $"return {FullName}((SpacetimeDB.HandlerContext)ctx, request);";
        // On .NET 10 the runtime creates the concrete context, so no cast is needed.
        var contextType = sharedContexts
            ? "SpacetimeDB.HandlerContext"
            : "SpacetimeDB.HandlerContextBase";

        return $$"""
            sealed class {{Identifier}} : SpacetimeDB.Internal.IHttpHandler {
                public SpacetimeDB.Internal.RawHttpHandlerDefV10 MakeHandlerDef() => new(
                    SourceName: nameof({{Identifier}})
                );

                public static SpacetimeDB.HttpResponse Invoke(
                    {{contextType}} ctx,
                    SpacetimeDB.HttpRequest request
                ) {
                    {{body}}
                }
            }
            """;
    }
}

record HttpRouterDeclaration
{
    public readonly string FullName;
    public readonly bool IsValid;

    public HttpRouterDeclaration(GeneratorAttributeSyntaxContext context, DiagReporter diag)
    {
        var methodSyntax = (MethodDeclarationSyntax)context.TargetNode;
        var method = (IMethodSymbol)context.TargetSymbol;
        MigrationDeclaration.ReportIfInDropped(method, "HTTP router", diag);
        var compilation = context.SemanticModel.Compilation;

        if (
            !method.IsStatic
            || method.Arity != 0
            || method.Parameters.Length != 0
            || compilation.GetTypeByMetadataName("SpacetimeDB.Router") is not { } expectedRouterType
            || !SymbolEqualityComparer.Default.Equals(method.ReturnType, expectedRouterType)
        )
        {
            diag.Report(ErrorDescriptor.HttpRouterSignature, methodSyntax);
        }
        else
        {
            IsValid = true;
        }

        FullName = SymbolToName(method);
    }
}

record ClientVisibilityFilterDeclaration
{
    public readonly string FullName;

    public string GlobalName => $"global::{FullName}";

    public ClientVisibilityFilterDeclaration(
        GeneratorAttributeSyntaxContext context,
        DiagReporter diag
    )
    {
        var fieldSymbol = (IFieldSymbol)context.TargetSymbol;
        MigrationDeclaration.ReportIfInDropped(fieldSymbol, "Client visibility filter", diag);

        if (
            !fieldSymbol.IsStatic
            || !fieldSymbol.IsReadOnly
            || fieldSymbol.DeclaredAccessibility != Accessibility.Public
        )
        {
            diag.Report(ErrorDescriptor.ClientVisibilityNotPublicStaticReadonly, fieldSymbol);
        }

        if (fieldSymbol.Type.ToString() is not "SpacetimeDB.Filter")
        {
            diag.Report(ErrorDescriptor.ClientVisibilityNotFilter, fieldSymbol);
        }

        FullName = SymbolToName(fieldSymbol);
    }
}

record AssemblyTableAccessor(string Name, string TypeName);

record AssemblyDeclaration(
    string Identity,
    string DescriptorTypeName,
    EquatableArray<NamespaceDeclaration> Mounts,
    string RootOnlyDeclarations,
    string OutboxTables,
    string? CaseConversionPolicy,
    EquatableArray<AssemblyTableAccessor> Tables,
    EquatableArray<AssemblyTableAccessor> ReadOnlyTables,
    EquatableArray<AssemblyTableAccessor> Queries
);

[Generator]
public class Module : IIncrementalGenerator
{
    internal static bool UsesSharedContexts(Compilation compilation) =>
        HasPreprocessorSymbol(compilation, "NET10_0_OR_GREATER");

    /// <summary>
    /// .NET 10 modules access tables through managed handles, except WASM AOT builds,
    /// which keep the int-based instance accessors.
    /// </summary>
    internal static bool UsesManagedAccess(Compilation compilation) =>
        UsesSharedContexts(compilation)
        && !HasPreprocessorSymbol(compilation, "SPACETIMEDB_WASM_AOT");

    private static bool HasPreprocessorSymbol(Compilation compilation, string symbol) =>
        compilation.SyntaxTrees.Any(tree =>
            tree.Options is CSharpParseOptions options
            && options.PreprocessorSymbolNames.Contains(symbol)
        );

    internal static string AssemblyNamespace(IAssemblySymbol assembly)
    {
        var name = Regex.Replace(assembly.Name, @"[^A-Za-z0-9_]", "_");

        if (name.Length == 0 || char.IsDigit(name[0]))
        {
            name = "_" + name;
        }

        using var sha256 = System.Security.Cryptography.SHA256.Create();
        var hash = sha256.ComputeHash(
            System.Text.Encoding.UTF8.GetBytes(assembly.Identity.ToString())
        );
        var suffix = string.Concat(hash.Take(8).Select(b => b.ToString("X2")));

        return $"SpacetimeDB.Generated.{name}_{suffix}";
    }

    private static string IndentGeneratedCode(string code, int spaces) =>
        code.Replace("\n", "\n" + new string(' ', spaces));

    private static bool NeedsNamespaceContainer(CompositionNode node) =>
        node.Children.Array.Length != 0 || node.Contributors.Array.Length > 1;

    private static string NamespaceContainerType(
        CompositionNode node,
        string container,
        string extensionNamespace,
        Dictionary<string, AssemblyDeclaration> assemblies
    ) =>
        NeedsNamespaceContainer(node)
            ? $"global::{extensionNamespace}.NamespaceAccessors.Scope{node.Id}.{container}"
            : $"{assemblies[node.Contributors.Array[0]].DescriptorTypeName}.{container}";

    private static string GenerateNamespaceContainers(
        IEnumerable<CompositionNode> nodes,
        string extensionNamespace,
        Dictionary<string, AssemblyDeclaration> assemblies,
        SourceProductionContext context
    )
    {
        var scopes = new List<string>();
        foreach (var node in nodes.Where(node => node.Id != 0 && NeedsNamespaceContainer(node)))
        {
            var containers = new List<string>();
            foreach (var container in new[] { "Tables", "ReadOnlyTables", "Queries" })
            {
                var members = new List<string>();
                var used = new Dictionary<string, string>(StringComparer.Ordinal)
                {
                    ["Tables"] = "generated namespace container",
                    ["ReadOnlyTables"] = "generated namespace container",
                    ["Queries"] = "generated namespace container",
                    ["__instanceId"] = "generated instance field",
                };
                foreach (var contributor in node.Contributors)
                {
                    var assembly = assemblies[contributor];
                    var tables = container switch
                    {
                        "Tables" => assembly.Tables,
                        "Queries" => assembly.Queries,
                        _ => assembly.ReadOnlyTables,
                    };
                    var invocation = container == "Queries" ? "()" : "";
                    foreach (var table in tables)
                    {
                        if (used.TryGetValue(table.Name, out var previous))
                        {
                            if (container == "Tables")
                            {
                                context.ReportDiagnostic(
                                    ErrorDescriptor.NamespaceAccessorCollision.ToDiag(
                                        ($"{node.AccessorPath}.{table.Name}", previous, contributor)
                                    )
                                );
                            }
                            continue;
                        }
                        used.Add(table.Name, contributor);
                        members.Add(
                            $"public {table.TypeName} {EscapeIdentifier(table.Name)}{invocation} => new {assembly.DescriptorTypeName}.{container}(__owner).{EscapeIdentifier(table.Name)}{invocation};"
                        );
                    }
                }
                foreach (var child in node.Children)
                {
                    var mount = child.Mount!;
                    if (used.TryGetValue(mount.Accessor, out var previous))
                    {
                        if (container == "Tables")
                        {
                            context.ReportDiagnostic(
                                ErrorDescriptor.NamespaceAccessorCollision.ToDiag(
                                    (
                                        $"{node.AccessorPath}.{mount.Accessor}",
                                        previous,
                                        mount.AssemblyIdentity
                                    )
                                )
                            );
                        }
                        continue;
                    }
                    used.Add(mount.Accessor, mount.AssemblyIdentity);
                    members.Add(
                        $"public {NamespaceContainerType(child, container, extensionNamespace, assemblies)} {mount.AccessorIdentifier} => new(NamespaceBindings.Child{child.Id}.Select(__owner));"
                    );
                }
                containers.Add(
                    $$"""
                    public readonly struct {{container}} {
                        private readonly {{(
                        container == "Queries" ? "global::SpacetimeDB.QueryBuilder"
                        : container == "Tables" ? "global::SpacetimeDB.Internal.Local"
                        : "global::SpacetimeDB.Internal.LocalReadOnly"
                    )}} __owner;
                        public {{container}}({{(
                        container == "Queries" ? "global::SpacetimeDB.QueryBuilder"
                        : container == "Tables" ? "global::SpacetimeDB.Internal.Local"
                        : "global::SpacetimeDB.Internal.LocalReadOnly"
                    )}} owner) { __owner = owner; }
                        {{IndentGeneratedCode(string.Join("\n", members), 4)}}
                    }
                    """
                );
            }
            scopes.Add(
                $$"""
                public static class Scope{{node.Id}} {
                    {{IndentGeneratedCode(string.Join("\n", containers), 4)}}
                }
                """
            );
        }
        return scopes.Count == 0
            ? ""
            : $$"""
                public static class NamespaceAccessors {
                    {{IndentGeneratedCode(string.Join("\n", scopes), 4)}}
                }
                """;
    }

    private static string GenerateContextSelectors(
        CompositionNode[] nodes,
        SourceProductionContext context
    )
    {
        if (nodes.Length == 1)
        {
            return "";
        }
        var scopes = new List<string>();
        foreach (var node in nodes)
        {
            foreach (var child in node.Children)
            {
                var accessor = child.Mount!.Accessor;
                if (
                    accessor == "__context"
                    || accessor == "__instanceId"
                    || accessor == $"Scope{node.Id}"
                )
                {
                    context.ReportDiagnostic(
                        ErrorDescriptor.NamespaceAccessorCollision.ToDiag(
                            (
                                child.AccessorPath,
                                "generated context selector",
                                child.Mount.AssemblyIdentity
                            )
                        )
                    );
                }
            }
            var members = node.Children.Select(
                (child, index) =>
                    $"public Scope{child.Id}<TContext> {child.Mount!.AccessorIdentifier} => new(__context, NamespaceBindings.{(node.Id == 0 ? $"Mount{index}" : $"Child{child.Id}")}.ResolveContext(__context, __instanceId));"
            );
            scopes.Add(
                $$"""
                public readonly struct Scope{{node.Id}}<TContext> : global::SpacetimeDB.Internal.IModuleContext
                    where TContext : global::SpacetimeDB.Internal.IModuleContext<TContext>
                {
                    private readonly TContext __context;
                    private readonly int __instanceId;
                    int global::SpacetimeDB.Internal.IModuleContext.InstanceId => __instanceId;
                    public Scope{{node.Id}}(TContext context, int instanceId) { __context = context; __instanceId = instanceId; }
                    public static implicit operator TContext(Scope{{node.Id}}<TContext> selection) => selection.__context.SelectInstance(selection.__instanceId);
                    {{IndentGeneratedCode(string.Join("\n", members), 4)}}
                }
                """
            );
        }
        return $$"""
            public static class ContextSelectors {
                {{IndentGeneratedCode(string.Join("\n", scopes), 4)}}
                extension<TContext>(TContext context)
                    where TContext : global::SpacetimeDB.Internal.IModuleContext<TContext>
                {
                    public Scope0<TContext> As => new(context, context.InstanceId);
                }
            }
            """;
    }

    internal static IEnumerable<IAssemblySymbol> TraverseAssemblies(
        IEnumerable<IAssemblySymbol> references,
        CancellationToken cancellationToken
    )
    {
        var visited = new HashSet<AssemblyIdentity>();
        var pending = new Stack<IAssemblySymbol>(references);
        while (pending.Count > 0)
        {
            cancellationToken.ThrowIfCancellationRequested();
            var reference = pending.Pop();
            if (!visited.Add(reference.Identity))
                continue;

            yield return reference;
            foreach (
                var dependency in reference.Modules.SelectMany(module =>
                    module.ReferencedAssemblySymbols
                )
            )
                pending.Push(dependency);
        }
    }

    internal static INamedTypeSymbol? GetModuleDescriptor(
        IAssemblySymbol assembly,
        INamedTypeSymbol markerType
    )
    {
        var marker = assembly
            .GetAttributes()
            .FirstOrDefault(attribute =>
                SymbolEqualityComparer.Default.Equals(attribute.AttributeClass, markerType)
            );
        return
            marker is { ConstructorArguments.Length: 1 }
            && marker.ConstructorArguments[0].Kind == TypedConstantKind.Type
            ? marker.ConstructorArguments[0].Value as INamedTypeSymbol
            : null;
    }

    private static EquatableArray<AssemblyDeclaration> DiscoverAssemblies(
        Compilation compilation,
        DiagReporter diag,
        CancellationToken cancellationToken
    )
    {
        cancellationToken.ThrowIfCancellationRequested();
        if (
            !compilation.SyntaxTrees.Any(tree =>
                tree.Options is CSharpParseOptions options
                && options.PreprocessorSymbolNames.Contains("NET10_0_OR_GREATER")
            )
        )
        {
            return new(ImmutableArray<AssemblyDeclaration>.Empty);
        }

        var markerType = compilation.GetTypeByMetadataName("SpacetimeDB.ModuleDescriptorAttribute");
        if (markerType is null)
        {
            return new(ImmutableArray<AssemblyDeclaration>.Empty);
        }

        var assemblies = new List<AssemblyDeclaration>();
        var symbols = new Dictionary<string, IAssemblySymbol>(StringComparer.Ordinal);
        foreach (
            var assembly in TraverseAssemblies(
                compilation.SourceModule.ReferencedAssemblySymbols,
                cancellationToken
            )
        )
        {
            if (GetModuleDescriptor(assembly, markerType) is not { } descriptor)
            {
                continue;
            }

            symbols.Add(assembly.Identity.ToString(), assembly);
            assemblies.Add(
                new AssemblyDeclaration(
                    assembly.Identity.ToString(),
                    descriptor.ToDisplayString(SymbolDisplayFormat.FullyQualifiedFormat),
                    new(ImmutableArray<NamespaceDeclaration>.Empty),
                    ReadConstant("RootOnlyDeclarations") ?? "",
                    ReadConstant("OutboxTables") ?? "",
                    ReadConstant("CaseConversionPolicy"),
                    ReadAccessors("Tables"),
                    ReadAccessors("ReadOnlyTables"),
                    new(
                        descriptor
                            .GetTypeMembers("Queries")
                            .SelectMany(type => type.GetMembers())
                            .OfType<IMethodSymbol>()
                            .Where(method =>
                                method.DeclaredAccessibility == Accessibility.Public
                                && method.MethodKind == MethodKind.Ordinary
                                && method.Parameters.IsEmpty
                                && !method.IsStatic
                            )
                            .Select(method => new AssemblyTableAccessor(
                                method.Name,
                                method.ReturnType.ToDisplayString(
                                    SymbolDisplayFormat.FullyQualifiedFormat
                                )
                            ))
                            .ToImmutableArray()
                    )
                )
            );

            string? ReadConstant(string name) =>
                descriptor.GetMembers(name).OfType<IFieldSymbol>().FirstOrDefault()?.ConstantValue
                as string;

            EquatableArray<AssemblyTableAccessor> ReadAccessors(string container) =>
                new(
                    descriptor
                        .GetTypeMembers(container)
                        .SelectMany(type => type.GetMembers())
                        .OfType<IPropertySymbol>()
                        .Where(property => property.DeclaredAccessibility == Accessibility.Public)
                        .Select(property => new AssemblyTableAccessor(
                            property.Name,
                            property.Type.ToDisplayString(SymbolDisplayFormat.FullyQualifiedFormat)
                        ))
                        .ToImmutableArray()
                );
        }

        // Read mounts after discovery so markers can target any descriptor-bearing dependency.
        return new(
            assemblies
                .OrderBy(assembly => assembly.Identity, StringComparer.Ordinal)
                .Select(assembly =>
                    assembly with
                    {
                        Mounts = NamespaceDeclaration.Parse(
                            compilation,
                            symbols[assembly.Identity],
                            symbols.Keys,
                            assembly.Tables.Select(table => table.Name),
                            diag,
                            cancellationToken
                        ),
                    }
                )
                .ToImmutableArray()
        );
    }

    private static string EscapeStringLiteral(string s) =>
        s.Replace("\\", "\\\\")
            .Replace("\"", "\\\"")
            .Replace("\r", "\\r")
            .Replace("\n", "\\n")
            .Replace("\t", "\\t");

    /// <summary>
    /// Collects distinct items from a source sequence, ensuring no duplicate export names exist.
    /// </summary>
    /// <typeparam name="T">The type of items being collected</typeparam>
    /// <param name="kind">The category/type of items being collected (used for error messages)</param>
    /// <param name="context">The incremental generator context for reporting diagnostics</param>
    /// <param name="source">The source sequence of items to process</param>
    /// <param name="toExportName">Function to get the export name for an item (used for deduplication)</param>
    /// <param name="toFullName">Function to get the full name of an item (used for error messages)</param>
    /// <returns>An incremental value provider containing the distinct items</returns>
    private static IncrementalValueProvider<EquatableArray<T>> CollectDistinct<T>(
        string kind,
        IncrementalGeneratorInitializationContext context,
        IncrementalValuesProvider<T> source,
        Func<T, string> toExportName,
        Func<T, string> toFullName
    )
        where T : IEquatable<T> =>
        CollectDistinct(kind, context, source.Collect(), toExportName, toFullName);

    private static IncrementalValueProvider<EquatableArray<T>> CollectDistinct<T>(
        string kind,
        IncrementalGeneratorInitializationContext context,
        IncrementalValueProvider<ImmutableArray<T>> collected,
        Func<T, string> toExportName,
        Func<T, string> toFullName
    )
        where T : IEquatable<T>
    {
        var results = collected.Select(
            (collected, ct) =>
                DiagReporter.With(
                    Location.None,
                    diag =>
                    {
                        var grouped = collected
                            .GroupBy(toExportName)
                            // Sort tables and reducers by name to match Rust behaviour.
                            // Not really important outside of testing, but for testing
                            // it matters because we commit module-bindings
                            // so they need to match 1:1 between different langs.
                            .OrderBy(g => g.Key);

                        foreach (var group in grouped.Where(group => group.Count() > 1))
                        {
                            diag.Report(
                                ErrorDescriptor.DuplicateExport,
                                (kind, group.Key, group.Select(toFullName))
                            );
                        }

                        return new EquatableArray<T>(
                            // Only return first item from each group.
                            // We already reported duplicates ourselves, and don't want MSBuild to produce lots of duplicate errors too.
                            grouped.Select(Enumerable.First).ToImmutableArray()
                        );
                    }
                )
        );

        context.RegisterSourceOutput(
            results,
            (context, results) =>
            {
                foreach (var result in results.Diag)
                {
                    context.ReportDiagnostic(result);
                }
            }
        );

        return results
            .Select((result, ct) => result.Parsed)
            .WithTrackingName($"SpacetimeDB.{kind}.Collect");
    }

    private static (
        TTableAccessors tableAccessors,
        TSettings settings,
        TTableDecls tableDecls,
        TReducers addReducers,
        TProcedures addProcedures,
        THttpHandlers addHttpHandlers,
        TReadOnlyAccessors readOnlyAccessors,
        THttpRouters httpRouters,
        TViews views,
        TRlsFilters rlsFilters,
        TColumnDefaultValues columnDefaultValues
    ) FlattenModuleOutputInputs<
        TTableAccessors,
        TSettings,
        TTableDecls,
        TReducers,
        TProcedures,
        THttpHandlers,
        TReadOnlyAccessors,
        THttpRouters,
        TViews,
        TRlsFilters,
        TColumnDefaultValues
    >(
        (
            (
                (
                    (
                        (
                            (
                                (
                                    (((TTableAccessors, TSettings), TTableDecls), TReducers),
                                    TProcedures
                                ),
                                THttpHandlers
                            ),
                            TReadOnlyAccessors
                        ),
                        THttpRouters
                    ),
                    TViews
                ),
                TRlsFilters
            ),
            TColumnDefaultValues
        ) tuple
    )
    {
        var (
            (
                (
                    (
                        (
                            (
                                (
                                    (((tableAccessors, settings), tableDecls), addReducers),
                                    addProcedures
                                ),
                                addHttpHandlers
                            ),
                            readOnlyAccessors
                        ),
                        httpRouters
                    ),
                    views
                ),
                rlsFilters
            ),
            columnDefaultValues
        ) = tuple;

        return (
            tableAccessors,
            settings,
            tableDecls,
            addReducers,
            addProcedures,
            addHttpHandlers,
            readOnlyAccessors,
            httpRouters,
            views,
            rlsFilters,
            columnDefaultValues
        );
    }

    public void Initialize(IncrementalGeneratorInitializationContext context)
    {
        var isTestProject = TestModule.IsTestProject(context);
        TestModule.Register(context, isTestProject);
        var environmentDeclarations = Environment.Declarations(context);
        Environment.Register(context, environmentDeclarations, isTestProject);
        var settings = context
            .SyntaxProvider.ForAttributeWithMetadataName(
                fullyQualifiedMetadataName: typeof(SettingsAttribute).FullName,
                predicate: (node, ct) => true,
                transform: (context, ct) =>
                    context.ParseWithDiags(diag => new SettingsDeclaration(context, diag))
            )
            .ReportDiagnostics(context)
            .WithTrackingName("SpacetimeDB.Settings.Parse");

        var settingsArray = CollectDistinct(
            "Settings",
            context,
            settings,
            s => s.FullName,
            s => s.FullName
        );

        var rowTables = context
            .SyntaxProvider.ForAttributeWithMetadataName(
                fullyQualifiedMetadataName: typeof(TableAttribute).FullName,
                predicate: (node, ct) => true, // already covered by attribute restrictions
                transform: (context, ct) =>
                    context.ParseWithDiags(diag => new TableDeclaration(context, diag))
            )
            .ReportDiagnostics(context)
            .WithTrackingName("SpacetimeDB.Table.Parse");

        var outboxTables = context
            .SyntaxProvider.ForAttributeWithMetadataName(
                fullyQualifiedMetadataName: typeof(OutboxAttribute).FullName,
                predicate: (node, ct) => true,
                transform: (context, ct) =>
                    context.ParseWithDiags(diag =>
                    {
                        // Leave the struct to its [Table] parse.
                        if (
                            context
                                .TargetSymbol.GetAttributes()
                                .Any(a =>
                                    a.AttributeClass?.ToString() == typeof(TableAttribute).FullName
                                )
                        )
                        {
                            diag.Report(
                                ErrorDescriptor.InvalidOutboxDeclaration,
                                (
                                    context.Attributes[0],
                                    $"{context.TargetSymbol.Name} has [Outbox], so it can't also have [Table]."
                                )
                            );
                            return null!;
                        }
                        return new TableDeclaration(context, diag);
                    })
            )
            .ReportDiagnostics(context)
            .WithTrackingName("SpacetimeDB.Outbox.Parse");

        context.RegisterSourceOutput(
            context
                .SyntaxProvider.ForAttributeWithMetadataName(
                    fullyQualifiedMetadataName: typeof(global::SpacetimeDB.Index.DirectAttribute).FullName!,
                    predicate: (node, ct) => true, // already covered by attribute restrictions
                    transform: (context, ct) =>
                        context.TargetSymbol is not IFieldSymbol field
                        || field
                            .ContainingType.GetAttributes()
                            .Any(a =>
                                a.AttributeClass?.ToString() == typeof(TableAttribute).FullName
                                || a.AttributeClass?.ToString() == typeof(OutboxAttribute).FullName
                            )
                            ? null
                            : ErrorDescriptor.InvalidDirectIndex.ToDiag(
                                (context.Attributes[0], "[Index.Direct] requires a [Table] column.")
                            )
                )
                .Where(diag => diag is not null),
            (ctx, diag) => ctx.ReportDiagnostic(diag!)
        );

        foreach (var tables in new[] { rowTables, outboxTables })
        {
            tables
                .Select((t, ct) => t.ToRowExtensions())
                .WithTrackingName("SpacetimeDB.Table.GenerateExtensions")
                .RegisterSourceOutputs(context);

            tables
                .SelectMany((t, ct) => t.GenerateDroppedHandle())
                .WithTrackingName("SpacetimeDB.Table.GenerateDroppedHandle")
                .RegisterSourceOutputs(context);
        }

        // Collects both kinds of tables through `map`. Merging only after collecting keeps the
        // work before it per table.
        IncrementalValueProvider<ImmutableArray<T>> CollectTables<T>(
            Func<IncrementalValuesProvider<TableDeclaration>, IncrementalValuesProvider<T>> map
        ) =>
            map(rowTables)
                .Collect()
                .Combine(map(outboxTables).Collect())
                .Select((pair, ct) => pair.Left.AddRange(pair.Right));

        // Collected before dropped tables are filtered out below, since they're what this registers.
        var droppedTableRegistrations = CollectTables(tables =>
                tables
                    .SelectMany((t, ct) => t.GenerateDroppedRegistrations())
                    .WithTrackingName("SpacetimeDB.Table.GenerateDroppedRegistrations")
            )
            .Select(
                (registrations, ct) =>
                    new EquatableArray<TableDeclaration.DroppedTableRegistration>(registrations)
            );

        // Tables declared in a migration get their row extensions and handles above, but aren't
        // tables of the module: dropped tables are the old schema's, and a table outside Dropped
        // is reported.
        rowTables = rowTables.Where(t => !t.isInMigration);
        outboxTables = outboxTables.Where(t => !t.isInMigration);

        var viewDeclarations = context
            .SyntaxProvider.ForAttributeWithMetadataName(
                fullyQualifiedMetadataName: typeof(ViewAttribute).FullName!,
                predicate: (node, _) => node is MethodDeclarationSyntax,
                transform: (ctx, _) => ctx.ParseWithDiags(diag => new ViewDeclaration(ctx, diag))
            )
            .ReportDiagnostics(context)
            .WithTrackingName("SpacetimeDB.View.Parse");

        var views = CollectDistinct(
            "View",
            context,
            viewDeclarations,
            v => v.Name,
            v => v.FullName
        );

        var tableDecls = CollectDistinct(
            "TableDecl",
            context,
            CollectTables(t => t),
            t => t.FullName,
            t => t.FullName
        );

        var reducers = context
            .SyntaxProvider.ForAttributeWithMetadataName(
                fullyQualifiedMetadataName: typeof(ReducerAttribute).FullName,
                predicate: (node, ct) => true, // already covered by attribute restrictions
                transform: (context, ct) =>
                    context.ParseWithDiags(diag => new ReducerDeclaration(context, diag))
            )
            .ReportDiagnostics(context)
            .WithTrackingName("SpacetimeDB.Reducer.Parse");

        reducers
            .Select((r, ct) => r.GenerateSchedule())
            .WithTrackingName("SpacetimeDB.Reducer.GenerateSchedule")
            .RegisterSourceOutputs(context);

        context.RegisterSourceOutput(
            reducers
                .Where(r => r.Kind != ReducerKind.UserDefined)
                .Collect()
                .SelectMany(
                    (reducers, ct) =>
                        reducers
                            .GroupBy(r => r.Kind)
                            .Where(group => group.Count() > 1)
                            .Select(group =>
                                ErrorDescriptor.DuplicateSpecialReducer.ToDiag(
                                    (group.Key, group.Select(r => r.FullName))
                                )
                            )
                ),
            (ctx, diag) => ctx.ReportDiagnostic(diag)
        );

        context.RegisterSourceOutput(
            context
                .SyntaxProvider.ForAttributeWithMetadataName(
                    fullyQualifiedMetadataName: typeof(OnResultAttribute).FullName,
                    predicate: (node, ct) => true, // already covered by attribute restrictions
                    transform: (context, ct) =>
                        context
                            .TargetSymbol.GetAttributes()
                            .Any(a =>
                                a.AttributeClass?.ToString() == typeof(ReducerAttribute).FullName
                            )
                            ? null
                            : ErrorDescriptor.InvalidOnResult.ToDiag(
                                (
                                    (MethodDeclarationSyntax)context.TargetNode,
                                    "[OnResult] needs [Reducer]."
                                )
                            )
                )
                .Where(diag => diag is not null),
            (ctx, diag) => ctx.ReportDiagnostic(diag!)
        );

        var addReducers = CollectDistinct(
            "Reducer",
            context,
            reducers
                .Select(
                    (r, ct) =>
                        (
                            r.Name,
                            r.FullName,
                            r.CanonicalName,
                            r.Kind,
                            Class: r.GenerateClass(),
                            r.OnResult
                        )
                )
                .WithTrackingName("SpacetimeDB.Reducer.GenerateClass"),
            r => r.Name,
            r => r.FullName
        );

        var procedures = context
            .SyntaxProvider.ForAttributeWithMetadataName(
                fullyQualifiedMetadataName: typeof(ProcedureAttribute).FullName,
                predicate: (node, ct) => true, // already covered by attribute restrictions
                transform: (context, ct) =>
                    context.ParseWithDiags(diag => new ProcedureDeclaration(context, diag))
            )
            .ReportDiagnostics(context)
            .WithTrackingName("SpacetimeDB.Procedure.Parse");

        procedures
            .Select((p, ct) => p.GenerateSchedule())
            .WithTrackingName("SpacetimeDB.Procedure.GenerateSchedule")
            .RegisterSourceOutputs(context);

        var addProcedures = CollectDistinct(
            "Procedure",
            context,
            procedures
                .Select((p, ct) => (p.Name, p.FullName, p.CanonicalName, Class: p.GenerateClass()))
                .WithTrackingName("SpacetimeDB.Procedure.GenerateClass"),
            p => p.Name,
            p => p.FullName
        );

        var httpHandlers = context
            .SyntaxProvider.ForAttributeWithMetadataName(
                fullyQualifiedMetadataName: typeof(HttpHandlerAttribute).FullName,
                predicate: (node, ct) => true,
                transform: (context, ct) =>
                    context.ParseWithDiags(diag => new HttpHandlerDeclaration(context, diag))
            )
            .ReportDiagnostics(context)
            .WithTrackingName("SpacetimeDB.HttpHandler.Parse");

        var addHttpHandlers = CollectDistinct(
            "HttpHandler",
            context,
            httpHandlers
                .Select((h, ct) => (h.Name, h.FullName, Class: h.GenerateClass()))
                .WithTrackingName("SpacetimeDB.HttpHandler.GenerateClass"),
            h => h.Name,
            h => h.FullName
        );

        var httpRouters = context
            .SyntaxProvider.ForAttributeWithMetadataName(
                fullyQualifiedMetadataName: typeof(HttpRouterAttribute).FullName,
                predicate: (node, ct) => true,
                transform: (context, ct) =>
                    context.ParseWithDiags(diag => new HttpRouterDeclaration(context, diag))
            )
            .ReportDiagnostics(context)
            .Collect()
            .Select((routers, ct) => new EquatableArray<HttpRouterDeclaration>(routers))
            .WithTrackingName("SpacetimeDB.HttpRouter.Collect");

        var parsedMigrations = context
            .SyntaxProvider.ForAttributeWithMetadataName(
                fullyQualifiedMetadataName: typeof(MigrationAttribute).FullName,
                predicate: (node, ct) => true, // already covered by attribute restrictions
                transform: (context, ct) =>
                    context.ParseWithDiags(diag => new MigrationDeclaration(context, diag))
            )
            .ReportDiagnostics(context)
            .WithTrackingName("SpacetimeDB.Migration.Parse");

        // Generated even for invalid migrations, so that `Migrate` doesn't add errors of its own.
        parsedMigrations
            .SelectMany((m, ct) => m.ToExtensions())
            .WithTrackingName("SpacetimeDB.Migration.GenerateContext")
            .RegisterSourceOutputs(context);

        var migrations = CollectDistinct(
            "Migration",
            context,
            parsedMigrations.Where(m => m.IsValid),
            m => m.Hash!,
            m => m.FullName
        );

        var migrationRegistrations = migrations
            .Combine(droppedTableRegistrations)
            .Select(
                (input, ct) =>
                {
                    var (declared, droppedTables) = input;
                    var sorted = declared
                        .OrderBy(m => m.Hash, StringComparer.Ordinal) // Sorted by hash, so the order doesn't depend on how declarations are spread over files. `__call_migration__` dispatches in the same order.
                        .ToArray();
                    var registrations = sorted.Select(m =>
                        m.GenerateRegistration(
                            droppedTables
                                .Where(t => t.Migration == m.FullName)
                                .OrderBy(t => t.Accessor, StringComparer.Ordinal)
                                .Select(t => t.Code)
                        )
                    );
                    return (
                        // The migration classes, in the order the host numbers them.
                        Names: new EquatableArray<string>(
                            sorted.Select(m => m.FullName).ToImmutableArray()
                        ),
                        Code: string.Join("\n", registrations)
                    );
                }
            );

        var tableAccessors = CollectDistinct(
            "Table",
            context,
            CollectTables(tables =>
                tables
                    .SelectMany((t, ct) => t.GenerateTableAccessors())
                    .WithTrackingName("SpacetimeDB.Table.GenerateTableAccessors")
            ),
            v => v.TableAccessorName,
            v => v.TableName
        );

        var readOnlyAccessors = CollectDistinct(
            "TableReadOnly",
            context,
            CollectTables(tables =>
                tables
                    .SelectMany((t, ct) => t.GenerateReadOnlyAccessors())
                    .WithTrackingName("SpacetimeDB.Table.GenerateReadOnlyAccessors")
            ),
            v => v.TableAccessorName + "ReadOnly",
            v => v.TableName
        );

        var rlsFilters = context
            .SyntaxProvider.ForAttributeWithMetadataName(
#pragma warning disable STDB_UNSTABLE
                fullyQualifiedMetadataName: typeof(ClientVisibilityFilterAttribute).FullName,
#pragma warning restore STDB_UNSTABLE
                predicate: (node, ct) => true,
                transform: (context, ct) =>
                    context.ParseWithDiags(diag => new ClientVisibilityFilterDeclaration(
                        context,
                        diag
                    ))
            )
            .ReportDiagnostics(context)
            .WithTrackingName("SpacetimeDB.ClientVisibilityFilter.Parse");

        var rlsFiltersArray = CollectDistinct(
            "ClientVisibilityFilter",
            context,
            rlsFilters,
            (f) => f.FullName,
            (f) => f.FullName
        );

        var columnDefaultValues = CollectDistinct(
            "ColumnDefaultValues",
            context,
            CollectTables(tables =>
                tables
                    .SelectMany((t, ct) => t.GenerateDefaultValues())
                    .WithTrackingName("SpacetimeDB.Table.GenerateDefaultValues")
            ),
            v => v.TableName + "_" + v.ColumnId,
            v => v.TableName + "_" + v.ColumnId
        );

        var moduleOutputInputs = tableAccessors
            .Combine(settingsArray)
            .Combine(tableDecls)
            .Combine(addReducers)
            .Combine(addProcedures)
            .Combine(addHttpHandlers)
            .Combine(readOnlyAccessors)
            .Combine(httpRouters)
            .Combine(views)
            .Combine(rlsFiltersArray)
            .Combine(columnDefaultValues)
            .Select((tuple, ct) => FlattenModuleOutputInputs(tuple));

        var environment = environmentDeclarations.Select(
            (types, _) =>
                (
                    HasDeclarations: types.Length != 0,
                    Registrations: Environment.RegistrationCode(types)
                )
        );
        var extensionNamespace = context
            .CompilationProvider.Select(
                (compilation, _) =>
                    (
                        Name: AssemblyNamespace(compilation.Assembly),
                        Identity: compilation.Assembly.Identity.ToString(),
                        SharedContexts: UsesSharedContexts(compilation),
                        ManagedAccess: UsesManagedAccess(compilation)
                    )
            )
            .Combine(environment)
            .Select(
                (input, _) =>
                {
                    var (assemblyInfo, environmentInfo) = input;
                    return (
                        assemblyInfo.Name,
                        assemblyInfo.Identity,
                        assemblyInfo.SharedContexts,
                        assemblyInfo.ManagedAccess,
                        HasEnvironment: environmentInfo.HasDeclarations,
                        EnvironmentRegistrations: environmentInfo.Registrations
                    );
                }
            );

        var referencedAssemblies = context
            .CompilationProvider.Combine(isTestProject)
            .SelectMany(
                (input, ct) =>
                    new[]
                    {
                        DiagReporter.With(
                            Location.None,
                            diag =>
                                input.Right
                                    ? new EquatableArray<AssemblyDeclaration>(
                                        ImmutableArray<AssemblyDeclaration>.Empty
                                    )
                                    : DiscoverAssemblies(input.Left, diag, ct)
                        ),
                    }
            )
            .ReportDiagnostics(context)
            .WithTrackingName("SpacetimeDB.Assembly.Discover")
            .Collect()
            .Select(
                (results, _) =>
                    results.Length == 0
                        ? new EquatableArray<AssemblyDeclaration>(
                            ImmutableArray<AssemblyDeclaration>.Empty
                        )
                        : results.Single()
            );
        var namespaceDeclarations = context
            .CompilationProvider.Combine(referencedAssemblies)
            .Combine(tableDecls)
            .SelectMany(
                (input, ct) =>
                {
                    var ((compilation, moduleAssemblies), tableDeclarations) = input;
                    return new[]
                    {
                        DiagReporter.With(
                            Location.None,
                            diag =>
                                NamespaceDeclaration.Parse(
                                    compilation,
                                    compilation.Assembly,
                                    moduleAssemblies.Select(assembly => assembly.Identity),
                                    tableDeclarations.SelectMany(t =>
                                        t.TableAccessors.Select(a => a.Name)
                                    ),
                                    diag,
                                    ct
                                )
                        ),
                    };
                }
            )
            .ReportDiagnostics(context)
            .WithTrackingName("SpacetimeDB.Namespace.Parse")
            .Collect();

        var composition = extensionNamespace
            .Combine(referencedAssemblies)
            .Combine(namespaceDeclarations)
            .SelectMany(
                (input, ct) =>
                    new[]
                    {
                        DiagReporter.With(
                            Location.None,
                            diag =>
                                ModuleComposition.Build(
                                    input.Left.Left.Identity,
                                    input.Right.SelectMany(mounts => mounts),
                                    input.Left.Right,
                                    diag,
                                    ct
                                )
                        ),
                    }
            )
            .ReportDiagnostics(context)
            .WithTrackingName("SpacetimeDB.Composition.Build");

        // Register the generated source code with the compilation context as part of module publishing
        // Once the compilation is complete, the generated code will be used to create tables and reducers in the database
        context.RegisterSourceOutput(
            moduleOutputInputs
                .Combine(migrationRegistrations)
                .Combine(extensionNamespace)
                .Combine(referencedAssemblies)
                .Combine(composition.Collect())
                .Combine(isTestProject),
            (context, input) =>
            {
                var (moduleInputs, testProject) = input;
                if (testProject)
                    return;
                var (
                    (
                        (
                            (inputs, (migrationNames, migrationRegistrationCode)),
                            (
                                extensionNamespaceName,
                                identity,
                                sharedContexts,
                                managedAccess,
                                hasEnvironment,
                                environmentRegistrations
                            )
                        ),
                        assemblies
                    ),
                    compositions
                ) = moduleInputs;
                if (compositions.Length != 1 || !compositions[0].IsValid)
                {
                    return;
                }
                var tree = compositions[0];
                // Managed descriptors keep their owner; WASM AOT descriptors keep its instance id.
                string DescriptorOwner(string type, string ownerType, string parameter) =>
                    managedAccess
                        ? $"private {ownerType} __owner {{ get; }}\npublic {type}({ownerType} {parameter}) {{ __owner = {parameter}; }}"
                        : $"private readonly int __instanceId;\npublic {type}({ownerType} {parameter}) {{ __instanceId = global::SpacetimeDB.Internal.Module.GetInstanceId({parameter}); }}";
                var handlesNamespace = sharedContexts
                    ? extensionNamespaceName
                    : "SpacetimeDB.Internal";
                var nodes = tree.Nodes.ToArray();
                var assemblyByIdentity = assemblies.ToDictionary(
                    a => a.Identity,
                    StringComparer.Ordinal
                );
                var publicScopeAssemblies = tree
                    .Root.Contributors.Skip(1)
                    .Select(contributor => assemblyByIdentity[contributor])
                    .ToArray();
                foreach (var node in nodes.Skip(1))
                {
                    foreach (var contributor in node.Contributors)
                    {
                        var assembly = assemblyByIdentity[contributor];
                        if (assembly.RootOnlyDeclarations.Length != 0)
                        {
                            context.ReportDiagnostic(
                                ErrorDescriptor.MountedRootOnlyDeclarations.ToDiag(
                                    (
                                        assembly.Identity,
                                        node.AccessorPath,
                                        assembly.RootOnlyDeclarations
                                    )
                                )
                            );
                        }
                    }
                }
                foreach (var assembly in assemblies)
                {
                    if (assembly.OutboxTables.Length != 0)
                    {
                        context.ReportDiagnostic(
                            ErrorDescriptor.DependencyOutboxTables.ToDiag(
                                (assembly.Identity, assembly.OutboxTables)
                            )
                        );
                    }
                }

                string Descriptor(string contributor) =>
                    contributor == identity
                        ? $"global::{extensionNamespaceName}.AssemblyDescriptor"
                        : assemblyByIdentity[contributor].DescriptorTypeName;

                string GenerateDispatchRouting(string category, string arguments, string unknownId)
                {
                    // The host assigns IDs depth-first, independently for each category.
                    // HTTP handlers and migrations only exist in the root node.
                    var rootOnly = category is "HttpHandler" or "Migration";
                    var routes = nodes
                        .Where(node => !rootOnly || node.Id == 0)
                        .SelectMany(node =>
                            node.Contributors.Select(contributor =>
                                (Descriptor: Descriptor(contributor), InstanceId: node.Id)
                            )
                        )
                        .Select(route =>
                            $$"""
                            if ((uint)localId < (uint){{route.Descriptor}}.{{category}}Count)
                                return {{route.Descriptor}}.CallLocal{{category}}(localId, {{arguments}}{{(
                                sharedContexts && !rootOnly
                                    ? $", {route.InstanceId}"
                                    : ""
                            )}});
                            localId -= {{route.Descriptor}}.{{category}}Count;
                            """
                        );
                    return $"if (id < 0) {{ {unknownId} }}\nvar localId = id;\n"
                        + string.Join("\n", routes)
                        + "\n"
                        + unknownId;
                }

                var (
                    tableAccessors,
                    settings,
                    tableDecls,
                    addReducers,
                    addProcedures,
                    addHttpHandlers,
                    readOnlyAccessors,
                    httpRouters,
                    views,
                    rlsFilters,
                    columnDefaultValues
                ) = inputs;

                // Attach each [OnResult] reducer to its outbox table: the outbox accessor whose
                // row type it names, picked by `Table` when the row type has several.
                var onResultReducers = new Dictionary<string, string>();
                foreach (var reducer in addReducers.Where(r => r.OnResult is not null))
                {
                    var onResult = reducer.OnResult!;
                    var outboxes = tableDecls
                        .Array.Where(t => t.FullName == onResult.Row)
                        .SelectMany(t => t.TableAccessors)
                        .Where(a =>
                            a.IsOutbox && (onResult.Table is null || a.Name == onResult.Table)
                        )
                        .Select(a => a.Name)
                        .ToArray();
                    var error = outboxes.Length switch
                    {
                        0 =>
                            $"{reducer.FullName} handles results for {onResult.Row}{(onResult.Table is null ? "" : $" in table {onResult.Table}")}, but there's no such outbox table.",
                        > 1 =>
                            $"{reducer.FullName} handles results for {onResult.Row}, which has several outbox tables ({string.Join(", ", outboxes)}). Pick one with [OnResult(Table = ...)].",
                        _ when onResultReducers.TryGetValue(outboxes[0], out var other) =>
                            $"Outbox table {outboxes[0]} has several [OnResult] reducers: {other} and {reducer.Name}.",
                        _ => null,
                    };
                    if (error is not null)
                    {
                        context.ReportDiagnostic(ErrorDescriptor.UnresolvedOnResult.ToDiag(error));
                        continue;
                    }
                    onResultReducers[outboxes[0]] = reducer.Name;
                }

                if (sharedContexts)
                {
                    var generatedNames = new GeneratedNames(
                        (scope, name, first, second) =>
                            context.ReportDiagnostic(
                                ErrorDescriptor.GeneratedNameCollision.ToDiag(
                                    (Location.None, scope, name, first, second)
                                )
                            )
                    );
                    if (nodes.Length > 1)
                    {
                        generatedNames.Add(
                            extensionNamespaceName,
                            "ContextSelectors",
                            "generated context selectors"
                        );
                    }
                    foreach (var table in tableAccessors)
                    {
                        var owner = $"table '{table.TableAccessorName}' on '{table.TableName}'";
                        generatedNames.Add(
                            extensionNamespaceName,
                            EscapeIdentifier(table.TableAccessorName + "Cols"),
                            owner
                        );
                        generatedNames.Add(
                            extensionNamespaceName,
                            EscapeIdentifier(table.TableAccessorName + "IxCols"),
                            owner
                        );
                    }
                }

                string ConsumerAccessors(string container)
                {
                    var receiver = container == "Queries" ? "from" : "db";
                    var members = new List<string>();
                    var used = new Dictionary<string, string>(StringComparer.Ordinal);
                    foreach (var table in tableAccessors)
                        used[table.TableAccessorName] = identity;
                    void Add(string name, string owner, string declaration)
                    {
                        if (used.TryGetValue(name, out var previous))
                        {
                            if (container == "Tables")
                            {
                                context.ReportDiagnostic(
                                    ErrorDescriptor.NamespaceAccessorCollision.ToDiag(
                                        (name, previous, owner)
                                    )
                                );
                            }

                            return;
                        }
                        used.Add(name, owner);
                        members.Add(declaration);
                    }
                    var accessScopes = publicScopeAssemblies
                        .Select(assembly =>
                            (Assembly: assembly, Child: (CompositionNode?)null, Index: 0)
                        )
                        .Concat(
                            tree.Root.Children.Select(
                                (child, index) =>
                                    (
                                        Assembly: assemblyByIdentity[child.Contributors.Array[0]],
                                        Child: (CompositionNode?)child,
                                        Index: index
                                    )
                            )
                        )
                        .OrderBy(scope => scope.Assembly.Identity, StringComparer.Ordinal)
                        .ThenBy(scope => scope.Child?.Mount?.Accessor, StringComparer.Ordinal);
                    foreach (var (assembly, child, index) in accessScopes)
                    {
                        if (child is not null)
                        {
                            var mount = child.Mount!;
                            Add(
                                mount.Accessor,
                                assembly.Identity,
                                $"public {NamespaceContainerType(child, container, extensionNamespaceName, assemblyByIdentity)} {mount.AccessorIdentifier} => new(NamespaceBindings.Mount{index}.Select({receiver}));"
                            );
                        }
                        else
                        {
                            var accessors = container switch
                            {
                                "ReadOnlyTables" => assembly.ReadOnlyTables,
                                "Queries" => assembly.Queries,
                                _ => assembly.Tables,
                            };
                            var invocation = container == "Queries" ? "()" : "";
                            foreach (var table in accessors)
                                Add(
                                    table.Name,
                                    assembly.Identity,
                                    $"public {table.TypeName} {EscapeIdentifier(table.Name)}{invocation} => new {assembly.DescriptorTypeName}.{container}({receiver}).{EscapeIdentifier(table.Name)}{invocation};"
                                );
                        }
                    }
                    return string.Join("\n", members);
                }
                var consumerWritableAccessors = ConsumerAccessors("Tables");
                var consumerReadOnlyAccessors = ConsumerAccessors("ReadOnlyTables");
                var consumerQueryAccessors = ConsumerAccessors("Queries");
                var namespaceContainers = GenerateNamespaceContainers(
                    nodes,
                    extensionNamespaceName,
                    assemblyByIdentity,
                    context
                );
                var contextSelectors = GenerateContextSelectors(nodes, context);
                var namespaceBindings =
                    tree.Root.Children.Array.Length == 0
                        ? ""
                        : $$"""
                    internal static class NamespaceBindings {
                        static NamespaceBindings() { }
                        {{IndentGeneratedCode(string.Join("\n", tree.Root.Children.Select((child, index) =>
                            $"internal static readonly global::SpacetimeDB.Internal.NamespaceBinding Mount{index} = new({SymbolDisplay.FormatLiteral(identity, true)}, {SymbolDisplay.FormatLiteral(child.Mount!.Accessor, true)});").Concat(nodes.Where(node => node.ParentId is not null and not 0).Select(node =>
                            $"internal static readonly global::SpacetimeDB.Internal.NamespaceBinding Child{node.Id} = new(null, {SymbolDisplay.FormatLiteral(node.Mount!.Accessor, true)});"))), 4)}}
                    }
                    """;

                var declaredCasePolicy =
                    settings.Array.Length == 1 ? settings.Array[0].CaseConversionPolicy : null;
                var rootCasePolicy = declaredCasePolicy ?? "SnakeCase";

                string Policy(CompositionNode node) =>
                    node.Id == 0
                        ? rootCasePolicy
                        : assemblyByIdentity[node.Contributors.Array[0]].CaseConversionPolicy
                            ?? "SnakeCase";
                string BuilderName(CompositionNode node) =>
                    node.Id == 0 ? "builder" : $"child{node.Id - 1}";

                var namespaceRegistry = !sharedContexts
                    ? $"new global::SpacetimeDB.Internal.NamespaceRegistry({SymbolDisplay.FormatLiteral(identity, true)}, global::SpacetimeDB.CaseConversionPolicy.{rootCasePolicy}, new (string, string, string?, global::SpacetimeDB.CaseConversionPolicy)[] {{}})"
                    : "new global::SpacetimeDB.Internal.NamespaceRegistry(new (int, string, string?, global::SpacetimeDB.CaseConversionPolicy, string[])[] {"
                        + string.Join(
                            ",",
                            nodes.Select(node =>
                                $"({node.ParentId ?? -1}, {SymbolDisplay.FormatLiteral(node.Mount?.Accessor ?? "", true)}, {(node.Mount?.Name is { } name ? SymbolDisplay.FormatLiteral(name, true) : "null")}, global::SpacetimeDB.CaseConversionPolicy.{Policy(node)}, new string[] {{ {string.Join(",", node.Contributors.Select(contributor => SymbolDisplay.FormatLiteral(contributor, true)))} }})"
                            )
                        )
                        + "})";
                var compositionRegistration = new List<string>();
                foreach (var node in nodes)
                {
                    if (node.Id != 0)
                    {
                        compositionRegistration.Add(
                            $"var {BuilderName(node)} = new global::SpacetimeDB.Internal.ModuleBuilder();"
                        );
                    }
                    foreach (var contributor in node.Contributors)
                    {
                        compositionRegistration.Add(
                            $"{Descriptor(contributor)}.Register({BuilderName(node)});"
                        );
                    }
                }
                // RegisterSubmodule takes a snapshot: finish descendants before attaching them.
                foreach (var node in Enumerable.Reverse(nodes))
                {
                    foreach (var child in node.Children)
                    {
                        var mount = child.Mount!;
                        compositionRegistration.Add(
                            $"{BuilderName(node)}.RegisterSubmodule({SymbolDisplay.FormatLiteral(mount.Accessor, true)}, {(mount.Name is { } name ? SymbolDisplay.FormatLiteral(name, true) : "null")}, {BuilderName(child)});"
                        );
                    }
                }

                if (settings.Array.Length > 1)
                {
                    context.ReportDiagnostic(
                        ErrorDescriptor.DuplicateSettings.ToDiag(
                            settings.Array.Select(s => s.FullName)
                        )
                    );
                }

                if (httpRouters.Array.Length > 1)
                {
                    context.ReportDiagnostic(
                        ErrorDescriptor.DuplicateHttpRouters.ToDiag(
                            httpRouters.Array.Select(r => r.FullName)
                        )
                    );
                }

                // A shared typespace also has one naming policy. Unspecified dependency
                // settings inherit their containing scope's policy (SnakeCase by default).
                foreach (var node in nodes)
                {
                    foreach (var contributor in node.Contributors.Skip(1))
                    {
                        var assembly = assemblyByIdentity[contributor];
                        if (
                            assembly.CaseConversionPolicy is { } dependencyPolicy
                            && dependencyPolicy != Policy(node)
                        )
                        {
                            context.ReportDiagnostic(
                                ErrorDescriptor.ConflictingCaseConversionPolicies.ToDiag(
                                    (
                                        node.Id == 0 ? "public" : node.AccessorPath,
                                        node.Contributors.Array[0],
                                        Policy(node),
                                        assembly.Identity,
                                        dependencyPolicy
                                    )
                                )
                            );
                        }
                    }
                }

                var instanceParameter = sharedContexts ? ",\nint instanceId = 0" : "";
                var instanceArgument = sharedContexts ? ", instanceId" : "";

                var settingsRegistration = declaredCasePolicy is { } policyName
                    ? $"builder.SetCaseConversionPolicy(SpacetimeDB.CaseConversionPolicy.{policyName});"
                    : string.Empty;

                var explicitTableRegistrations = string.Join(
                    "\n",
                    tableDecls.Array.SelectMany(t =>
                        t.TableAccessors.Where(a => !string.IsNullOrEmpty(a.CanonicalName))
                            .Select(a =>
                                $"builder.RegisterExplicitTableName(\"{EscapeStringLiteral(a.Name)}\", \"{EscapeStringLiteral(a.CanonicalName!)}\");"
                            )
                    )
                );

                var explicitFunctionRegistrations = string.Join(
                    "\n",
                    addReducers
                        .Array.Where(r => !string.IsNullOrEmpty(r.CanonicalName))
                        .Select(r =>
                            $"builder.RegisterExplicitFunctionName(\"{EscapeStringLiteral(r.Name)}\", \"{EscapeStringLiteral(r.CanonicalName!)}\");"
                        )
                        .Concat(
                            addProcedures
                                .Array.Where(p => !string.IsNullOrEmpty(p.CanonicalName))
                                .Select(p =>
                                    $"builder.RegisterExplicitFunctionName(\"{EscapeStringLiteral(p.Name)}\", \"{EscapeStringLiteral(p.CanonicalName!)}\");"
                                )
                        )
                        .Concat(
                            views
                                .Array.Where(v => !string.IsNullOrEmpty(v.CanonicalName))
                                .Select(v =>
                                    $"builder.RegisterExplicitFunctionName(\"{EscapeStringLiteral(v.Name)}\", \"{EscapeStringLiteral(v.CanonicalName!)}\");"
                                )
                        )
                );

                var explicitIndexRegistrations = string.Join(
                    "\n",
                    tableDecls.Array.SelectMany(t =>
                        t.TableAccessors.SelectMany(a =>
                            t.GetIndexes(a)
                                .Where(ix => !string.IsNullOrEmpty(ix.CanonicalName))
                                .Select(ix =>
                                    $"builder.RegisterExplicitIndexName(\"{EscapeStringLiteral(ix.StandardIndexName(a))}\", \"{EscapeStringLiteral(ix.CanonicalName!)}\");"
                                )
                        )
                    )
                );

                var preRegistrationLines = new[]
                {
                    sharedContexts ? environmentRegistrations : "",
                    settingsRegistration,
                    explicitTableRegistrations,
                    explicitFunctionRegistrations,
                    explicitIndexRegistrations,
                }
                    .Where(s => !string.IsNullOrWhiteSpace(s))
                    .ToArray();

                var preRegistrations = string.Join("\n", preRegistrationLines);

                var queryBuilderMembers = string.Join(
                    "\n",
                    tableDecls.Array.SelectMany(t => t.GenerateQueryBuilderMembers())
                );
                var queryBuilderExtensionMembers = string.Join(
                    "\n",
                    tableDecls.Array.SelectMany(t =>
                        t.GenerateQueryBuilderMembers(useExtensions: true)
                    )
                );
                if (string.IsNullOrWhiteSpace(queryBuilderMembers))
                {
                    queryBuilderMembers = "public readonly partial struct QueryBuilder { }";
                }
                // Don't generate the FFI boilerplate if there are no tables or reducers (or procedures, or views, or ...).
                if (
                    tableAccessors.Array.IsEmpty
                    && addReducers.Array.IsEmpty
                    && addProcedures.Array.IsEmpty
                    && addHttpHandlers.Array.IsEmpty
                    && views.Array.IsEmpty
                    && rlsFilters.Array.IsEmpty
                    && assemblies.Array.IsEmpty
                    && !hasEnvironment
                )
                {
                    return;
                }
                context.AddSource(
                    "FFI.cs",
                    $$"""
                    // <auto-generated />
                    #nullable enable
                    // .NET 8 generates a module-local LocalReadOnly which shadows the runtime shell.
                    #pragma warning disable CS0436
                    #pragma warning disable STDB_UNSTABLE

                    #if NET10_0_OR_GREATER
                    global using {{extensionNamespaceName}};
                    #endif
                    using System.Diagnostics.CodeAnalysis;
                    using System.Runtime.CompilerServices;
                    using System.Runtime.InteropServices;
                    using Internal = SpacetimeDB.Internal;
                    using TxContext = SpacetimeDB.Internal.TxContext;
                    
                    #if NET10_0_OR_GREATER
                    [assembly: global::SpacetimeDB.ModuleDescriptorAttribute(
                        typeof(global::{{extensionNamespaceName}}.AssemblyDescriptor))]
                    #endif

                    namespace SpacetimeDB {
                        #if !NET10_0_OR_GREATER
                        {{IndentGeneratedCode(queryBuilderMembers, 4)}}
                        #endif
                        internal static class Handlers {
                            {{IndentGeneratedCode(string.Join("\n", addHttpHandlers.Select(r =>
                                $"public static readonly global::SpacetimeDB.Handler {EscapeIdentifier(r.Name)} = new(nameof({r.FullName}));"
                            )), 8)}}
                        }

                        #if !NET10_0_OR_GREATER
                        public sealed record ReducerContext : DbContext<Local>, Internal.IReducerContext {
                            public global::SpacetimeDB.ModuleEnvironment Env => default;
                            public readonly Identity Sender;
                            public readonly ConnectionId? ConnectionId;
                            public readonly Random Rng;
                            public readonly Timestamp Timestamp;
                            public readonly AuthCtx SenderAuth;
                            // **Note:** must be 0..=u32::MAX
                            internal int CounterUuid;
                            public Identity DatabaseIdentity => Internal.IReducerContext.GetDatabaseIdentity();
                            // We keep this property for compatibility with existing module code.
                            [global::System.Obsolete("ReducerContext.Identity is deprecated. Use DatabaseIdentity instead.")]
                            public Identity Identity => DatabaseIdentity;

                            internal ReducerContext(Identity identity, ConnectionId? connectionId, Random random,
                                            Timestamp time, AuthCtx? senderAuth = null)
                            {
                                Sender = identity;
                                ConnectionId = connectionId;
                                Rng = random;
                                Timestamp = time;
                                SenderAuth = senderAuth ?? AuthCtx.BuildFromSystemTables(connectionId, identity);
                                CounterUuid = 0;
                            }
                            /// <summary>
                            /// Create a new random <see cref="Uuid"/> `v4` using the built-in RNG.
                            /// </summary>
                            /// <remarks>
                            /// This method fills the random bytes using the context RNG.
                            /// </remarks>
                            /// <example>
                            /// <code>
                            /// var uuid = ctx.NewUuidV4();
                            /// Log.Info(uuid);
                            /// </code>
                            /// </example>
                            public Uuid NewUuidV4()
                            {
                                var bytes = new byte[16];
                                Rng.NextBytes(bytes);
                                return Uuid.FromRandomBytesV4(bytes);
                            }

                            /// <summary>
                            /// Create a new sortable <see cref="Uuid"/> `v7` using the built-in RNG, monotonic counter,
                            /// and timestamp.
                            /// </summary>
                            /// <returns>
                            /// A newly generated <see cref="Uuid"/> `v7` that is monotonically ordered
                            /// and suitable for use as a primary key or for ordered storage.
                            /// </returns>
                            /// <exception cref="Exception">
                            /// Thrown if <see cref="Uuid"/> generation fails.
                            /// </exception>
                            /// <example>
                            /// <code>
                            /// [SpacetimeDB.Reducer]
                            /// public static Guid GenerateUuidV7(ReducerContext ctx)
                            /// {
                            ///     Guid uuid = ctx.NewUuidV7();
                            ///     Log.Info(uuid);
                            /// }
                            /// </code>
                            /// </example>
                            public Uuid NewUuidV7()
                            {
                                var bytes = new byte[4];
                                Rng.NextBytes(bytes);
                                return Uuid.FromCounterV7(ref CounterUuid, Timestamp, bytes);
                            }
                        }
                        public sealed partial class ProcedureContext : global::SpacetimeDB.ProcedureContextBase {
                            public new global::SpacetimeDB.ModuleEnvironment Env => default;
                            private readonly Local _db = new();

                            internal ProcedureContext(Identity identity, ConnectionId? connectionId, Random random, Timestamp time)
                                : base(identity, connectionId, random, time) {}

                            protected override global::SpacetimeDB.LocalBase CreateLocal() => _db;
                            protected override global::SpacetimeDB.ProcedureTxContextBase CreateTxContext(Internal.TxContext inner) =>
                                _cached ??= new ProcedureTxContext(inner);

                            private ProcedureTxContext? _cached;

                            public TResult WithTx<TResult>(Func<ProcedureTxContext, TResult> body) =>
                                base.WithTx(tx => body((ProcedureTxContext)tx));

                            public TxOutcome<TResult> TryWithTx<TResult, TError>(
                                Func<ProcedureTxContext, Result<TResult, TError>> body)
                                where TError : Exception =>
                                base.TryWithTx(tx => body((ProcedureTxContext)tx));

                            /// <summary>
                            /// Create a new random <see cref="Uuid"/> `v4` using the built-in RNG.
                            /// </summary>
                            /// <remarks>
                            /// This method fills the random bytes using the context RNG.
                            /// </remarks>
                            /// <example>
                            /// <code>
                            /// var uuid = ctx.NewUuidV4();
                            /// Log.Info(uuid);
                            /// </code>
                            /// </example>
                            public Uuid NewUuidV4()
                            {
                                var bytes = new byte[16];
                                Rng.NextBytes(bytes);
                                return Uuid.FromRandomBytesV4(bytes);
                            }

                            /// <summary>
                            /// Create a new sortable <see cref="Uuid"/> `v7` using the built-in RNG, monotonic counter,
                            /// and timestamp.
                            /// </summary>
                            /// <returns>
                            /// A newly generated <see cref="Uuid"/> `v7` that is monotonically ordered
                            /// and suitable for use as a primary key or for ordered storage.
                            /// </returns>
                            /// <exception cref="Exception">
                            /// Thrown if UUID generation fails.
                            /// </exception>
                            /// <example>
                            /// <code>
                            /// [SpacetimeDB.Procedure]
                            /// public static Guid GenerateUuidV7(ReducerContext ctx)
                            /// {
                            ///     Guid uuid = ctx.NewUuidV7();
                            ///     Log.Info(uuid);
                            /// }
                            /// </code>
                            /// </example>
                            public Uuid NewUuidV7()
                            {
                                var bytes = new byte[4];
                                Rng.NextBytes(bytes);
                                return Uuid.FromCounterV7(ref CounterUuid, Timestamp, bytes);
                            }
                        }

                        public sealed partial class HandlerContext : global::SpacetimeDB.HandlerContextBase {
                            public new global::SpacetimeDB.ModuleEnvironment Env => default;
                            private readonly Local _db = new();

                            internal HandlerContext(Identity sender, string? senderJwt, Random random, Timestamp time)
                                : base(sender, senderJwt, random, time) {}

                            protected override global::SpacetimeDB.LocalBase CreateLocal() => _db;
                            protected override global::SpacetimeDB.HandlerTxContextBase CreateTxContext(Internal.TxContext inner) =>
                                _cached ??= new HandlerTxContext(inner);

                            private HandlerTxContext? _cached;

                            [Experimental("STDB_UNSTABLE")]
                            public TResult WithTx<TResult>(Func<HandlerTxContext, TResult> body) =>
                                base.WithTx(tx => body((HandlerTxContext)tx));

                            [Experimental("STDB_UNSTABLE")]
                            public TxOutcome<TResult> TryWithTx<TResult, TError>(
                                Func<HandlerTxContext, Result<TResult, TError>> body)
                                where TError : Exception =>
                                base.TryWithTx(tx => body((HandlerTxContext)tx));

                            public Uuid NewUuidV4()
                            {
                                var bytes = new byte[16];
                                Rng.NextBytes(bytes);
                                return Uuid.FromRandomBytesV4(bytes);
                            }

                            public Uuid NewUuidV7()
                            {
                                var bytes = new byte[4];
                                Rng.NextBytes(bytes);
                                return Uuid.FromCounterV7(ref CounterUuid, Timestamp, bytes);
                            }
                        }

                        public sealed class ProcedureTxContext : global::SpacetimeDB.ProcedureTxContextBase {
                            public new global::SpacetimeDB.ModuleEnvironment Env => default;
                            internal ProcedureTxContext(Internal.TxContext inner) : base(inner) {}

                            public new Local Db => (Local)base.Db;
                        }

                        [Experimental("STDB_UNSTABLE")]
                        public sealed class HandlerTxContext : global::SpacetimeDB.HandlerTxContextBase {
                            public new global::SpacetimeDB.ModuleEnvironment Env => default;
                            internal HandlerTxContext(Internal.TxContext inner) : base(inner) {}

                            public new Local Db => (Local)base.Db;
                        }

                        public sealed class Local : global::SpacetimeDB.LocalBase {
                            {{IndentGeneratedCode(string.Join("\n", tableAccessors.Select(v => v.Getter)), 8)}}
                        }
                        
                        public sealed record ViewContext : DbContext<Internal.LocalReadOnly>, Internal.IViewContext 
                        {
                            public Identity Sender { get; }

                            public global::SpacetimeDB.ModuleEnvironment Env => default;
                            public QueryBuilder From => default;
                        
                            internal ViewContext(Identity sender, Internal.LocalReadOnly db)
                                : base(db)
                            {
                                Sender = sender;
                            }
                        }
                        
                        public sealed record AnonymousViewContext : DbContext<Internal.LocalReadOnly>, Internal.IAnonymousViewContext 
                        {
                            public global::SpacetimeDB.ModuleEnvironment Env => default;
                            public QueryBuilder From => default;

                            internal AnonymousViewContext(Internal.LocalReadOnly db)
                                : base(db) { }
                        }
                        #endif
                    }
                    
                    #if NET10_0_OR_GREATER
                    namespace {{extensionNamespaceName}} {
                        {{IndentGeneratedCode(namespaceBindings + (namespaceContainers.Length == 0 ? "" : "\n" + namespaceContainers) + (contextSelectors.Length == 0 ? "" : "\n" + contextSelectors), 4)}}
                        public static partial class AssemblyDescriptor {
                            public const string? CaseConversionPolicy = {{(declaredCasePolicy is null ? "null" : SymbolDisplay.FormatLiteral(declaredCasePolicy, true))}};
                            public const string RootOnlyDeclarations = {{SymbolDisplay.FormatLiteral(string.Join(", ", new[] {
                                rlsFilters.Array.Length != 0 ? "row-level security filters" : null,
                                environmentRegistrations.Length != 0 ? "environment variables" : null,
                                migrationNames.Length != 0 ? "migrations" : null
                            }.Where(value => value is not null).Concat(
                                addReducers.Where(r => r.Kind != ReducerKind.UserDefined)
                                    .Select(r => $"lifecycle reducer {r.FullName} ({r.Kind})")
                            )), true)}};
                            public const string OutboxTables = {{SymbolDisplay.FormatLiteral(string.Join(", ",
                                tableAccessors.Where(t => t.Outbox is not null)
                                    .Select(t => t.TableAccessorName)
                            ), true)}};
                            public const int ReducerCount = {{addReducers.Array.Length}};
                            public const int ProcedureCount = {{addProcedures.Array.Length}};
                            public const int HttpHandlerCount = {{addHttpHandlers.Array.Length}};
                            public const int ViewCount = {{views.Array.Count(v => !v.IsAnonymous)}};
                            public const int AnonymousViewCount = {{views.Array.Count(v => v.IsAnonymous)}};
                            public const int MigrationCount = {{migrationNames.Length}};

                            public static global::SpacetimeDB.Internal.Errno CallLocalReducer(
                                int id,
                                ulong sender_0,
                                ulong sender_1,
                                ulong sender_2,
                                ulong sender_3,
                                ulong conn_id_0,
                                ulong conn_id_1,
                                global::SpacetimeDB.Timestamp timestamp,
                                global::SpacetimeDB.Internal.BytesSource args,
                                global::SpacetimeDB.Internal.BytesSink error{{IndentGeneratedCode(instanceParameter, 12)}}
                            ) => global::ModuleRegistration.CallLocalReducer(
                                id, sender_0, sender_1, sender_2, sender_3, conn_id_0, conn_id_1, timestamp, args, error{{instanceArgument}}
                            );

                            public static global::SpacetimeDB.Internal.Errno CallLocalProcedure(
                                int id,
                                ulong sender_0,
                                ulong sender_1,
                                ulong sender_2,
                                ulong sender_3,
                                ulong conn_id_0,
                                ulong conn_id_1,
                                global::SpacetimeDB.Timestamp timestamp,
                                global::SpacetimeDB.Internal.BytesSource args,
                                global::SpacetimeDB.Internal.BytesSink result_sink{{IndentGeneratedCode(instanceParameter, 12)}}
                            ) => global::ModuleRegistration.CallLocalProcedure(
                                id, sender_0, sender_1, sender_2, sender_3, conn_id_0, conn_id_1, timestamp, args, result_sink{{instanceArgument}}
                            );

                            public static global::SpacetimeDB.Internal.Errno CallLocalHttpHandler(
                                int id,
                                ulong sender_0,
                                ulong sender_1,
                                ulong sender_2,
                                ulong sender_3,
                                global::SpacetimeDB.Internal.BytesSource sender_jwt,
                                global::SpacetimeDB.Timestamp timestamp,
                                global::SpacetimeDB.Internal.BytesSource request,
                                global::SpacetimeDB.Internal.BytesSource request_body,
                                global::SpacetimeDB.Internal.BytesSink response_sink,
                                global::SpacetimeDB.Internal.BytesSink response_body_sink
                            ) => global::ModuleRegistration.CallLocalHttpHandler(
                                id, sender_0, sender_1, sender_2, sender_3, sender_jwt, timestamp, request, request_body, response_sink, response_body_sink
                            );

                            public static global::SpacetimeDB.Internal.Errno CallLocalView(
                                int id,
                                ulong sender_0,
                                ulong sender_1,
                                ulong sender_2,
                                ulong sender_3,
                                global::SpacetimeDB.Internal.BytesSource args,
                                global::SpacetimeDB.Internal.BytesSink sink{{IndentGeneratedCode(instanceParameter, 12)}}
                            ) => global::ModuleRegistration.CallLocalView(
                                id, sender_0, sender_1, sender_2, sender_3, args, sink{{instanceArgument}}
                            );

                            public static global::SpacetimeDB.Internal.Errno CallLocalAnonymousView(
                                int id,
                                global::SpacetimeDB.Internal.BytesSource args,
                                global::SpacetimeDB.Internal.BytesSink sink{{IndentGeneratedCode(instanceParameter, 12)}}
                            ) => global::ModuleRegistration.CallLocalAnonymousView(
                                id, args, sink{{instanceArgument}}
                            );

                            public static global::SpacetimeDB.Internal.Errno CallLocalMigration(
                                int id,
                                global::SpacetimeDB.Internal.BytesSource args,
                                global::SpacetimeDB.Internal.BytesSink error
                            ) => global::ModuleRegistration.CallLocalMigration(id, args, error);

                            /// <summary>Registers only this assembly's declarations.</summary>
                            public static void Register(
                                global::SpacetimeDB.Internal.ModuleBuilder builder)
                                => global::ModuleRegistration.Register(builder);

                            /// <summary>Registers this root and its dependencies without initializing the WASM host.</summary>
                            public static void RegisterModule(
                                global::SpacetimeDB.Internal.ModuleBuilder builder)
                                => global::ModuleRegistration.RegisterModule(builder);

                            /// <summary>Creates this root's assembly placements without installing global state.</summary>
                            public static global::SpacetimeDB.Internal.NamespaceRegistry CreateNamespaces()
                                => {{namespaceRegistry}};

                            public readonly struct Tables {
                                {{DescriptorOwner("Tables", "global::SpacetimeDB.Internal.Local?", "db")}}
                                {{IndentGeneratedCode(string.Join("\n", tableAccessors.Select(v => v.DescriptorGetter)), 12)}}
                            }

                            public readonly struct ReadOnlyTables {
                                {{DescriptorOwner("ReadOnlyTables", "global::SpacetimeDB.Internal.LocalReadOnly?", "db")}}
                                {{IndentGeneratedCode(string.Join("\n", readOnlyAccessors.Select(v => v.DescriptorGetter)), 12)}}
                            }

                            public readonly partial struct Queries {
                                {{DescriptorOwner("Queries", "global::SpacetimeDB.QueryBuilder", "from")}}
                            }
                        }
                        public static class LocalTableExtensions {
                            extension(global::SpacetimeDB.Local db) {
                                {{IndentGeneratedCode(string.Join("\n", tableAccessors.Select(v => v.Getter)), 12)}}
                                {{IndentGeneratedCode(consumerWritableAccessors, 12)}}
                            }
                        }
                        public static class ReadOnlyTableExtensions {
                            extension(global::SpacetimeDB.Internal.LocalReadOnly db) {
                                {{IndentGeneratedCode(string.Join("\n", readOnlyAccessors.Select(v => v.ReadOnlyGetter)), 12)}}
                                {{IndentGeneratedCode(consumerReadOnlyAccessors, 12)}}
                            }
                        }
                        public static partial class QueryTableExtensions {
                            extension(global::SpacetimeDB.QueryBuilder from) {
                                {{IndentGeneratedCode(consumerQueryAccessors, 12)}}
                            }
                        }
                        {{IndentGeneratedCode(queryBuilderExtensionMembers, 4)}}
                    }
                    #endif

                    namespace {{handlesNamespace}}.TableHandles {
                        {{IndentGeneratedCode(string.Join("\n", tableAccessors.Select(v => v.TableAccessor)), 4)}}
                    }
                    
                    {{IndentGeneratedCode(string.Join("\n",
                        views.Array.Where(v => !v.IsAnonymous)
                            .Select((v, i) => v.GenerateDispatcherClass((uint)i))
                            .Concat(
                                views.Array.Where(v => v.IsAnonymous)
                                    .Select((v, i) => v.GenerateDispatcherClass((uint)i))
                            )
                    ), 0)}}
                        
                    namespace {{handlesNamespace}}.ViewHandles {
                        {{IndentGeneratedCode(string.Join("\n", readOnlyAccessors.Array.Select(v => v.ReadOnlyAccessor)), 4)}}
                    }
                    
                    #if !NET10_0_OR_GREATER
                    namespace SpacetimeDB.Internal {
                        public sealed partial class LocalReadOnly {
                            {{IndentGeneratedCode(string.Join("\n", readOnlyAccessors.Select(v => v.ReadOnlyGetter)), 8)}}
                        }
                    }
                    #endif
                    
                    static class ModuleRegistration {
                        // Module host calls are single-threaded in Wasm today, so the generated
                        // entrypoints reuse buffers across calls to avoid per-invocation allocation.
                        private static byte[] reducerArgsBuffer = new byte[0x10_000];
                        private static byte[] procedureArgsBuffer = new byte[0x10_000];
                        private static byte[] httpRequestBuffer = new byte[0x10_000];
                        private static byte[] httpRequestBodyBuffer = new byte[0x10_000];
                        private static byte[] viewArgsBuffer = new byte[0x10_000];
                        private static byte[] anonymousViewArgsBuffer = new byte[0x10_000];

                        {{IndentGeneratedCode(string.Join("\n", addReducers.Select(r => r.Class)), 4)}}
                        
                        {{IndentGeneratedCode(string.Join("\n", addProcedures.Select(r => r.Class)), 4)}}

                        {{IndentGeneratedCode(string.Join("\n", addHttpHandlers.Select(r => r.Class)), 4)}}

                        public static List<T> ToListOrEmpty<T>(T? value) where T : struct
                                => value is null ? new List<T>() : new List<T> { value.Value };

                        public static List<T> ToListOrEmpty<T>(T? value) where T : class
                                => value is null ? new List<T>() : new List<T> { value };

                    #if SPACETIMEDB_WASM_AOT
                        // In AOT mode we're building a library.
                        // Main method won't be called automatically, so we need to export it as a preinit function.
                        [UnmanagedCallersOnly(EntryPoint = "__preinit__10_init_csharp")]
                    #else
                        // Prevent trimming of FFI exports that are invoked from C and not visible to C# trimmer.
                        [DynamicDependency(DynamicallyAccessedMemberTypes.PublicMethods, typeof(ModuleRegistration))]
                    #endif
                        public static void Main() => Initialize();

                        internal static void Initialize() {
                            #if !NET10_0_OR_GREATER
                            SpacetimeDB.Internal.Module.SetReducerContextConstructor((identity, connectionId, random, time) => new SpacetimeDB.ReducerContext(identity, connectionId, random, time));
                            SpacetimeDB.Internal.Module.SetViewContextConstructor(identity => new SpacetimeDB.ViewContext(identity, new SpacetimeDB.Internal.LocalReadOnly()));
                            SpacetimeDB.Internal.Module.SetAnonymousViewContextConstructor(() => new SpacetimeDB.AnonymousViewContext(new SpacetimeDB.Internal.LocalReadOnly()));
                            SpacetimeDB.Internal.Module.SetProcedureContextConstructor((identity, connectionId, random, time) => new SpacetimeDB.ProcedureContext(identity, connectionId, random, time));
                            SpacetimeDB.Internal.Module.SetHandlerContextConstructor((sender, senderJwt, random, time) => new SpacetimeDB.HandlerContext(sender, senderJwt, random, time));
                            #endif

                            #if NET10_0_OR_GREATER
                            global::SpacetimeDB.Internal.Module.InstallNamespaces(global::{{extensionNamespaceName}}.AssemblyDescriptor.CreateNamespaces());
                            RegisterModule(global::SpacetimeDB.Internal.Module.RootBuilder);
                            #else
                            Register(global::SpacetimeDB.Internal.Module.RootBuilder);
                            #endif
                        }

                        #if NET10_0_OR_GREATER
                        internal static void RegisterModule(
                            global::SpacetimeDB.Internal.ModuleBuilder builder)
                        {
                            {{IndentGeneratedCode(string.Join("\n", compositionRegistration), 8)}}
                        }
                        #endif

                        internal static void Register(
                            global::SpacetimeDB.Internal.ModuleBuilder builder)
                        {
                            {{IndentGeneratedCode(preRegistrations, 8)}}
                            var __memoryStream = new MemoryStream();
                            var __writer = new BinaryWriter(__memoryStream);

                            {{IndentGeneratedCode(string.Join(
                                "\n",
                                addReducers.Select(r =>
                                    $"builder.RegisterReducer<{EscapeIdentifier(r.Name)}>();"
                                )
                            ), 8)}}
                            {{IndentGeneratedCode(string.Join(
                                "\n",
                                addProcedures.Select(r =>
                                    $"builder.RegisterProcedure<{EscapeIdentifier(r.Name)}>();"
                                )
                            ), 8)}}
                            {{IndentGeneratedCode(string.Join(
                                "\n",
                                addHttpHandlers.Select(r =>
                                    $"builder.RegisterHttpHandler<{EscapeIdentifier(r.Name)}>();"
                                )
                            ), 8)}}

                            // IMPORTANT: The order in which we register views matters.
                            // It must correspond to the order in which we call `GenerateDispatcherClass`.
                            // See the comment on `GenerateDispatcherClass` for more explanation.
                            {{IndentGeneratedCode(string.Join("\n",
                                views.Array.Where(v => !v.IsAnonymous)
                                    .Select(v => $"builder.RegisterView<{v.Name}ViewDispatcher>();")
                                    .Concat(
                                        views.Array.Where(v => v.IsAnonymous)
                                            .Select(v => $"builder.RegisterAnonymousView<{v.Name}ViewDispatcher>();")
                                    )
                            ), 8)}}

                            {{IndentGeneratedCode(string.Join("\n",
                                views.Array.Select(v => v.GenerateViewPrimaryKeyRegistration())
                                    .OfType<string>()
                            ), 8)}}

                            {{IndentGeneratedCode(string.Join(
                                "\n",
                                tableAccessors.Select(t => $"builder.RegisterTable<{t.TableName}, global::{handlesNamespace}.TableHandles.{EscapeIdentifier(t.TableAccessorName)}>();")
                            ), 8)}}
                            {{IndentGeneratedCode(string.Join(
                                "\n",
                                tableAccessors.Where(t => t.Outbox is not null)
                                    .Select(t => t.Outbox!.GenerateRegistration(
                                        t.TableAccessorName,
                                        onResultReducers.TryGetValue(t.TableAccessorName, out var onResult) ? onResult : null
                                    ))
                            ), 8)}}
                            {{IndentGeneratedCode((
                                httpRouters.Array.FirstOrDefault(r => r.IsValid) is { } router
                                    ? $"builder.RegisterHttpRouter({router.FullName}());"
                                    : string.Empty
                            ), 8)}}
                            {{IndentGeneratedCode(string.Join(
                                "\n",
                                rlsFilters.Select(f => $"builder.RegisterClientVisibilityFilter({f.GlobalName});")
                            ), 8)}}
                            {{IndentGeneratedCode(string.Join(
                                "\n",
                                columnDefaultValues.Select(d =>
                                    "{\n"
                                         + $"var value = new {d.BSATNTypeName}();\n"
                                         + "__memoryStream.Position = 0;\n"
                                         + "__memoryStream.SetLength(0);\n"
                                         + $"value.Write(__writer, {d.Value});\n"
                                         + "var array = __memoryStream.ToArray();\n"
                                         + $"builder.RegisterTableDefaultValue(\"{d.TableName}\", {d.ColumnId}, array);"
                                         + "\n}\n")
                            ), 8)}}
                            {{IndentGeneratedCode(migrationRegistrationCode, 8)}}
                        }

                    // Export entrypoints live in generated module code so all build modes can
                    // dispatch directly to concrete generated functions.
                    #if SPACETIMEDB_WASM_AOT
                        [UnmanagedCallersOnly(EntryPoint = "__describe_module__")]
                    #endif
                        public static void __describe_module__(SpacetimeDB.Internal.BytesSink d) => SpacetimeDB.Internal.Module.__describe_module__(d);

                        {{IndentGeneratedCode(string.Join(
                            "\n\n",
                            addReducers.Select((r, i) =>
                                $$"""
                                private static SpacetimeDB.Internal.Errno __call_reducer_{{i}}(
                                    ulong sender_0,
                                    ulong sender_1,
                                    ulong sender_2,
                                    ulong sender_3,
                                    ulong conn_id_0,
                                    ulong conn_id_1,
                                    SpacetimeDB.Timestamp timestamp,
                                    SpacetimeDB.Internal.BytesSource args,
                                    SpacetimeDB.Internal.BytesSink error{{IndentGeneratedCode(instanceParameter, 4)}}
                                ) {
                                    try {
                                        var ctx = SpacetimeDB.Internal.Module.CreateReducerContext(sender_0, sender_1, sender_2, sender_3, conn_id_0, conn_id_1, timestamp{{instanceArgument}});
                                        using var stream = SpacetimeDB.Internal.Module.ConsumeBytes(args, ref reducerArgsBuffer);
                                        using var reader = new System.IO.BinaryReader(stream);
                                        {{EscapeIdentifier(r.Name)}}.Invoke(reader, ctx);
                                        SpacetimeDB.Internal.Module.EnsureNoUnreadBytes(stream, "reducer arguments");
                                        return SpacetimeDB.Internal.Errno.OK;
                                    } catch (System.Exception e) {
                                        return SpacetimeDB.Internal.Module.WriteReducerError(error, e);
                                    }
                                }
                                """
                            )
                        ), 4)}}

                        {{IndentGeneratedCode(string.Join(
                            "\n\n",
                            addProcedures.Select((p, i) =>
                                $$"""
                                private static SpacetimeDB.Internal.Errno __call_procedure_{{i}}(
                                    ulong sender_0,
                                    ulong sender_1,
                                    ulong sender_2,
                                    ulong sender_3,
                                    ulong conn_id_0,
                                    ulong conn_id_1,
                                    SpacetimeDB.Timestamp timestamp,
                                    SpacetimeDB.Internal.BytesSource args,
                                    SpacetimeDB.Internal.BytesSink result_sink{{IndentGeneratedCode(instanceParameter, 4)}}
                                ) {
                                    try {
                                        var ctx = SpacetimeDB.Internal.Module.CreateProcedureContext(sender_0, sender_1, sender_2, sender_3, conn_id_0, conn_id_1, timestamp{{instanceArgument}});
                                        using var stream = SpacetimeDB.Internal.Module.ConsumeBytes(args, ref procedureArgsBuffer);
                                        using var reader = new System.IO.BinaryReader(stream);
                                        var bytes = {{EscapeIdentifier(p.Name)}}.Invoke(reader, ctx);
                                        SpacetimeDB.Internal.Module.EnsureNoUnreadBytes(stream, "procedure arguments");
                                        SpacetimeDB.Internal.Module.WriteBytes(result_sink, bytes);
                                        return SpacetimeDB.Internal.Errno.OK;
                                    } catch (System.Exception e) {
                                        SpacetimeDB.Log.Error($"Error while invoking procedure: {e}");
                                        throw;
                                    }
                                }
                                """
                            )
                        ), 4)}}

                        {{IndentGeneratedCode(string.Join(
                            "\n\n",
                            addHttpHandlers.Select((h, i) =>
                                $$"""
                                private static SpacetimeDB.Internal.Errno __call_http_handler_{{i}}(
                                    ulong sender_0,
                                    ulong sender_1,
                                    ulong sender_2,
                                    ulong sender_3,
                                    SpacetimeDB.Internal.BytesSource sender_jwt,
                                    SpacetimeDB.Timestamp timestamp,
                                    SpacetimeDB.Internal.BytesSource request,
                                    SpacetimeDB.Internal.BytesSource request_body,
                                    SpacetimeDB.Internal.BytesSink response_sink,
                                    SpacetimeDB.Internal.BytesSink response_body_sink
                                ) {
                                    try {
                                        var ctx = SpacetimeDB.Internal.Module.CreateHandlerContext(sender_0, sender_1, sender_2, sender_3, sender_jwt, timestamp);
                                        var response = {{EscapeIdentifier(h.Name)}}.Invoke(
                                            ctx,
                                            SpacetimeDB.Internal.Module.ReadHttpRequest(request, ref httpRequestBuffer, request_body, ref httpRequestBodyBuffer)
                                        );
                                        SpacetimeDB.Internal.Module.WriteHttpResponse(response_sink, response_body_sink, response);
                                        return SpacetimeDB.Internal.Errno.OK;
                                    } catch (System.Exception e) {
                                        SpacetimeDB.Log.Error($"Error while invoking HTTP handler: {e}");
                                        throw;
                                    }
                                }
                                """
                            )
                        ), 4)}}

                        {{IndentGeneratedCode(string.Join(
                            "\n\n",
                            views.Array.Where(v => !v.IsAnonymous).Select((v, i) =>
                                $$"""
                                private static SpacetimeDB.Internal.Errno __call_view_{{i}}(
                                    ulong sender_0,
                                    ulong sender_1,
                                    ulong sender_2,
                                    ulong sender_3,
                                    SpacetimeDB.Internal.BytesSource args,
                                    SpacetimeDB.Internal.BytesSink sink{{IndentGeneratedCode(instanceParameter, 4)}}
                                ) {
                                    try {
                                        var ctx = SpacetimeDB.Internal.Module.CreateViewContext(sender_0, sender_1, sender_2, sender_3{{instanceArgument}});
                                        using var stream = SpacetimeDB.Internal.Module.ConsumeBytes(args, ref viewArgsBuffer);
                                        using var reader = new System.IO.BinaryReader(stream);
                                        var bytes = {{v.Name}}ViewDispatcher.Invoke(reader, ctx);
                                        SpacetimeDB.Internal.Module.WriteBytes(sink, bytes);
                                        return (SpacetimeDB.Internal.Errno)2;
                                    } catch (System.Exception e) {
                                        SpacetimeDB.Log.Error($"Error while invoking view: {e}");
                                        return SpacetimeDB.Internal.Errno.HOST_CALL_FAILURE;
                                    }
                                }
                                """
                            )
                        ), 4)}}

                        {{IndentGeneratedCode(string.Join(
                            "\n\n",
                            views.Array.Where(v => v.IsAnonymous).Select((v, i) =>
                                $$"""
                                private static SpacetimeDB.Internal.Errno __call_view_anon_{{i}}(
                                    SpacetimeDB.Internal.BytesSource args,
                                    SpacetimeDB.Internal.BytesSink sink{{IndentGeneratedCode(instanceParameter, 4)}}
                                ) {
                                    try {
                                        var ctx = SpacetimeDB.Internal.Module.CreateAnonymousViewContext({{(sharedContexts ? "instanceId" : "")}});
                                        using var stream = SpacetimeDB.Internal.Module.ConsumeBytes(args, ref anonymousViewArgsBuffer);
                                        using var reader = new System.IO.BinaryReader(stream);
                                        var bytes = {{v.Name}}ViewDispatcher.Invoke(reader, ctx);
                                        SpacetimeDB.Internal.Module.WriteBytes(sink, bytes);
                                        return (SpacetimeDB.Internal.Errno)2;
                                    } catch (System.Exception e) {
                                        SpacetimeDB.Log.Error($"Error while invoking anonymous view: {e}");
                                        return SpacetimeDB.Internal.Errno.HOST_CALL_FAILURE;
                                    }
                                }
                                """
                            )
                        ), 4)}}

                    #if SPACETIMEDB_WASM_AOT
                        [UnmanagedCallersOnly(EntryPoint = "__call_reducer__")]
                    #endif
                        public static SpacetimeDB.Internal.Errno __call_reducer__(
                            int id,
                            ulong sender_0,
                            ulong sender_1,
                            ulong sender_2,
                            ulong sender_3,
                            ulong conn_id_0,
                            ulong conn_id_1,
                            SpacetimeDB.Timestamp timestamp,
                            SpacetimeDB.Internal.BytesSource args,
                            SpacetimeDB.Internal.BytesSink error
                        ) {
                            #if NET10_0_OR_GREATER
                            {{IndentGeneratedCode(GenerateDispatchRouting("Reducer", "sender_0, sender_1, sender_2, sender_3, conn_id_0, conn_id_1, timestamp, args, error", "return SpacetimeDB.Internal.Module.WriteReducerError(error, new System.ArgumentOutOfRangeException(nameof(id), id, \"Unknown reducer id\"));"), 8)}}
                            #else
                            return CallLocalReducer(id, sender_0, sender_1, sender_2, sender_3, conn_id_0, conn_id_1, timestamp, args, error);
                            #endif
                        }

                        internal static SpacetimeDB.Internal.Errno CallLocalReducer(
                            int id,
                            ulong sender_0,
                            ulong sender_1,
                            ulong sender_2,
                            ulong sender_3,
                            ulong conn_id_0,
                            ulong conn_id_1,
                            SpacetimeDB.Timestamp timestamp,
                            SpacetimeDB.Internal.BytesSource args,
                            SpacetimeDB.Internal.BytesSink error{{IndentGeneratedCode(instanceParameter, 8)}}
                        ) => id switch {
                            {{IndentGeneratedCode(string.Join(
                                "\n",
                                addReducers.Select((r, i) =>
                                    $"{i} => __call_reducer_{i}(sender_0, sender_1, sender_2, sender_3, conn_id_0, conn_id_1, timestamp, args, error{instanceArgument}),"
                                )
                            ), 8)}}
                            _ => SpacetimeDB.Internal.Module.WriteReducerError(error, new System.ArgumentOutOfRangeException(nameof(id), id, "Unknown reducer id"))
                        };
                        
                    #if SPACETIMEDB_WASM_AOT
                        [UnmanagedCallersOnly(EntryPoint = "__call_procedure__")]
                    #endif
                        public static SpacetimeDB.Internal.Errno __call_procedure__(
                            int id,
                            ulong sender_0,
                            ulong sender_1,
                            ulong sender_2,
                            ulong sender_3,
                            ulong conn_id_0,
                            ulong conn_id_1,
                            SpacetimeDB.Timestamp timestamp,
                            SpacetimeDB.Internal.BytesSource args,
                            SpacetimeDB.Internal.BytesSink result_sink
                        ) {
                            #if NET10_0_OR_GREATER
                            {{IndentGeneratedCode(GenerateDispatchRouting("Procedure", "sender_0, sender_1, sender_2, sender_3, conn_id_0, conn_id_1, timestamp, args, result_sink", "throw new System.ArgumentOutOfRangeException(nameof(id), id, \"Unknown procedure id\");"), 8)}}
                            #else
                            return CallLocalProcedure(id, sender_0, sender_1, sender_2, sender_3, conn_id_0, conn_id_1, timestamp, args, result_sink);
                            #endif
                        }

                        internal static SpacetimeDB.Internal.Errno CallLocalProcedure(
                            int id,
                            ulong sender_0,
                            ulong sender_1,
                            ulong sender_2,
                            ulong sender_3,
                            ulong conn_id_0,
                            ulong conn_id_1,
                            SpacetimeDB.Timestamp timestamp,
                            SpacetimeDB.Internal.BytesSource args,
                            SpacetimeDB.Internal.BytesSink result_sink{{IndentGeneratedCode(instanceParameter, 8)}}
                        ) => id switch {
                            {{IndentGeneratedCode(string.Join(
                                "\n",
                                addProcedures.Select((p, i) =>
                                    $"{i} => __call_procedure_{i}(sender_0, sender_1, sender_2, sender_3, conn_id_0, conn_id_1, timestamp, args, result_sink{instanceArgument}),"
                                )
                            ), 8)}}
                            _ => throw new System.ArgumentOutOfRangeException(nameof(id), id, "Unknown procedure id")
                        };

                    #if SPACETIMEDB_WASM_AOT
                        [UnmanagedCallersOnly(EntryPoint = "__call_http_handler__")]
                    #endif
                        public static SpacetimeDB.Internal.Errno __call_http_handler__(
                            int id,
                            ulong sender_0,
                            ulong sender_1,
                            ulong sender_2,
                            ulong sender_3,
                            SpacetimeDB.Internal.BytesSource sender_jwt,
                            SpacetimeDB.Timestamp timestamp,
                            SpacetimeDB.Internal.BytesSource request,
                            SpacetimeDB.Internal.BytesSource request_body,
                            SpacetimeDB.Internal.BytesSink response_sink,
                            SpacetimeDB.Internal.BytesSink response_body_sink
                        ) {
                            #if NET10_0_OR_GREATER
                            {{IndentGeneratedCode(GenerateDispatchRouting("HttpHandler", "sender_0, sender_1, sender_2, sender_3, sender_jwt, timestamp, request, request_body, response_sink, response_body_sink", "throw new System.ArgumentOutOfRangeException(nameof(id), id, \"Unknown HTTP handler id\");"), 8)}}
                            #else
                            return CallLocalHttpHandler(id, sender_0, sender_1, sender_2, sender_3, sender_jwt, timestamp, request, request_body, response_sink, response_body_sink);
                            #endif
                        }

                        internal static SpacetimeDB.Internal.Errno CallLocalHttpHandler(
                            int id,
                            ulong sender_0,
                            ulong sender_1,
                            ulong sender_2,
                            ulong sender_3,
                            SpacetimeDB.Internal.BytesSource sender_jwt,
                            SpacetimeDB.Timestamp timestamp,
                            SpacetimeDB.Internal.BytesSource request,
                            SpacetimeDB.Internal.BytesSource request_body,
                            SpacetimeDB.Internal.BytesSink response_sink,
                            SpacetimeDB.Internal.BytesSink response_body_sink
                        ) => id switch {
                            {{IndentGeneratedCode(string.Join(
                                "\n",
                                addHttpHandlers.Select((h, i) =>
                                    $"{i} => __call_http_handler_{i}(sender_0, sender_1, sender_2, sender_3, sender_jwt, timestamp, request, request_body, response_sink, response_body_sink),"
                                )
                            ), 8)}}
                            _ => throw new System.ArgumentOutOfRangeException(nameof(id), id, "Unknown HTTP handler id")
                        };
                        
                    #if SPACETIMEDB_WASM_AOT
                        [UnmanagedCallersOnly(EntryPoint = "__call_view__")]
                    #endif
                        public static SpacetimeDB.Internal.Errno __call_view__(
                            int id,
                            ulong sender_0,
                            ulong sender_1,
                            ulong sender_2,
                            ulong sender_3,
                            SpacetimeDB.Internal.BytesSource args,
                            SpacetimeDB.Internal.BytesSink sink
                        ) {
                            #if NET10_0_OR_GREATER
                            {{IndentGeneratedCode(GenerateDispatchRouting("View", "sender_0, sender_1, sender_2, sender_3, args, sink", "return UnknownViewId(id);"), 8)}}
                            #else
                            return CallLocalView(id, sender_0, sender_1, sender_2, sender_3, args, sink);
                            #endif
                        }

                        internal static SpacetimeDB.Internal.Errno CallLocalView(
                            int id,
                            ulong sender_0,
                            ulong sender_1,
                            ulong sender_2,
                            ulong sender_3,
                            SpacetimeDB.Internal.BytesSource args,
                            SpacetimeDB.Internal.BytesSink sink{{IndentGeneratedCode(instanceParameter, 8)}}
                        ) => id switch {
                            {{IndentGeneratedCode(string.Join("\n",
                                views.Array.Where(v => !v.IsAnonymous)
                                    .Select((v, i) =>
                                        $"{i} => __call_view_{i}(sender_0, sender_1, sender_2, sender_3, args, sink{instanceArgument}),"
                                    )
                            ), 8)}}
                            _ => UnknownViewId(id)
                        };

                    #if SPACETIMEDB_WASM_AOT
                        [UnmanagedCallersOnly(EntryPoint = "__call_view_anon__")]
                    #endif
                        public static SpacetimeDB.Internal.Errno __call_view_anon__(
                            int id,
                            SpacetimeDB.Internal.BytesSource args,
                            SpacetimeDB.Internal.BytesSink sink
                        ) {
                            #if NET10_0_OR_GREATER
                            {{IndentGeneratedCode(GenerateDispatchRouting("AnonymousView", "args, sink", "return UnknownAnonymousViewId(id);"), 8)}}
                            #else
                            return CallLocalAnonymousView(id, args, sink);
                            #endif
                        }

                        internal static SpacetimeDB.Internal.Errno CallLocalAnonymousView(
                            int id,
                            SpacetimeDB.Internal.BytesSource args,
                            SpacetimeDB.Internal.BytesSink sink{{IndentGeneratedCode(instanceParameter, 8)}}
                        ) => id switch {
                            {{IndentGeneratedCode(string.Join("\n",
                                views.Array.Where(v => v.IsAnonymous)
                                    .Select((v, i) =>
                                        $"{i} => __call_view_anon_{i}(args, sink{instanceArgument}),"
                                    )
                            ), 8)}}
                            _ => UnknownAnonymousViewId(id)
                        };

                        private static SpacetimeDB.Internal.Errno UnknownViewId(int id) {
                            SpacetimeDB.Log.Error($"Unknown view id: {id}");
                            return SpacetimeDB.Internal.Errno.HOST_CALL_FAILURE;
                        }

                        private static SpacetimeDB.Internal.Errno UnknownAnonymousViewId(int id) {
                            SpacetimeDB.Log.Error($"Unknown anonymous view id: {id}");
                            return SpacetimeDB.Internal.Errno.HOST_CALL_FAILURE;
                        }

                    // The host calls this during a publish that has a manual migration, with the
                    // migration's position in the registered `Migrations` section. A throw aborts the publish.
                    #if SPACETIMEDB_WASM_AOT
                        [UnmanagedCallersOnly(EntryPoint = "__call_migration__")]
                    #endif
                        public static SpacetimeDB.Internal.Errno __call_migration__(
                            int id,
                            SpacetimeDB.Internal.BytesSource args,
                            SpacetimeDB.Internal.BytesSink error
                        ) {
                            #if NET10_0_OR_GREATER
                            {{IndentGeneratedCode(GenerateDispatchRouting("Migration", "args, error", "throw new System.ArgumentOutOfRangeException(nameof(id), id, \"Unknown migration id\");"), 8)}}
                            #else
                            return CallLocalMigration(id, args, error);
                            #endif
                        }

                        {{IndentGeneratedCode(string.Join(
                            "\n\n",
                            migrationNames.Select((m, i) =>
                                $$"""
                                private static SpacetimeDB.Internal.Errno __call_migration_{{i}}(SpacetimeDB.Internal.BytesSink error) {
                                    try {
                                        global::{{m}}.Migrate(new global::{{m}}.MigrationContext());
                                        return SpacetimeDB.Internal.Errno.OK;
                                    } catch (System.Exception e) {
                                        return SpacetimeDB.Internal.Module.WriteReducerError(error, e);
                                    }
                                }
                                """
                            )
                        ), 4)}}

                        // `args` is ignored, as in Rust: a migration takes no arguments.
                        internal static SpacetimeDB.Internal.Errno CallLocalMigration(
                            int id,
                            SpacetimeDB.Internal.BytesSource args,
                            SpacetimeDB.Internal.BytesSink error
                        ) => id switch {
                            {{IndentGeneratedCode(string.Join(
                                "\n",
                                migrationNames.Select((m, i) => $"{i} => __call_migration_{i}(error),")
                            ), 8)}}
                            _ => throw new System.ArgumentOutOfRangeException(nameof(id), id, "Unknown migration id")
                        };
                    }
                    
                    #pragma warning restore STDB_UNSTABLE
                    #pragma warning restore CS0436
                    """
                );
            }
        );
    }
}
