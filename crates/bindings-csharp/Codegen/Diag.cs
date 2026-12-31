namespace SpacetimeDB.Codegen;

using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp.Syntax;

internal static class ErrorDescriptor
{
    private static readonly ErrorDescriptorGroup group = new("STDB", "SpacetimeDB");

    public static readonly ErrorDescriptor<MethodDeclarationSyntax> ReducerReturnType =
        new(
            group,
            "[SpacetimeDB.Reducer] methods must return void",
            method =>
                $"Reducer method {method.Identifier} returns {method.ReturnType} instead of void.",
            method => method.ReturnType
        );

    public static readonly ErrorDescriptor<IFieldSymbol> AutoIncNotInteger =
        new(
            group,
            "AutoInc fields must be of integer type",
            field =>
                $"Field {field.Name} is marked as AutoInc but it has a non-integer type {field.Type}.",
            field => field
        );

    public static readonly ErrorDescriptor<IFieldSymbol> UniqueNotEquatable =
        new(
            group,
            "Unique fields must be equatable",
            field =>
                $"Field {field.Name} is marked as Unique but it has a type {field.Type} which is not an equatable primitive.",
            field => field
        );

    public static readonly ErrorDescriptor<AttributeData> EmptyIndexColumns =
        new(
            group,
            "Index attribute must specify Columns",
            _ => $"Index attribute doesn't specify columns.",
            attr => attr
        );

    public static readonly ErrorDescriptor<TypeDeclarationSyntax> InvalidTableVisibility =
        new(
            group,
            "Table row visibility must be public or internal",
            table => $"Table {table.Identifier} and its parent types must be public or internal.",
            table => table.Identifier
        );

    public static readonly ErrorDescriptor<TypeDeclarationSyntax> TableTaggedEnum =
        new(
            group,
            "Tables cannot be tagged enums",
            table => $"Table {table.Identifier} is a tagged enum, which is not allowed.",
            table => table.BaseList!
        );

    public static readonly ErrorDescriptor<(
        string kind,
        string exportName,
        IEnumerable<string> fullNames
    )> DuplicateExport =
        new(
            group,
            "Duplicate exports",
            ctx =>
                $"{ctx.kind} with the same export name {ctx.exportName} is registered in multiple places: {string.Join(", ", ctx.fullNames)}",
            ctx => Location.None
        );

    public static readonly ErrorDescriptor<MethodDeclarationSyntax> ReducerContextParam =
        new(
            group,
            "Reducers must have a first argument of type ReducerContext",
            method =>
                $"Reducer method {method.Identifier} does not have a ReducerContext parameter.",
            method => method.ParameterList
        );

    public static readonly ErrorDescriptor<MethodDeclarationSyntax> ProcedureContextParam =
        new(
            group,
            "Procedures must have a first argument of type ProcedureContext",
            method =>
                $"Procedure method {method.Identifier} does not have a ProcedureContext parameter.",
            method => method.ParameterList
        );

    public static readonly ErrorDescriptor<(
        MethodDeclarationSyntax method,
        string prefix
    )> ReducerReservedPrefix =
        new(
            group,
            "Reducer method has a reserved name prefix",
            ctx =>
                $"Reducer method {ctx.method.Identifier} starts with '{ctx.prefix}', which is a reserved prefix.",
            ctx => ctx.method.Identifier
        );

    public static readonly ErrorDescriptor<(
        MethodDeclarationSyntax method,
        string prefix
    )> ProcedureReservedPrefix =
        new(
            group,
            "Procedure method has a reserved name prefix",
            ctx =>
                $"Procedure method {ctx.method.Identifier} starts with '{ctx.prefix}', which is a reserved prefix.",
            ctx => ctx.method.Identifier
        );

    public static readonly UnusedErrorDescriptor IncompatibleTableSchedule = new(group);

    public static readonly ErrorDescriptor<(
        ReducerKind kind,
        IEnumerable<string> fullNames
    )> DuplicateSpecialReducer =
        new(
            group,
            "Multiple reducers of the same kind",
            ctx =>
                $"Several reducers are assigned to the same lifecycle kind {ctx.kind}: {string.Join(", ", ctx.fullNames)}",
            ctx => Location.None
        );

    public static readonly ErrorDescriptor<(
        AttributeData attr,
        string message
    )> InvalidScheduledDeclaration =
        new(group, "Invalid scheduled table declaration", ctx => $"{ctx.message}", ctx => ctx.attr);

    public static readonly ErrorDescriptor<AttributeData> UnexpectedIndexColumns =
        new(
            group,
            "Index attribute on a field must not specify Columns",
            _ =>
                $"Index attribute on a field applies directly to that field, so it doesn't accept the Columns parameter.",
            attr => attr
        );

    public static readonly ErrorDescriptor<(
        AttributeData attr,
        string columnName,
        string typeName
    )> UnknownColumn =
        new(
            group,
            "Unknown column",
            ctx => $"Could not find the specified column {ctx.columnName} in {ctx.typeName}.",
            ctx => ctx.attr
        );

    public static readonly ErrorDescriptor<IFieldSymbol> ClientVisibilityNotFilter =
        new(
            group,
            "ClientVisibilityFilters must be Filters",
            field =>
                $"Field {field.Name} is marked as ClientVisibilityFilter but it has type {field.Type} which is not SpacetimeDB.Filter",
            field => field
        );

    public static readonly ErrorDescriptor<IFieldSymbol> ClientVisibilityNotPublicStaticReadonly =
        new(
            group,
            "ClientVisibilityFilters must be public static readonly",
            field =>
                $"Field {field.Name} is marked as [ClientVisibilityFilter] but it is not public static readonly",
            field => field
        );

    public static readonly ErrorDescriptor<IFieldSymbol> IncompatibleDefaultAttributesCombination =
        new(
            group,
            "Invalid Combination: AutoInc, Unique or PrimaryKey cannot have a Default value",
            field =>
                $"Field {field.Name} contains a default value and has a AutoInc, Unique or PrimaryKey attributes, which is not allowed.",
            field => field
        );

    public static readonly ErrorDescriptor<IFieldSymbol> InvalidDefaultValueType =
        new(
            group,
            "Invalid Default Value Type",
            field => $"Default value for field {field.Name} cannot be converted to provided type",
            field => field
        );

    public static readonly ErrorDescriptor<IFieldSymbol> InvalidDefaultValueFormat =
        new(
            group,
            "Invalid Default Value Format",
            field => $"Default value for field {field.Name} has invalid format for provided type ",
            field => field
        );
    public static readonly ErrorDescriptor<MethodDeclarationSyntax> ViewContextParam =
        new(
            group,
            "Views must start with ViewContext or AnonymousViewContext",
            method =>
                $"View method {method.Identifier} must have a first parameter of type ViewContext or AnonymousViewContext.",
            method => method.ParameterList
        );

    public static readonly ErrorDescriptor<MethodDeclarationSyntax> ViewMustHaveName =
        new(
            group,
            "Views must have an explicit name.",
            method => $"View '{method.Identifier}' must have an explicit name.",
            method => method
        );
    public static readonly ErrorDescriptor<MethodDeclarationSyntax> ViewInvalidReturn =
        new(
            group,
            "Views must return T?, List<T>, IQuery<T>, or IEnumerable<T>",
            method =>
                $"View '{method.Identifier}' must return T?, List<T>, IQuery<T>, or IEnumerable<T>.",
            method => method.ReturnType
        );

    // TODO: Remove once Views support Private: Views must be Public currently
    public static readonly ErrorDescriptor<MethodDeclarationSyntax> ViewMustBePublic =
        new(
            group,
            "Views must be public",
            method =>
                $"View '{method.Identifier}' must have Public = true. Views are always public in SpacetimeDB.",
            method => method
        );

    public static readonly UnusedErrorDescriptor ViewArgsUnsupported = new(group);

    public static readonly ErrorDescriptor<IFieldSymbol> SettingsMustBeConstCaseConversionPolicy =
        new(
            group,
            "[SpacetimeDB.Settings] field must be a const CaseConversionPolicy",
            field =>
                $"Settings field {field.Name} must be declared as 'public const SpacetimeDB.CaseConversionPolicy ...'.",
            field => field
        );

    public static readonly ErrorDescriptor<IEnumerable<string>> DuplicateSettings =
        new(
            group,
            "Multiple [SpacetimeDB.Settings] declarations",
            fullNames =>
                $"[SpacetimeDB.Settings] is declared multiple times: {string.Join(", ", fullNames)}",
            _ => Location.None
        );

    public static readonly ErrorDescriptor<AttributeData> TableLevelIndexMissingAccessor =
        new(
            group,
            "Table-level index attributes must specify Accessor",
            _ =>
                $"Index attribute on a table declaration must specify Accessor. Field-level index attributes may omit Accessor and default to the field name.",
            attr => attr
        );

    public static readonly ErrorDescriptor<MethodDeclarationSyntax> HttpHandlerContextParam =
        new(
            group,
            "HTTP handlers must have a first argument of type HandlerContext",
            method =>
                $"HTTP handler method {method.Identifier} does not have a HandlerContext parameter.",
            method => method.ParameterList
        );

    public static readonly ErrorDescriptor<MethodDeclarationSyntax> HttpHandlerRequestParam =
        new(
            group,
            "HTTP handlers must have a second argument of type HttpRequest",
            method =>
                $"HTTP handler method {method.Identifier} does not have an HttpRequest parameter.",
            method => method.ParameterList
        );

    public static readonly ErrorDescriptor<MethodDeclarationSyntax> HttpHandlerReturnType =
        new(
            group,
            "HTTP handlers must return HttpResponse",
            method =>
                $"HTTP handler method {method.Identifier} returns {method.ReturnType} instead of HttpResponse.",
            method => method.ReturnType
        );

    public static readonly ErrorDescriptor<MethodDeclarationSyntax> HttpRouterSignature =
        new(
            group,
            "HTTP routers must be static parameterless methods returning Router",
            method =>
                $"HTTP router method {method.Identifier} must be static, parameterless, and return Router.",
            method => method
        );

    public static readonly ErrorDescriptor<(
        MethodDeclarationSyntax method,
        string prefix
    )> HttpHandlerReservedPrefix =
        new(
            group,
            "HTTP handler method has a reserved name prefix",
            ctx =>
                $"HTTP handler method {ctx.method.Identifier} starts with '{ctx.prefix}', which is a reserved prefix.",
            ctx => ctx.method.Identifier
        );

    public static readonly ErrorDescriptor<IEnumerable<string>> DuplicateHttpRouters =
        new(
            group,
            "Multiple [SpacetimeDB.HttpRouter] declarations",
            fullNames =>
                $"[SpacetimeDB.HttpRouter] is declared multiple times: {string.Join(", ", fullNames)}",
            _ => Location.None
        );

    public static readonly ErrorDescriptor<MethodDeclarationSyntax> HttpHandlerSignature =
        new(
            group,
            "HTTP handlers must be non-generic methods with exactly two parameters",
            method =>
                $"HTTP handler method {method.Identifier} must be non-generic and take exactly two parameters.",
            method => method.ParameterList
        );

    public static readonly ErrorDescriptor<(
        MethodDeclarationSyntax method,
        SyntaxNode primaryKeySyntax,
        string primaryKey,
        string rowType
    )> ViewPrimaryKeyColumnNotFound =
        new(
            group,
            "View primary key column not found",
            ctx =>
                $"View '{ctx.method.Identifier}' declares primary key '{ctx.primaryKey}', but row type '{ctx.rowType}' does not have a field with that source name.",
            ctx => ctx.primaryKeySyntax
        );

    public static readonly ErrorDescriptor<(
        MethodDeclarationSyntax method,
        SyntaxNode primaryKeySyntax,
        string primaryKey,
        string type
    )> ViewPrimaryKeyNotFilterable =
        new(
            group,
            "View primary key column type is not supported",
            ctx =>
                $"View '{ctx.method.Identifier}' declares primary key '{ctx.primaryKey}', but its type '{ctx.type}' is not supported for view primary keys.",
            ctx => ctx.primaryKeySyntax
        );

    public static readonly ErrorDescriptor<(
        ISymbol symbol,
        string message
    )> InvalidEnvironmentDeclaration =
        new(group, "Invalid environment declaration", ctx => $"{ctx.message}", ctx => ctx.symbol);

    public static readonly ErrorDescriptor<(
        AttributeData attribute,
        string message
    )> InvalidNamespace =
        new(group, "Invalid namespace mount", ctx => $"{ctx.message}", ctx => ctx.attribute);

    public static readonly ErrorDescriptor<(
        string accessor,
        string first,
        string second
    )> NamespaceAccessorCollision =
        new(
            group,
            "Conflicting module accessors",
            ctx =>
                $"Accessor '{ctx.accessor}' is contributed by both '{ctx.first}' and '{ctx.second}'. Mount the conflicting dependency with a distinct accessor.",
            _ => Location.None
        );

    public static readonly ErrorDescriptor<string> InvalidNamespaceComposition =
        new(group, "Invalid namespace composition", message => $"{message}", _ => Location.None);

    public static readonly ErrorDescriptor<(
        string assembly,
        string name,
        string declarations
    )> MountedRootOnlyDeclarations =
        new(
            group,
            "Root-only declarations in mounted dependency",
            ctx =>
                $"Dependency '{ctx.assembly}' mounted in namespace '{ctx.name}' declares {ctx.declarations}. These declarations are only supported in the root scope. Move them to the root or register the dependency in the root's public scope. A public contribution inside a named submodule remains in that submodule's scope. Root-defined RLS may target namespace-qualified tables.",
            _ => Location.None
        );

    public static readonly ErrorDescriptor<(
        Location location,
        string scope,
        string name,
        string first,
        string second
    )> GeneratedNameCollision =
        new(
            group,
            "Conflicting generated C# names",
            ctx =>
                $"Generated C# name '{ctx.scope}.{ctx.name}' is used by both {ctx.first} and {ctx.second}. Choose distinct accessors or member names.",
            ctx => ctx.location
        );

    public static readonly ErrorDescriptor<(
        string scope,
        string owner,
        string policy,
        string dependency,
        string dependencyPolicy
    )> ConflictingCaseConversionPolicies =
        new(
            group,
            "Conflicting case conversion policies",
            ctx =>
                $"Assembly '{ctx.owner}' uses case conversion policy '{ctx.policy}' in scope '{ctx.scope}', but dependency '{ctx.dependency}' declares '{ctx.dependencyPolicy}' in the same scope. Use the same policy, remove the dependency's setting to inherit the containing scope's policy, or mount the dependency in a distinct namespace.",
            _ => Location.None
        );

    public static readonly ErrorDescriptor<string> AmbiguousTestModule =
        new(
            group,
            "Ambiguous test module root",
            roots =>
                $"The test project references multiple independent SpacetimeDB module roots: {roots}. Use a separate test project for each root module.",
            _ => Location.None
        );

    public static readonly ErrorDescriptor<(
        AttributeData attr,
        string message
    )> InvalidOutboxDeclaration =
        new(group, "Invalid outbox table declaration", ctx => $"{ctx.message}", ctx => ctx.attr);

    public static readonly ErrorDescriptor<(
        IFieldSymbol field,
        string attribute
    )> OutboxAttributeWithoutOutbox =
        new(
            group,
            "Outbox column attribute on a table that isn't an outbox",
            ctx =>
                $"Field {ctx.field.Name} is marked [{ctx.attribute}], but none of the tables it applies to is an outbox table.",
            ctx => ctx.field
        );

    public static readonly ErrorDescriptor<(
        MethodDeclarationSyntax method,
        string message
    )> InvalidOnResult =
        new(
            group,
            "Invalid [OnResult] reducer",
            ctx => $"{ctx.method.Identifier}: {ctx.message}",
            ctx => ctx.method.Identifier
        );

    public static readonly ErrorDescriptor<string> UnresolvedOnResult =
        new(group, "Unresolved [OnResult] reducer", message => $"{message}", _ => Location.None);

    public static readonly ErrorDescriptor<(
        string assembly,
        string tables
    )> DependencyOutboxTables =
        new(
            group,
            "Outbox tables in dependency",
            ctx =>
                $"Dependency '{ctx.assembly}' declares outbox tables ({ctx.tables}). Outbox tables are only supported in the root assembly.",
            _ => Location.None
        );

    public static readonly ErrorDescriptor<(
        AttributeData attr,
        string message
    )> InvalidDirectIndex =
        new(group, "Invalid direct index declaration", ctx => $"{ctx.message}", ctx => ctx.attr);

    public static readonly ErrorDescriptor<(AttributeData attr, string hash)> InvalidMigrationHash =
        new(
            group,
            "Invalid migration hash",
            ctx =>
                $"Migration hash \"{ctx.hash}\" must be 0x followed by the 64 hex digits of the old schema's hash.",
            ctx => ctx.attr
        );

    public static readonly ErrorDescriptor<INamedTypeSymbol> MigrationNotStaticPartial =
        new(
            group,
            "Migrations must be static partial classes",
            migration => $"Migration {migration.Name} must be a static partial class.",
            migration => migration
        );

    public static readonly ErrorDescriptor<(
        INamedTypeSymbol migration,
        INamedTypeSymbol? dropped
    )> MigrationDroppedNotStaticPartial =
        new(
            group,
            "Migrations must declare an internal or public static partial Dropped class",
            ctx =>
                $"Migration {ctx.migration.Name} must declare the tables it reads in a nested internal or public static partial class Dropped.",
            ctx => (ISymbol?)ctx.dropped ?? ctx.migration
        );

    public static readonly ErrorDescriptor<(
        INamedTypeSymbol migration,
        IMethodSymbol? migrate
    )> MigrateSignature =
        new(
            group,
            "Migrations must declare one non-async static void Migrate(MigrationContext ctx) method",
            ctx =>
                $"Migration {ctx.migration.Name} must declare exactly one public or internal, non-async static void Migrate(MigrationContext ctx) method.",
            ctx => (ISymbol?)ctx.migrate ?? ctx.migration
        );

    public static readonly ErrorDescriptor<(ISymbol symbol, string kind)> DeclaredInDropped =
        new(
            group,
            "A migration's Dropped class only declares tables and types",
            ctx =>
                $"{ctx.kind} {ctx.symbol.Name} can't be declared inside a migration's Dropped class, which only declares the old schema's tables and types.",
            ctx => ctx.symbol
        );

    public static readonly ErrorDescriptor<(
        AttributeData attr,
        string table
    )> DroppedTableScheduled =
        new(
            group,
            "Dropped tables can't be scheduled",
            ctx =>
                $"Dropped table {ctx.table} can't be scheduled. A migration only reads the old schema's tables.",
            ctx => ctx.attr
        );

    public static readonly ErrorDescriptor<IFieldSymbol> DroppedColumnDefault =
        new(
            group,
            "Dropped table columns can't have default values",
            field =>
                $"Field {field.Name} of a dropped table has a default value. Default values only apply to inserts, and dropped tables are read-only.",
            field => field
        );

    public static readonly ErrorDescriptor<(
        IFieldSymbol field,
        ITypeSymbol type
    )> DroppedColumnTypeOutsideDropped =
        new(
            group,
            "Dropped table columns can only use types declared inside Dropped",
            ctx =>
                $"Field {ctx.field.Name} of a dropped table uses {ctx.type.Name}, which is declared outside the migration's Dropped class. Old rows would be read as the new schema's type. Declare the old schema's version of {ctx.type.Name} inside Dropped.",
            ctx => ctx.field
        );

    public static readonly ErrorDescriptor<(
        INamedTypeSymbol table,
        INamedTypeSymbol migration
    )> TableInMigrationOutsideDropped =
        new(
            group,
            "Tables in a migration must be declared inside its Dropped class",
            ctx =>
                $"Table {ctx.table.Name} is declared in migration {ctx.migration.Name} but outside its Dropped class, so it would be a table of the new schema. Declare the old schema's tables inside Dropped, and the new schema's outside the migration.",
            ctx => ctx.table
        );

    public static readonly ErrorDescriptor<AttributeData> ConditionalMigrate =
        new(
            group,
            "Migrate can't be conditional",
            attr =>
                $"Migrate can't be marked [Conditional]. A build without its symbol would skip Migrate, and the dropped tables would be deleted without their rows being copied.",
            attr => attr
        );
}
