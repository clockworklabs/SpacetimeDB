namespace SpacetimeDB.Codegen;

using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;
using static Utils;

internal record MigrationDeclaration
{
    public readonly string FullName;

    /// <summary>The old schema's hash as 64 lowercase hex digits, or null if it's malformed.</summary>
    public readonly string? Hash;

    public readonly bool IsValid;

    private readonly Scope scope;

    /// <summary>Whether the migration is partial, so <c>MigrationContext</c> can be added to it.</summary>
    private readonly bool canExtend;

    /// <summary>
    /// How the extension declares Dropped to add <c>Local</c> to it: the whole class if the
    /// migration doesn't declare one, or another part if it's partial. Null if it can't be
    /// extended.
    /// </summary>
    private readonly string? droppedDeclaration;

    /// <summary>
    /// The visibility of <c>MigrationContext.Dropped</c>, or null if Dropped can't be extended or
    /// is too private for the property to expose.
    /// </summary>
    private readonly string? droppedVisibility;

    public MigrationDeclaration(GeneratorAttributeSyntaxContext context, DiagReporter diag)
    {
        var migration = (INamedTypeSymbol)context.TargetSymbol;
        FullName = SymbolToName(migration);
        IsValid = true;
        scope = new Scope((MemberDeclarationSyntax)context.TargetNode);

        var attr = context.Attributes.Single();
        var hash = attr.ParseAs<MigrationAttribute>().Hash;
        Hash = ParseHash(hash);
        if (Hash is null)
        {
            diag.Report(ErrorDescriptor.InvalidMigrationHash, (attr, hash));
            IsValid = false;
        }

        if (!IsStaticPartialClass(migration))
        {
            diag.Report(ErrorDescriptor.MigrationNotStaticPartial, migration);
            IsValid = false;
        }

        // `MigrationContext` is generated even when the migration is invalid, so that `Migrate`
        // doesn't add errors of its own. That only needs the migration to be partial.
        canExtend = IsPartial(migration);

        var dropped = migration.GetTypeMembers("Dropped").FirstOrDefault();
        (droppedDeclaration, droppedVisibility) = dropped switch
        {
            null => ("internal static partial class Dropped", "internal"),
            _
                when dropped.TypeKind != Microsoft.CodeAnalysis.TypeKind.Class
                    || !IsPartial(dropped) => (null, null),
            _ => (
                "partial class Dropped",
                dropped.DeclaredAccessibility switch
                {
                    Accessibility.Public => "public",
                    Accessibility.Internal => "internal",
                    _ => null,
                }
            ),
        };
        // `MigrationContext.Dropped` can't be more accessible than `Dropped`, and has to be visible
        // to `Migrate`.
        if (
            dropped is null
            || !IsStaticPartialClass(dropped)
            || dropped.DeclaredAccessibility is not (Accessibility.Internal or Accessibility.Public)
        )
        {
            diag.Report(ErrorDescriptor.MigrationDroppedNotStaticPartial, (migration, dropped));
            IsValid = false;
        }

        var migrate = migration.GetMembers("Migrate").OfType<IMethodSymbol>().ToArray();
        if (migrate is not [var method] || !IsMigrate(method))
        {
            diag.Report(
                ErrorDescriptor.MigrateSignature,
                (migration, migrate.FirstOrDefault(m => !IsMigrate(m)))
            );
            IsValid = false;
            return;
        }
        // A build without the attribute's symbol leaves the call to `Migrate` out, and the dropped
        // tables would be deleted without their rows being copied.
        var conditional = method
            .GetAttributes()
            .FirstOrDefault(attr =>
                attr.AttributeClass?.ToDisplayString() == "System.Diagnostics.ConditionalAttribute"
            );
        if (conditional is not null)
        {
            diag.Report(ErrorDescriptor.ConditionalMigrate, conditional);
            IsValid = false;
        }
    }

    /// <summary>
    /// Generates <c>MigrationContext</c> and the <c>Dropped.Local</c> class that dropped tables add
    /// their handles to, as much of them as the migration's declarations allow. An invalid
    /// migration is reported, and still gets them so that <c>Migrate</c> only fails on what's
    /// actually wrong.
    /// </summary>
    public IEnumerable<Scope.Extensions> ToExtensions()
    {
        if (!canExtend)
        {
            yield break;
        }
        var droppedProperty = droppedVisibility is null
            ? ""
            : $$"""

                    /// <summary>The old schema's tables that this migration drops. They're read-only.</summary>
                    {{droppedVisibility}} global::{{FullName}}.Dropped.Local Dropped { get; } = new();
                """;
        var extensions = new Scope.Extensions(scope, FullName);
        extensions.Contents.Append(
            $$"""
            /// <summary>What a migration's <c>Migrate</c> method can access.</summary>
            public sealed class MigrationContext
            {
                /// <summary>The new schema's tables, to copy the old rows into.</summary>
                public global::SpacetimeDB.Local Db { get; } = new();
            {{droppedProperty}}

                internal MigrationContext() { }
            }
            """
        );
        if (droppedDeclaration is not null)
        {
            extensions.Contents.Append(
                $$"""


                {{droppedDeclaration}}
                {
                    /// <summary>Read-only handles for the old schema's tables.</summary>
                    public sealed partial class Local
                    {
                        internal Local() { }
                    }
                }
                """
            );
        }
        yield return extensions;
    }

    /// <summary>
    /// Registers the migration with a <c>ModuleBuilder builder</c>, given the statements that
    /// register its dropped tables with a <c>MigrationBuilder dropped</c>.
    /// </summary>
    public string GenerateRegistration(IEnumerable<string> droppedTables)
    {
        // The bytes in the order the hash is written, as `RegisterMigration` expects.
        var bytes = string.Join(
            ", ",
            Enumerable.Range(0, Hash!.Length / 2).Select(i => "0x" + Hash.Substring(i * 2, 2))
        );
        return $$"""
            builder.RegisterMigration([{{bytes}}], dropped =>
            {
                {{string.Join("\n", droppedTables)}}
            });
            """;
    }

    public static bool IsInDropped(ISymbol symbol) => GetDropped(symbol) is not null;

    /// <summary>The migration's Dropped class that contains <paramref name="symbol"/>, if any.</summary>
    public static INamedTypeSymbol? GetDropped(ISymbol symbol)
    {
        for (var type = symbol.ContainingType; type is not null; type = type.ContainingType)
        {
            if (type.Name == "Dropped" && type.ContainingType is { } outer && IsMigration(outer))
            {
                return type;
            }
        }
        return null;
    }

    /// <summary>The migration class that contains <paramref name="symbol"/>, if any.</summary>
    public static INamedTypeSymbol? GetMigration(ISymbol symbol)
    {
        for (var type = symbol.ContainingType; type is not null; type = type.ContainingType)
        {
            if (IsMigration(type))
            {
                return type;
            }
        }
        return null;
    }

    private static bool IsMigration(INamedTypeSymbol type) =>
        type.GetAttributes()
            .Any(a => a.AttributeClass?.ToString() == typeof(MigrationAttribute).FullName);

    // This is used to throw ErrorDescriptor.DroppedColumnTypeOutsideDropped
    public static ITypeSymbol? FindTypeOutsideDropped(ITypeSymbol type, INamedTypeSymbol dropped)
    {
        switch (type)
        {
            case IArrayTypeSymbol array:
                return FindTypeOutsideDropped(array.ElementType, dropped);
            case INamedTypeSymbol named:
                if (
                    SymbolEqualityComparer.Default.Equals(
                        named.ContainingAssembly,
                        dropped.ContainingAssembly
                    ) && !IsDeclaredIn(named, dropped)
                )
                {
                    return named;
                }
                return named
                    .TypeArguments.Select(arg => FindTypeOutsideDropped(arg, dropped))
                    .FirstOrDefault(found => found is not null);
            default:
                return null;
        }
    }

    private static bool IsDeclaredIn(INamedTypeSymbol type, INamedTypeSymbol container)
    {
        for (var outer = type.ContainingType; outer is not null; outer = outer.ContainingType)
        {
            if (SymbolEqualityComparer.Default.Equals(outer, container))
            {
                return true;
            }
        }
        return false;
    }

    public static void ReportIfInDropped(ISymbol symbol, string kind, DiagReporter diag)
    {
        if (IsInDropped(symbol))
        {
            diag.Report(ErrorDescriptor.DeclaredInDropped, (symbol, kind));
        }
    }

    private static string? ParseHash(string hash) =>
        hash.Length == 66 && hash.StartsWith("0x") && hash.Skip(2).All(IsHexDigit)
            ? hash[2..].ToLowerInvariant()
            : null;

    private static bool IsHexDigit(char c) =>
        c is (>= '0' and <= '9') or (>= 'a' and <= 'f') or (>= 'A' and <= 'F');

    private static bool IsStaticPartialClass(INamedTypeSymbol type) =>
        type.IsStatic && IsPartial(type);

    private static bool IsPartial(INamedTypeSymbol type) =>
        type.DeclaringSyntaxReferences.Any(reference =>
            reference.GetSyntax() is TypeDeclarationSyntax declaration
            && declaration.Modifiers.Any(SyntaxKind.PartialKeyword)
        );

    // `MigrationContext` is generated, so only its name is checked. An `async void` method also
    // returns void, but it can return before it has copied every row, and the old tables would be
    // deleted. Only the implementing half of a partial method says that it's async.
    private static bool IsMigrate(IMethodSymbol method) =>
        method.IsStatic
        && method.ReturnsVoid
        && !(method.PartialImplementationPart ?? method).IsAsync
        && !method.IsGenericMethod
        && method.DeclaredAccessibility is Accessibility.Public or Accessibility.Internal
        && method.Parameters is [{ RefKind: RefKind.None, Type.Name: "MigrationContext" }];
}
