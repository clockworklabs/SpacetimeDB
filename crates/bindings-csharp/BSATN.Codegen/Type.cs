namespace SpacetimeDB.Codegen;

// Generate code to implement serialization to the BSATN format (https://spacetimedb.com/docs/bsatn).
// C# doesn't support static methods in interfaces, so instead we declare a zero-sized `struct` type that implements
// the serialization interface (IReadWrite) for us.
//
// See BSATN.Runtime for the support code referenced by code generation,
// and see Codegen.Tests/fixtures/*/snapshots for examples of generated code.
// Also, if you set <EmitCompilerGeneratedFiles>true</EmitCompilerGeneratedFiles> in a csproj,
// you can find the generated code in obj/Debug/*/generated/SpacetimeDB.BSATN.Codegen.

using System.Collections.Immutable;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;
using static Utils;

/// <summary>
/// The type of a member of one of the types we are generating code for.
///
/// Knows how to serialize and deserialize the member.
///
/// Also knows how to compare the member for equality and compute its hash code.
/// We can't just use Equals and GetHashCode for this, because they implement reference
/// equality for arrays and Lists.
///
/// (It would be nice to be able to dynamically build EqualityComparers at runtime
/// to do these operations, but this seems to require either (A) reflective calls
/// or (B) instantiating generics at runtime. These are (A) slow and (B) very slow
/// when compiling under IL2CPP. Instead, we just inline the needed loops to compute
/// the relevant values. This is very simple for IL2CPP to optimize.
/// That's good, since Equals and GetHashCode for BSATN types are used in hot parts
/// of the codebase.)
/// </summary>
/// <param name="Name">The name of the type</param>
/// <param name="BSATNName">The name of the BSATN struct for the type.</param>
public abstract record TypeUse(string Name, string BSATNName)
{
    internal static string BSATN_FIELD_SUFFIX = "RW";

    /// <summary>
    /// The name of the static field containing an IReadWrite in the IReadWrite struct associated with this type.
    /// We make sure this is different from the field name so that collisions cannot occur.
    /// </summary>
    public static string BsatnFieldSuffix => $"{BSATN_FIELD_SUFFIX}";

    /// <summary>
    /// Parse a type use for a member.
    /// </summary>
    /// <param name="member">The member name. Only used for reporting parsing failures.</param>
    /// <param name="typeSymbol">The type we are using. May not be the type of the member: this method is called recursively.</param>
    /// <param name="diag"></param>
    /// <returns></returns>
    public static TypeUse Parse(ISymbol member, ITypeSymbol typeSymbol, DiagReporter diag)
    {
        if (typeSymbol.SpecialType == SpecialType.System_Void)
        {
            // Treat void as equivalent to Unit type
            return new ReferenceUse("SpacetimeDB.Unit", "SpacetimeDB.Unit.BSATN");
        }

        var type = SymbolToName(typeSymbol);
        string typeInfo;

        try
        {
            typeInfo = GetTypeInfo(typeSymbol);
        }
        catch (UnresolvedTypeException)
        {
            // If it's an unresolved type, this error will have been already highlighted by .NET itself, no need to add noise.
            // Just add some dummy type to avoid further errors.
            // Note that we just use `object` here because emitting the unresolved type's name again would produce more of said noise.
            typeInfo = "SpacetimeDB.BSATN.Unsupported<object>";
        }
        catch (Exception e)
        {
            diag.Report(ErrorDescriptor.UnsupportedType, (member, typeSymbol, e));
            // dummy BSATN implementation to produce fewer noisy errors
            typeInfo = $"SpacetimeDB.BSATN.Unsupported<{type}>";
        }

        return typeSymbol switch
        {
            ITypeParameterSymbol => new ReferenceUse(type, typeInfo),
            IArrayTypeSymbol { ElementType: var elementType } => new ArrayUse(
                type,
                typeInfo,
                Parse(member, elementType, diag)
            ),
            INamedTypeSymbol named => named.OriginalDefinition.ToString() switch
            {
                "SpacetimeDB.Result<T, E>" or "SpacetimeDB.Result<T,E>" => new ResultUse(
                    type,
                    typeInfo,
                    Parse(member, named.TypeArguments[0], diag),
                    Parse(member, named.TypeArguments[1], diag)
                ),
                "System.Collections.Generic.List<T>" => new ListUse(
                    type,
                    typeInfo,
                    Parse(member, named.TypeArguments[0], diag)
                ),
                "System.Nullable<T>" => new NullableUse(
                    type,
                    typeInfo,
                    Parse(member, named.TypeArguments[0], diag)
                ),
                UnsafeTextUse.UnityName => new UnsafeTextUse(type, typeInfo),
                UnsafeListUse.UnityName => new UnsafeListUse(
                    type,
                    typeInfo,
                    Parse(member, named.TypeArguments[0], diag)
                ),
                _ => named.IsValueType
                    ? (
                        named.TypeKind == Microsoft.CodeAnalysis.TypeKind.Enum
                            ? new EnumUse(type, typeInfo)
                            : new ValueUse(type, typeInfo, IsNativeRow(named))
                    )
                    : new ReferenceUse(type, typeInfo),
            },
            _ => throw new InvalidOperationException($"Unsupported type {type}"),
        };
    }

    /// <summary>
    /// Get the name of the BSATN struct for this type.
    /// </summary>
    public virtual string ToBSATNString()
    {
        return this.BSATNName;
    }

    public virtual string ToBSATNString2()
    {
        return this.BSATNName;
    }

    /// <summary>
    /// Get a statement that declares outVar and assigns (inVar1 logically-equals inVar2) to it.
    /// logically-equals:
    /// - recursively compares lists and arrays by sequence equality.
    /// - is the same as .Equals( ) for everything else.
    ///
    /// This can't be an expression because some types need to use loops.
    /// </summary>
    /// <param name="inVar1">A variable of type `Type` that we want to hash.</param>
    /// <param name="inVar2">A variable of type `Type` that we want to hash.</param>
    /// <param name="outVar">The variable to declare and store the `Equals` bool in.</param>
    /// <param name="level">Iteration level counter. You don't need to set this.</param>
    /// <returns></returns>
    public abstract string EqualsStatement(
        string inVar1,
        string inVar2,
        string outVar,
        int level = 0
    );

    /// <summary>
    /// Get a statement that declares outVar and assigns the hash code of inVar to it.
    ///
    /// This can't be an expression because some types need to use loops.
    /// </summary>
    /// <param name="inVar">A variable of type `Type` that we want to hash.</param>
    /// <param name="outVar">The variable to declare and store the hash in.</param>
    /// <param name="level">Iteration level counter. You don't need to set this.</param>
    /// <returns></returns>
    public abstract string GetHashCodeStatement(string inVar, string outVar, int level = 0);

    /// <summary>
    /// Get a statement that frees the native memory of inVar, a variable that can be passed by <c>ref</c>,
    /// or an empty string if this type owns none.
    /// Only types used in a <c>SpacetimeDB.INativeRow</c> (Unity's native collections) own native memory.
    /// </summary>
    public virtual string DisposeStatement(string inVar, int level = 0) => "";

    /// <summary>Whether <paramref name="type"/> implements the client SDK's <c>SpacetimeDB.INativeRow</c>.</summary>
    public static bool IsNativeRow(ITypeSymbol type) =>
        type.AllInterfaces.Any(i => i.ToString() == "SpacetimeDB.INativeRow");
}

/// <summary>
/// A use of a Result&lt;T, E&gt; type.
/// </summary>
public sealed record ResultUse : TypeUse
{
    public TypeUse Ok { get; }
    public TypeUse Err { get; }

    public string TypeName { get; }

    public ResultUse(string typeName, string typeInfo, TypeUse ok, TypeUse err)
        : base(typeName, typeInfo)
    {
        Ok = ok;
        Err = err;
        TypeName = typeName;
    }

    public override string ToBSATNString()
    {
        return $"{TypeName}.BSATN<{Ok.BSATNName}, {Err.BSATNName}>";
    }

    public override string ToBSATNString2()
    {
        return $"{TypeName}.BSATN<{Ok.BSATNName}, {Err.BSATNName}>";
    }

    public override string EqualsStatement(
        string inVar1,
        string inVar2,
        string outVar,
        int level = 0
    ) => $"var {outVar} = {inVar1} == {inVar2};";

    public override string GetHashCodeStatement(string inVar, string outVar, int level = 0) =>
        $"var {outVar} = {inVar}.GetHashCode();";
}

/// <summary>
/// A use of an enum type.
/// (This is a C# enum, not one of our tagged enums.)
/// </summary>
/// <param name="Type"></param>
/// <param name="TypeInfo"></param>
public record EnumUse(string Type, string TypeInfo) : TypeUse(Type, TypeInfo)
{
    // We just use `==` here, rather than `.Equals`, because
    // C# enums don't provide a `bool Equals(Self other)`, and
    // using `.Equals(object other)` allocates, which we want to avoid.
    //
    // We could instead generate custom .Equals for enums -- except that requires
    // partial enums, and I'm not sure such things exist.
    public override string EqualsStatement(
        string inVar1,
        string inVar2,
        string outVar,
        int level = 0
    ) => $"var {outVar} = {inVar1} == {inVar2};";

    public override string GetHashCodeStatement(string inVar, string outVar, int level = 0) =>
        $"var {outVar} = {inVar}.GetHashCode();";
}

/// <summary>
/// A use of a value type (that is not an enum).
/// </summary>
/// <param name="Type"></param>
/// <param name="TypeInfo"></param>
/// <param name="NativeRow">Whether the type implements <c>SpacetimeDB.INativeRow</c>.</param>
public record ValueUse(string Type, string TypeInfo, bool NativeRow) : TypeUse(Type, TypeInfo)
{
    // A constrained call: calling the explicit implementation through a cast would box the struct.
    public override string DisposeStatement(string inVar, int level = 0) =>
        NativeRow ? $"SpacetimeDB.NativeRow.Dispose(ref {inVar});" : "";

    public override string EqualsStatement(
        string inVar1,
        string inVar2,
        string outVar,
        int level = 0
    ) => $"var {outVar} = {inVar1}.Equals({inVar2});";

    public override string GetHashCodeStatement(string inVar, string outVar, int level = 0) =>
        $"var {outVar} = {inVar}.GetHashCode();";
}

/// <summary>
/// A use of a nullable value type (e.g. <c>int?</c>, <c>MyStruct?</c>).
/// </summary>
/// <param name="Type"></param>
/// <param name="TypeInfo"></param>
/// <param name="ValueType">The type of the value.</param>
public record NullableUse(string Type, string TypeInfo, TypeUse ValueType) : TypeUse(Type, TypeInfo)
{
    // Values are compared and hashed as their own type does, not with `System.Nullable.Equals`:
    // that goes through `EqualityComparer<T>.Default`, which Burst can't compile and which compares
    // native collections by pointer. The hash of null is 0, as for `Nullable<T>.GetHashCode`.
    public override string EqualsStatement(
        string inVar1,
        string inVar2,
        string outVar,
        int level = 0
    )
    {
        var innerTmp1 = $"___valA{level}";
        var innerTmp2 = $"___valB{level}";
        var innerOutVar = $"___out{level + 1}";

        return $$"""
            var {{outVar}} = {{inVar1}}.HasValue == {{inVar2}}.HasValue;
            if ({{outVar}} && {{inVar1}}.HasValue) {
                var {{innerTmp1}} = {{inVar1}}.GetValueOrDefault();
                var {{innerTmp2}} = {{inVar2}}.GetValueOrDefault();
                {{ValueType.EqualsStatement(innerTmp1, innerTmp2, innerOutVar, level + 1)}}
                {{outVar}} = {{innerOutVar}};
            }
            """;
    }

    public override string GetHashCodeStatement(string inVar, string outVar, int level = 0)
    {
        var innerTmp = $"___val{level}";
        var innerOutVar = $"___out{level + 1}";

        return $$"""
            var {{outVar}} = 0;
            if ({{inVar}}.HasValue) {
                var {{innerTmp}} = {{inVar}}.GetValueOrDefault();
                {{ValueType.GetHashCodeStatement(innerTmp, innerOutVar, level + 1)}}
                {{outVar}} = {{innerOutVar}};
            }
            """;
    }

    // The value is a copy, but it points to the same native memory.
    public override string DisposeStatement(string inVar, int level = 0)
    {
        var innerTmp = $"___val{level}";
        var inner = ValueType.DisposeStatement(innerTmp, level + 1);
        return inner == ""
            ? ""
            : $$"""
                if ({{inVar}}.HasValue) {
                    var {{innerTmp}} = {{inVar}}.GetValueOrDefault();
                    {{inner}}
                }
                """;
    }
}

/// <summary>
/// A use of Unity's <c>UnsafeText</c>, a UTF-8 string in native memory, in a Burst-compatible type.
/// Its serializer is in the Unity build of the client SDK.
/// Compared and hashed by content: <c>UnsafeText</c>'s own <c>Equals</c> compares pointers.
/// </summary>
public record UnsafeTextUse(string Type, string TypeInfo) : TypeUse(Type, TypeInfo)
{
    public const string UnityName = "Unity.Collections.LowLevel.Unsafe.UnsafeText";
    public const string BSATNType = "SpacetimeDB.BSATN.UnsafeTextRW";

    public override string EqualsStatement(
        string inVar1,
        string inVar2,
        string outVar,
        int level = 0
    ) => $"var {outVar} = {BSATNType}.ContentEquals({inVar1}, {inVar2});";

    public override string GetHashCodeStatement(string inVar, string outVar, int level = 0) =>
        $"var {outVar} = {BSATNType}.ContentHash({inVar});";

    public override string DisposeStatement(string inVar, int level = 0) => $"{inVar}.Dispose();";
}

/// <summary>
/// A use of Unity's <c>UnsafeList&lt;T&gt;</c>, a list in native memory, in a Burst-compatible type.
/// Its serializer is in the Unity build of the client SDK.
/// Compared and hashed by content, with plain arithmetic so that Burst can compile it.
/// </summary>
public record UnsafeListUse(string Type, string TypeInfo, TypeUse ElementType)
    : TypeUse(Type, TypeInfo)
{
    public const string UnityName = "Unity.Collections.LowLevel.Unsafe.UnsafeList<T>";
    public const string BSATNType = "SpacetimeDB.BSATN.UnsafeListRW";

    public override string EqualsStatement(
        string inVar1,
        string inVar2,
        string outVar,
        int level = 0
    )
    {
        var iterVar = $"___i{level}";
        var innerTmp1 = $"___tmpA{level}";
        var innerTmp2 = $"___tmpB{level}";
        var innerOutVar = $"___out{level + 1}";

        return $$"""
            var {{outVar}} = {{inVar1}}.Length == {{inVar2}}.Length;
            for (int {{iterVar}} = 0; {{outVar}} && {{iterVar}} < {{inVar1}}.Length; {{iterVar}}++) {
                var {{innerTmp1}} = {{inVar1}}[{{iterVar}}];
                var {{innerTmp2}} = {{inVar2}}[{{iterVar}}];
                {{ElementType.EqualsStatement(innerTmp1, innerTmp2, innerOutVar, level + 1)}}
                {{outVar}} = {{innerOutVar}};
            }
            """;
    }

    public override string GetHashCodeStatement(string inVar, string outVar, int level = 0)
    {
        var iterVar = $"___i{level}";
        var innerTmp = $"___tmp{level}";
        var innerOutVar = $"___out{level + 1}";

        return $$"""
            var {{outVar}} = {{inVar}}.Length;
            for (int {{iterVar}} = 0; {{iterVar}} < {{inVar}}.Length; {{iterVar}}++) {
                var {{innerTmp}} = {{inVar}}[{{iterVar}}];
                {{ElementType.GetHashCodeStatement(innerTmp, innerOutVar, level + 1)}}
                {{outVar}} = unchecked({{outVar}} * 31 + {{innerOutVar}});
            }
            """;
    }

    public override string DisposeStatement(string inVar, int level = 0)
    {
        var iterVar = $"___i{level}";
        var element = ElementType.DisposeStatement($"{inVar}.ElementAt({iterVar})", level + 1);
        return element == ""
            ? $"{inVar}.Dispose();"
            : $$"""
                for (int {{iterVar}} = 0; {{iterVar}} < {{inVar}}.Length; {{iterVar}}++) {
                    {{element}}
                }
                {{inVar}}.Dispose();
                """;
    }
}

/// <summary>
/// A use of a reference type.
/// </summary>
/// <param name="Type"></param>
/// <param name="TypeInfo"></param>
public record ReferenceUse(string Type, string TypeInfo) : TypeUse(Type, TypeInfo)
{
    public override string EqualsStatement(
        string inVar1,
        string inVar2,
        string outVar,
        int level = 0
    ) => $"var {outVar} = {inVar1} == null ? {inVar2} == null : {inVar1}.Equals({inVar2});";

    public override string GetHashCodeStatement(string inVar, string outVar, int level = 0) =>
        $"var {outVar} = {inVar} == null ? 0 : {inVar}.GetHashCode();";
}

/// <summary>
/// A use of an array type.
/// </summary>
/// <param name="Type"></param>
/// <param name="TypeInfo"></param>
/// <param name="ElementType"></param>
public record ArrayUse(string Type, string TypeInfo, TypeUse ElementType) : TypeUse(Type, TypeInfo)
{
    public override string EqualsStatement(
        string inVar1,
        string inVar2,
        string outVar,
        int level = 0
    )
    {
        var iterVar = $"___i{level}";
        var innerOutVar = $"___out{level + 1}";

        return $$"""
            var {{outVar}} = true;
            if ({{inVar1}} == null || {{inVar2}} == null) {
                {{outVar}} = {{inVar1}} == {{inVar2}};
            } else if ({{inVar1}}.Length != {{inVar2}}.Length) {
                {{outVar}} = false;
            } else {
                for (int {{iterVar}} = 0; {{iterVar}} < {{inVar1}}.Length; {{iterVar}}++) {
                    {{ElementType.EqualsStatement(
                $"{inVar1}[{iterVar}]",
                $"{inVar2}[{iterVar}]",
                innerOutVar,
                level + 1
            )}}
                    if (!{{innerOutVar}}) {
                        {{outVar}} = false;
                        break;
                    }
                }
            }
            """;
    }

    public override string GetHashCodeStatement(string inVar, string outVar, int level = 0)
    {
        var iterVar = $"___i{level}";
        var innerHashCode = $"___hc{level}";
        var innerOutVar = $"___out{level + 1}";

        return $$"""
            var {{outVar}} = 0;
            if ({{inVar}} != null) {
                var {{innerHashCode}} = new System.HashCode();
                for (int {{iterVar}} = 0; {{iterVar}} < {{inVar}}.Length; {{iterVar}}++) {
                    {{ElementType.GetHashCodeStatement(
                $"{inVar}[{iterVar}]",
                innerOutVar,
                level + 1
            )}}
                    {{innerHashCode}}.Add({{innerOutVar}});
                }
                {{outVar}} = {{innerHashCode}}.ToHashCode();
            }
            """;
    }
}

/// <summary>
/// A use of a list type.
/// </summary>
/// <param name="Type"></param>
/// <param name="TypeInfo"></param>
/// <param name="ElementType"></param>
public record ListUse(string Type, string TypeInfo, TypeUse ElementType) : TypeUse(Type, TypeInfo)
{
    public override string EqualsStatement(
        string inVar1,
        string inVar2,
        string outVar,
        int level = 0
    )
    {
        var iterVar = $"___i{level}";
        // needed to avoid warnings on list re-reference.
        var innerTmp1 = $"___tmpA{level}";
        var innerTmp2 = $"___tmpB{level}";
        var innerOutVar = $"___out{level + 1}";

        return $$"""
            var {{outVar}} = true;
            if ({{inVar1}} == null || {{inVar2}} == null) {
                {{outVar}} = {{inVar1}} == {{inVar2}};
            } else if ({{inVar1}}.Count != {{inVar2}}.Count) {
                {{outVar}} = false;
            } else {
                for (int {{iterVar}} = 0; {{iterVar}} < {{inVar1}}.Count; {{iterVar}}++) {
                    var {{innerTmp1}} = {{inVar1}}[{{iterVar}}];
                    var {{innerTmp2}} = {{inVar2}}[{{iterVar}}];
                    {{ElementType.EqualsStatement(innerTmp1, innerTmp2, innerOutVar, level + 1)}}
                    if (!{{innerOutVar}}) {
                        {{outVar}} = false;
                        break;
                    }
                }
            }
            """;
    }

    public override string GetHashCodeStatement(string inVar, string outVar, int level = 0)
    {
        var iterVar = $"___i{level}";
        var innerTmp = $"___tmp{level}";
        var innerHashCode = $"___hc{level}";
        var innerOutVar = $"___out{level + 1}";

        return $$"""
            var {{outVar}} = 0;
            if ({{inVar}} != null) {
                var {{innerHashCode}} = new System.HashCode();
                for (int {{iterVar}} = 0; {{iterVar}} < {{inVar}}.Count; {{iterVar}}++) {
                    var {{innerTmp}} = {{inVar}}[{{iterVar}}];
                    {{ElementType.GetHashCodeStatement(innerTmp, innerOutVar, level + 1)}}
                    {{innerHashCode}}.Add({{innerOutVar}});
                }
                {{outVar}} = {{innerHashCode}}.ToHashCode();
            }
            """;
    }
}

/// <summary>
/// A declaration of a member of a product or sum type.
/// </summary>
/// <param name="Name">The name of the member.</param>
/// <param name="Type">Type information relevant to the member.</param>
public record MemberDeclaration(
    string Name,
    // TODO: rename to `Type` once I've checked uses
    TypeUse Type
)
{
    public MemberDeclaration(ISymbol member, ITypeSymbol type, DiagReporter diag)
        : this(member.Name, TypeUse.Parse(member, type, diag)) { }

    public MemberDeclaration(IFieldSymbol field, DiagReporter diag)
        : this(field, field.Type, diag) { }

    public string Identifier => EscapeIdentifier(Name);

    public static string GenerateBsatnFields(
        Accessibility visibility,
        IEnumerable<MemberDeclaration> members
    )
    {
        var visStr = SyntaxFacts.GetText(visibility);
        return string.Join(
            "\n        ",
            members.Select(m =>
                $"{visStr} static readonly {m.Type.ToBSATNString()} {m.Identifier}{TypeUse.BsatnFieldSuffix} = new();"
            )
        );
    }

    public static string GenerateDefs(IEnumerable<MemberDeclaration> members) =>
        string.Join(
            ",\n                ",
            // we can't use nameof(m.Type.BsatnFieldName) because the bsatn field name differs from the logical name
            // assigned in the type.
            members.Select(m =>
                $"new(\"{m.Name}\", {m.Identifier}{TypeUse.BsatnFieldSuffix}.GetAlgebraicType(registrar))"
            )
        );
}

public enum TypeKind
{
    Product,
    Sum,
}

public static class SpacetimeDbFieldDiscovery
{
    private static readonly string[] SpacetimeDbRowAttributeNames =
    [
        "SpacetimeDB.TypeAttribute",
        "SpacetimeDB.TableAttribute",
    ];

    public static IEnumerable<IFieldSymbol> GetFieldsDeclaredInAnnotatedPartial(
        TypeDeclarationSyntax typeSyntax,
        INamedTypeSymbol type
    ) =>
        typeSyntax
            .Members.OfType<FieldDeclarationSyntax>()
            .SelectMany(f => f.Declaration.Variables)
            .Select(v => type.GetMembers(v.Identifier.ValueText).OfType<IFieldSymbol>().Single())
            .Where(f => !f.IsStatic);

    public static IFieldSymbol? FindSpacetimeDbField(ITypeSymbol rowType, string fieldName)
    {
        if (rowType is not INamedTypeSymbol namedRowType)
        {
            return null;
        }

        foreach (var typeSyntax in GetAnnotatedPartialDeclarations(namedRowType))
        {
            var field = GetFieldsDeclaredInAnnotatedPartial(typeSyntax, namedRowType)
                .FirstOrDefault(field => field.Name == fieldName);
            if (field is not null)
            {
                return field;
            }
        }

        return null;
    }

    private static IEnumerable<TypeDeclarationSyntax> GetAnnotatedPartialDeclarations(
        INamedTypeSymbol type
    ) =>
        type.GetAttributes()
            .Where(attr => SpacetimeDbRowAttributeNames.Contains(attr.AttributeClass?.ToString()))
            .Select(attr => attr.ApplicationSyntaxReference?.GetSyntax())
            .OfType<AttributeSyntax>()
            .Select(attr => attr.FirstAncestorOrSelf<TypeDeclarationSyntax>())
            .OfType<TypeDeclarationSyntax>()
            .Distinct();
}

public abstract record BaseTypeDeclaration<M>
    where M : MemberDeclaration, IEquatable<M>
{
    public readonly Scope Scope;
    public readonly string ShortName;
    public readonly string FullName;
    public readonly TypeKind Kind;
    public EquatableArray<M> Members { get; protected init; }

    /// <summary>The <c>Name</c> from <c>[SpacetimeDB.Type(Name = ...)]</c>, if set.</summary>
    public readonly string? SourceName;

    /// <summary>
    /// Whether the type implements the client SDK's <c>SpacetimeDB.INativeRow</c>, so its fields
    /// may own native memory, freed by a generated <c>Dispose</c>.
    /// </summary>
    public readonly bool NativeRow;

    /// <summary>
    /// Returns the escaped version of ShortName for use in generated C# code where the type name
    /// appears as an identifier (e.g., in IEquatable&lt;T&gt; or as a base type reference).
    /// </summary>
    public string ShortNameIdentifier => EscapeIdentifier(ShortName);

    protected abstract M ConvertMember(int index, IFieldSymbol field, DiagReporter diag);

    public BaseTypeDeclaration(GeneratorAttributeSyntaxContext context, DiagReporter diag)
    {
        var typeSyntax = (TypeDeclarationSyntax)context.TargetNode;
        var type = (INamedTypeSymbol)context.TargetSymbol;

        // Note: we could use naively use `type.GetMembers()` to get all fields of the type,
        // but some users add their own fields in extra partial declarations like this:
        //
        // ```csharp
        // [SpacetimeDB.Type]
        // partial class MyType
        // {
        //     public int TableField;
        // }
        //
        // partial class MyType
        // {
        //     public int ExtraField;
        // }
        // ```
        //
        // In this scenario, only fields declared inside the declaration with the `[SpacetimeDB.Type]` attribute
        // should be considered as BSATN fields, and others are expected to be ignored.
        //
        // To achieve this, we need to walk over the annotated type syntax node, collect the field names,
        // and look up the resolved field symbols only for those fields.
        var fields = SpacetimeDbFieldDiscovery.GetFieldsDeclaredInAnnotatedPartial(
            typeSyntax,
            type
        );

        // Check if type implements generic `SpacetimeDB.TaggedEnum<Variants>` and, if so, extract the `Variants` type.
        if (type.BaseType?.OriginalDefinition.ToString() == "SpacetimeDB.TaggedEnum<Variants>")
        {
            Kind = TypeKind.Sum;

            if (
                type.BaseType.TypeArguments.FirstOrDefault()
                is not INamedTypeSymbol { IsTupleType: true, TupleElements: var taggedEnumVariants }
            )
            {
                diag.Report(
                    ErrorDescriptor.TaggedEnumInlineTuple,
                    (
                        type.BaseType,
                        (SyntaxNode?)typeSyntax.BaseList?.Types.FirstOrDefault()?.Type ?? typeSyntax
                    )
                );
            }

            if (fields.FirstOrDefault() is { } field)
            {
                diag.Report(ErrorDescriptor.TaggedEnumField, field);
            }

            fields = taggedEnumVariants;
        }
        else
        {
            Kind = TypeKind.Product;
        }

        if (typeSyntax.TypeParameterList is { } typeParams)
        {
            diag.Report(ErrorDescriptor.TypeParams, typeParams);
        }

        Scope = new(typeSyntax);
        ShortName = type.Name;
        FullName = SymbolToName(type);
        SourceName =
            type.GetAttributes()
                .FirstOrDefault(attr =>
                    attr.AttributeClass?.ToString() == "SpacetimeDB.TypeAttribute"
                )
                ?.NamedArguments.FirstOrDefault(arg => arg.Key == "Name")
                .Value.Value as string;
        NativeRow = TypeUse.IsNativeRow(type);
        Members = new(
            fields.Select((field, index) => ConvertMember(index, field, diag)).ToImmutableArray()
        );
    }

    public static string JoinOrValue(
        string join,
        IEnumerable<String> stringArray,
        string resultIfArrayEmpty
    )
    {
        if (stringArray.Any())
        {
            return string.Join(join, stringArray);
        }
        return resultIfArrayEmpty;
    }

    /// <summary>The named members <see cref="ToExtensions"/> adds to a product type.</summary>
    public static readonly string[] GeneratedMemberNames =
    [
        "ReadFields",
        "WriteFields",
        "ToString",
        "BSATN",
        "GetHashCode",
        "Equals",
    ];

    public Scope.Extensions ToExtensions()
    {
        string read,
            write,
            getHashCode;

        var extensions = new Scope.Extensions(Scope, FullName);

        var bsatnDecls = Members.Cast<MemberDeclaration>();

        extensions.BaseTypes.Add($"System.IEquatable<{ShortNameIdentifier}>");

        if (Kind is TypeKind.Sum)
        {
            extensions.Contents.Append(
                string.Join(
                    "\n",
                    Members.Select(m =>
                        // C# puts field names in the same namespace as records themselves, and will complain about clashes if they match.
                        // To avoid this, we append an underscore to the field name.
                        // In most cases the field name shouldn't matter anyway as you'll idiomatically use pattern matching to extract the value.
                        $$"""
                            public sealed record {{m.Identifier}}({{m.Type.Name}} {{m.Identifier}}_) : {{ShortNameIdentifier}}
                            {
                                public override string ToString() =>
                                    $"{{m.Name}}({ SpacetimeDB.BSATN.StringUtil.GenericToString({{m.Identifier}}_) })";
                            }
                        
                        """
                    )
                )
            );

            read = $$"""
                    return reader.ReadByte() switch {
                        {{string.Join(
                            "\n            ",
                            bsatnDecls.Select((m, i) =>
                                $"{i} => new {m.Identifier}({m.Identifier}{TypeUse.BsatnFieldSuffix}.Read(reader)),"
                            )
                        )}}
                        _ => throw new System.InvalidOperationException("Invalid tag value, this state should be unreachable.")
                    };
            """;

            write = $$"""
            switch (value) {
            {{string.Join(
                "\n",
                bsatnDecls.Select((m, i) => $"""
                                                            case {m.Identifier}(var inner):
                                                                writer.Write((byte){i});
                                                                {m.Identifier}{TypeUse.BsatnFieldSuffix}.Write(writer, inner);
                                                                break;
                                                """))}}
                        }
            """;

            getHashCode = $$"""
            switch (this) {
            {{string.Join(
                    "\n",
                    bsatnDecls
                    .Select(member =>
                    {
                        var hashName = $"___hash{member.Name}";

                        return $"""
                                case {member.Identifier}(var inner):
                                    {member.Type.GetHashCodeStatement("inner", hashName)}
                                    return {hashName};
                        """;
                    }))}}
                    default:
                        return 0;
                    }
            """;
        }
        else
        {
            extensions.BaseTypes.Add("SpacetimeDB.BSATN.IStructuralReadWrite");

            extensions.Contents.Append(
                $$"""
                #if NET10_0_OR_GREATER
                [System.Runtime.CompilerServices.MethodImpl(System.Runtime.CompilerServices.MethodImplOptions.AggressiveInlining)]
                #endif
                public void ReadFields(System.IO.BinaryReader reader) {
            {{string.Join(
                    "\n",
                    bsatnDecls.Select(m => $"        {m.Identifier} = BSATN.{m.Identifier}{TypeUse.BsatnFieldSuffix}.Read(reader);")
                )}}
                }

                public void WriteFields(System.IO.BinaryWriter writer) {
            {{string.Join(
                    "\n",
                    bsatnDecls.Select(m => $"        BSATN.{m.Identifier}{TypeUse.BsatnFieldSuffix}.Write(writer, {m.Identifier});")
                )}}
                }

                object SpacetimeDB.BSATN.IStructuralReadWrite.GetSerializer() {
                    return new BSATN();
                }

            """
            );

            // escaping hell
            var start = "{{";
            var end = "}}";

            extensions.Contents.Append(
                $$"""
                public override string ToString() =>
                    $"{{ShortName}} {{start}} {{string.Join(
                        ", ",
                        bsatnDecls.Select(m => $$"""{{m.Name}} = {SpacetimeDB.BSATN.StringUtil.GenericToString({{m.Identifier}})}""")
                    )}} {{end}}";
            """
            );

            // Directly allocating the result object here (instead of calling e.g. IStructuralReadWrite.Read<T>, which does the same thing)
            // avoids generics; we've found that generics often result in reflective code being generated.
            // Using simple code here hopefully helps IL2CPP and Mono do this faster.
            read = $$"""
                    var ___result = new {{FullName}}();
                    ___result.ReadFields(reader);
                    return ___result;
                """;

            write = "value.WriteFields(writer);";

            if (NativeRow)
            {
                extensions.Contents.Append(
                    $$"""

                    void SpacetimeDB.INativeRow.Dispose() {
                        {{string.Join(
                            "\n        ",
                            bsatnDecls
                                .Select(m => m.Type.DisposeStatement($"this.{m.Identifier}"))
                                .Where(statement => statement != "")
                        )}}
                    }

                """
                );
            }

            static string DeclHashName(MemberDeclaration decl) => $"___hash{decl.Name}";

            getHashCode = $$"""
                {{string.Join("\n", bsatnDecls.Select(decl => decl.Type.GetHashCodeStatement(decl.Identifier, DeclHashName(decl))))}}
                return {{JoinOrValue(
                    " ^\n            ",
                    bsatnDecls.Select(DeclHashName),
                    "0" // if there are no members, the hash is 0.
                )}};
                """;
        }

        // Only pass the name when set, so unnamed types generate the same code as before.
        var sourceNameArg = SourceName is null
            ? ""
            : ", " + SymbolDisplay.FormatLiteral(SourceName, true);

        extensions.Contents.Append(
            $$"""

                public readonly partial struct BSATN : SpacetimeDB.BSATN.IReadWrite<{{FullName}}>
                {
                    {{MemberDeclaration.GenerateBsatnFields(Accessibility.Internal, bsatnDecls)}}

                    public {{FullName}} Read(System.IO.BinaryReader reader) {
                        {{read}}
                    }

                    public void Write(System.IO.BinaryWriter writer, {{FullName}} value) {
                        {{write}}
                    }

                    public SpacetimeDB.BSATN.AlgebraicType.Ref GetAlgebraicType(SpacetimeDB.BSATN.ITypeRegistrar registrar) =>
                        registrar.RegisterType<{{FullName}}>(_ => new SpacetimeDB.BSATN.AlgebraicType.{{Kind}}(new SpacetimeDB.BSATN.AggregateElement[] {
                            {{MemberDeclaration.GenerateDefs(Members)}}
                        }){{sourceNameArg}});

                    SpacetimeDB.BSATN.AlgebraicType SpacetimeDB.BSATN.IReadWrite<{{FullName}}>.GetAlgebraicType(SpacetimeDB.BSATN.ITypeRegistrar registrar) =>
                        GetAlgebraicType(registrar);
                }
                
                public override int GetHashCode()
                {
                    {{getHashCode}}
                }
            
            """
        );

        if (!Scope.IsRecord)
        {
            // If we are a reference type, various equality methods need to take nullable references.
            // If we are a value type, everything is pleasantly by-value.
            var fullNameMaybeRef = $"{FullName}{(Scope.IsStruct ? "" : "?")}";
            static string DeclEqualsName(MemberDeclaration decl) => $"___eq{decl.Name}";

            // A struct can't be null, and casting it to `object` for a null check would box it.
            var operators = Scope.IsStruct
                ? $$"""
                    public static bool operator == ({{FullName}} this_, {{FullName}} that) => this_.Equals(that);

                    public static bool operator != ({{FullName}} this_, {{FullName}} that) => !this_.Equals(that);
                """
                : $$"""
                    public static bool operator == ({{fullNameMaybeRef}} this_, {{fullNameMaybeRef}} that) {
                        if (((object?)this_) == null || ((object?)that) == null) {
                            return object.Equals(this_, that);
                        }
                        return this_.Equals(that);
                    }

                    public static bool operator != ({{fullNameMaybeRef}} this_, {{fullNameMaybeRef}} that) {
                        if (((object?)this_) == null || ((object?)that) == null) {
                            return !object.Equals(this_, that);
                        }
                        return !this_.Equals(that);
                    }
                """;

            extensions.Contents.Append(
                $$"""

            #nullable enable
                public bool Equals({{fullNameMaybeRef}} that)
                {
                    {{(Scope.IsStruct ? "" : "if (((object?)that) == null) { return false; }\n        ")}}
                    {{string.Join("\n", bsatnDecls.Select(decl => decl.Type.EqualsStatement($"this.{decl.Identifier}", $"that.{decl.Identifier}", DeclEqualsName(decl))))}}
                    return {{JoinOrValue(
                        " &&\n        ",
                        bsatnDecls.Select(DeclEqualsName),
                        "true" // if there are no elements, the structs are equal :)
                    )}};
                }

                public override bool Equals(object? that) {
                    return that is {{FullName}} t && Equals(t);
                }

            {{operators}}
            #nullable restore
            """
            );
        }

        return extensions;
    }
}

record TypeDeclaration : BaseTypeDeclaration<MemberDeclaration>
{
    public TypeDeclaration(GeneratorAttributeSyntaxContext context, DiagReporter diag)
        : base(context, diag) { }

    protected override MemberDeclaration ConvertMember(
        int index,
        IFieldSymbol field,
        DiagReporter diag
    ) => new(field, diag);
}

[Generator]
public class Type : IIncrementalGenerator
{
    public void Initialize(IncrementalGeneratorInitializationContext context)
    {
        context
            .SyntaxProvider.ForAttributeWithMetadataName(
                "SpacetimeDB.TypeAttribute",
                // for enums, we just do diagnostics, nothing else
                predicate: (node, ct) => node is EnumDeclarationSyntax,
                transform: (context, ct) =>
                    context.ParseWithDiags(diag =>
                    {
                        var enumType = (EnumDeclarationSyntax)context.TargetNode;

                        // Ensure variants are contiguous as SATS enums don't support explicit tags.
                        foreach (var variant in enumType.Members)
                        {
                            if (variant.EqualsValue is { } equalsValue)
                            {
                                diag.Report(
                                    ErrorDescriptor.EnumWithExplicitValues,
                                    (equalsValue, variant, enumType)
                                );
                            }
                        }

                        // Ensure all enums fit in `byte` as that's what SATS uses for tags.
                        if (enumType.Members.Count > 256)
                        {
                            diag.Report(ErrorDescriptor.EnumTooManyVariants, enumType);
                        }

                        // Unused empty type.
                        return default(ValueTuple);
                    })
            )
            .ReportDiagnostics(context)
            .WithTrackingName("SpacetimeDB.Type.ParseEnum");

        context
            .SyntaxProvider.ForAttributeWithMetadataName(
                "SpacetimeDB.TypeAttribute",
                // parse anything except enums here (they're handled above)
                predicate: (node, ct) => node is not EnumDeclarationSyntax,
                transform: (context, ct) =>
                    context.ParseWithDiags(diag => new TypeDeclaration(context, diag))
            )
            .ReportDiagnostics(context)
            .WithTrackingName("SpacetimeDB.Type.Parse")
            .Select((type, ct) => type.ToExtensions())
            .WithTrackingName("SpacetimeDB.Type.GenerateExtensions")
            .RegisterSourceOutputs(context);
    }
}
