namespace Migrations;

public static partial class Migration_ffffffffffffffff
{
    public static void Migrate(MigrationContext ctx)
    {
        foreach (var abc in ctx.Dropped.abc.Iter())
        {
            _ = abc.x;
        }
    }
}
