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

    public MigrationDeclaration(GeneratorAttributeSyntaxContext context, DiagReporter diag)
    {
        var migration = (INamedTypeSymbol)context.TargetSymbol;
        FullName = SymbolToName(migration);
        IsValid = true;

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
        if (dropped is null || !IsStaticPartialClass(dropped))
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
        }
    }

    public static bool IsInDropped(ISymbol symbol)
    {
        for (var type = symbol.ContainingType; type is not null; type = type.ContainingType)
        {
            if (
                type.Name == "Dropped"
                && type.ContainingType?.GetAttributes()
                    .Any(a => a.AttributeClass?.ToString() == typeof(MigrationAttribute).FullName)
                    == true
            )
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
