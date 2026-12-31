using SpacetimeDB;

// Invalid: the hash isn't 0x followed by 64 hex digits.
[SpacetimeDB.Migration(Hash = "95a00106bdf5bd06")]
public static partial class TestMigrationInvalidHash
{
    internal static partial class Dropped { }

    public static void Migrate(MigrationContext ctx) { }
}

// Invalid: not static.
[SpacetimeDB.Migration(Hash = "0x0000000000000000000000000000000000000000000000000000000000000001")]
public partial class TestMigrationNotStatic
{
    internal static partial class Dropped { }

    public static void Migrate(MigrationContext ctx) { }
}

// Invalid: not partial.
[SpacetimeDB.Migration(Hash = "0x0000000000000000000000000000000000000000000000000000000000000002")]
public static class TestMigrationNotPartial
{
    internal static partial class Dropped { }

    public static void Migrate(MigrationContext ctx) { }
}

// Invalid: no Dropped class.
[SpacetimeDB.Migration(Hash = "0x0000000000000000000000000000000000000000000000000000000000000003")]
public static partial class TestMigrationWithoutDropped
{
    public static void Migrate(MigrationContext ctx) { }
}

// Invalid: Dropped isn't static partial.
[SpacetimeDB.Migration(Hash = "0x0000000000000000000000000000000000000000000000000000000000000004")]
public static partial class TestMigrationDroppedNotStaticPartial
{
    internal class Dropped { }

    public static void Migrate(MigrationContext ctx) { }
}

// Invalid: Dropped is private, which `MigrationContext` can't expose.
[SpacetimeDB.Migration(Hash = "0x000000000000000000000000000000000000000000000000000000000000000a")]
public static partial class TestMigrationDroppedPrivate
{
    static partial class Dropped { }

    public static void Migrate(MigrationContext ctx) { }
}

// Invalid: no Migrate method.
[SpacetimeDB.Migration(Hash = "0x0000000000000000000000000000000000000000000000000000000000000005")]
public static partial class TestMigrationWithoutMigrate
{
    internal static partial class Dropped { }
}

// Invalid: Migrate doesn't return void.
[SpacetimeDB.Migration(Hash = "0x0000000000000000000000000000000000000000000000000000000000000006")]
public static partial class TestMigrationWrongMigrateSignature
{
    internal static partial class Dropped { }

    public static int Migrate(MigrationContext ctx) => 0;
}

// Invalid: two migrations with the same hash.
[SpacetimeDB.Migration(Hash = "0x0000000000000000000000000000000000000000000000000000000000000007")]
public static partial class TestMigrationDuplicateHash1
{
    internal static partial class Dropped { }

    public static void Migrate(MigrationContext ctx) { }
}

[SpacetimeDB.Migration(Hash = "0x0000000000000000000000000000000000000000000000000000000000000007")]
public static partial class TestMigrationDuplicateHash2
{
    internal static partial class Dropped { }

    public static void Migrate(MigrationContext ctx) { }
}

// Invalid: Dropped declares things other than the old schema's tables and types, and a table is
// declared outside Dropped.
[SpacetimeDB.Migration(Hash = "0x0000000000000000000000000000000000000000000000000000000000000008")]
public static partial class TestMigrationDroppedContents
{
    internal static partial class Dropped
    {
        [SpacetimeDB.Table(Accessor = "DroppedScheduled", Scheduled = "DroppedReducer")]
        internal partial struct DroppedScheduled
        {
            [SpacetimeDB.PrimaryKey]
            public ulong Id;
            public SpacetimeDB.ScheduleAt ScheduledAt;
        }

        [SpacetimeDB.Table(Accessor = "DroppedDefault")]
        internal partial struct DroppedDefault
        {
            [SpacetimeDB.Default(1)]
            public int Value;
        }

        [SpacetimeDB.Reducer]
        public static void DroppedReducer(ReducerContext ctx, DroppedScheduled row) { }

        [SpacetimeDB.Procedure]
        public static void DroppedProcedure(ProcedureContext ctx) { }

        [SpacetimeDB.View(Accessor = "DroppedView", Public = true)]
        public static DroppedDefault? DroppedView(ViewContext ctx) => null;

        [SpacetimeDB.HttpHandler]
        public static SpacetimeDB.HttpResponse DroppedHttpHandler(
            HandlerContext ctx,
            SpacetimeDB.HttpRequest request
        ) => throw new NotImplementedException();

        [SpacetimeDB.HttpRouter]
        public static SpacetimeDB.Router DroppedHttpRouter() => SpacetimeDB.Router.New();

#pragma warning disable STDB_UNSTABLE
        [SpacetimeDB.ClientVisibilityFilter]
        public static readonly SpacetimeDB.Filter DroppedFilter = new SpacetimeDB.Filter.Sql(
            "SELECT * FROM DroppedDefault"
        );
#pragma warning restore STDB_UNSTABLE
    }

    // A table outside Dropped would be a table of the new schema.
    [SpacetimeDB.Table(Accessor = "TableOutsideDropped")]
    internal partial struct TableOutsideDropped
    {
        public int Value;
    }

    public static void Migrate(MigrationContext ctx) { }
}

[SpacetimeDB.Type]
public enum TestMigrationNewKind
{
    A,
    B,
}

// Invalid: a dropped table uses a type declared outside Dropped, so it reads old rows as the new type.
[SpacetimeDB.Migration(Hash = "0x0000000000000000000000000000000000000000000000000000000000000009")]
public static partial class TestMigrationDroppedTypeOutside
{
    internal static partial class Dropped
    {
        [SpacetimeDB.Table(Accessor = "DroppedTypeOutside")]
        internal partial struct DroppedTypeOutside
        {
            public TestMigrationNewKind Kind;
            public System.Collections.Generic.List<TestMigrationNewKind> Kinds;
        }
    }

    public static void Migrate(MigrationContext ctx) { }
}

// Invalid: Migrate is async, so it could return before it has copied every row.
[SpacetimeDB.Migration(Hash = "0x000000000000000000000000000000000000000000000000000000000000000b")]
public static partial class TestMigrationAsyncMigrate
{
    internal static partial class Dropped { }

    public static async void Migrate(MigrationContext ctx) =>
        await System.Threading.Tasks.Task.Yield();
}

// Invalid: Migrate is async, which only the implementing half of a partial method says.
[SpacetimeDB.Migration(Hash = "0x000000000000000000000000000000000000000000000000000000000000000c")]
public static partial class TestMigrationAsyncPartialMigrate
{
    internal static partial class Dropped { }

    public static partial void Migrate(MigrationContext ctx);

    public static async partial void Migrate(MigrationContext ctx) =>
        await System.Threading.Tasks.Task.Yield();
}

// Invalid: a build without DEBUG would skip Migrate, and the dropped tables would be deleted.
[SpacetimeDB.Migration(Hash = "0x000000000000000000000000000000000000000000000000000000000000000d")]
public static partial class TestMigrationConditionalMigrate
{
    internal static partial class Dropped { }

    [System.Diagnostics.Conditional("DEBUG")]
    public static void Migrate(MigrationContext ctx) { }
}
