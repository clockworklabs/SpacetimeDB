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

    /// <summary>Whether the migration and its Dropped class are static partial, so they can be extended.</summary>
    private readonly bool canExtend;

    private readonly Accessibility droppedAccessibility;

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

        var dropped = migration.GetTypeMembers("Dropped").FirstOrDefault();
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
        else
        {
            canExtend = IsStaticPartialClass(migration);
            droppedAccessibility = dropped.DeclaredAccessibility;
        }

        var migrate = migration.GetMembers("Migrate").OfType<IMethodSymbol>().ToArray();
        if (migrate is not [var method] || !IsMigrate(method))
        {
            diag.Report(
                ErrorDescriptor.MigrateSignature,
                (migration, migrate.FirstOrDefault(m => !IsMigrate(m)))
            );
            IsValid = false;
        }
    }

    /// <summary>
    /// Generates <c>MigrationContext</c> and the <c>Dropped.Local</c> class that dropped tables add
    /// their handles to. Nothing is generated if the classes can't be extended, which is reported.
    /// </summary>
    public IEnumerable<Scope.Extensions> ToExtensions()
    {
        if (!canExtend)
        {
            yield break;
        }
        // A public property can't expose an internal Dropped class.
        var droppedVisibility =
            droppedAccessibility == Accessibility.Public ? "public" : "internal";
        var extensions = new Scope.Extensions(scope, FullName);
        extensions.Contents.Append(
            $$"""
            /// <summary>What a migration's <c>Migrate</c> method can access.</summary>
            public sealed class MigrationContext
            {
                /// <summary>The new schema's tables, to copy the old rows into.</summary>
                public global::SpacetimeDB.Local Db { get; } = new();

                /// <summary>The old schema's tables that this migration drops. They're read-only.</summary>
                {{droppedVisibility}} global::{{FullName}}.Dropped.Local Dropped { get; } = new();

                internal MigrationContext() { }
            }

            static partial class Dropped
            {
                /// <summary>Read-only handles for the old schema's tables.</summary>
                public sealed partial class Local
                {
                    internal Local() { }
                }
            }
            """
        );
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
        type.IsStatic
        && type.DeclaringSyntaxReferences.Any(reference =>
            reference.GetSyntax() is TypeDeclarationSyntax declaration
            && declaration.Modifiers.Any(SyntaxKind.PartialKeyword)
        );

    // `MigrationContext` is generated, so only its name is checked.
    private static bool IsMigrate(IMethodSymbol method) =>
        method.IsStatic
        && method.ReturnsVoid
        && !method.IsGenericMethod
        && method.DeclaredAccessibility is Accessibility.Public or Accessibility.Internal
        && method.Parameters is [{ RefKind: RefKind.None, Type.Name: "MigrationContext" }];
}
