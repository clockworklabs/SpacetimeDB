namespace MyModule.Migrations;

public static partial class Migration_95a00106bdf5bd06
{
    public static void Migrate(MigrationContext ctx)
    {
        foreach (var old in ctx.Dropped.user.Iter())
        {
            ctx.Db.User.Insert(
                new User
                {
                    Id = old.id,
                    Name = old.name,
                    Kind = old.kind switch
                    {
                        Dropped.UserKind.Admin => UserKind.Admin,
                        _ => UserKind.Normal,
                    },
                    Profile = new Profile { Bio = old.email },
                }
            );
        }
        _ = ctx.Dropped.user.Count;
        _ = ctx.Dropped.user.id.Find(1);
        _ = ctx.Dropped.user.name.Filter("Alice");
    }
}
