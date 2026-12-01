---
title: Manual Migrations
slug: /databases/manual-migrations
---

import Tabs from '@theme/Tabs';
import TabItem from '@theme/TabItem';

Some schema changes can't be made by [automatic migration](./00200-automatic-migrations.md), such as changing a column's type, adding a column without a default value, or removing a table that still has rows. A manual migration lets you publish them anyway: you write the code that copies the existing rows into the new schema, and SpacetimeDB runs it as part of the publish.

## How a manual migration runs

A migration is tied to the schema of the database it migrates from, identified by that schema's hash. When you publish a module to a database whose schema has that hash:

1. Every table that the new schema removes or changes incompatibly is moved aside, under `dropped`, with its rows.
2. The new versions of the changed tables are created empty.
3. Your migration runs. It can read the old tables and write to the new ones.
4. The old tables are deleted once it returns.

All of this happens in the same transaction as the rest of the publish. If your migration fails, the publish is aborted and the database is unchanged. Anything your migration doesn't copy is lost once it returns.

Changes that automatic migration can make on its own, like adding a table, still happen automatically alongside the manual migration.

## Writing a migration

As an example, take the `Character` table from [Incremental Migrations](./00300-incremental-migrations.md), and add a column for the character's alliance at the end, with no default value. Automatic migration can't do this, because it doesn't know what alliance the existing characters should have:

<Tabs groupId="syntax" queryString>
<TabItem value="csharp" label="C#">

```csharp
[Table(Accessor = "Character", Public = true)]
public partial struct Character
{
    [PrimaryKey]
    public Identity PlayerId;
    [Unique]
    public string Nickname;
    public uint Level;
    public Class Class;
    public Alliance Alliance;
}

[SpacetimeDB.Type]
public enum Alliance
{
    Good,
    Neutral,
    Evil,
}
```

</TabItem>
</Tabs>

### Generate the migration

Run `spacetime migrate generate` with the database you're going to publish to. It builds your module, compares its schema with the one the database is running, and generates a migration that declares the tables the new schema drops:

```bash
spacetime migrate generate my-database
```

<Tabs groupId="syntax" queryString>
<TabItem value="csharp" label="C#">

The migration is a folder, `Migrations/<the first 16 hex digits of the hash>/`, holding two halves of one `partial` class. You don't need to add them to your project: SDK-style projects compile every `.cs` file in their folder.

- **`Dropped.g.cs`** declares the old schema of the dropped tables, and of the types they use, inside a `Dropped` class. It's generated, so don't edit it: `spacetime migrate generate` rewrites it every time it runs.
- **`Migrate.cs`** holds the `Migrate` method that you fill in. `spacetime migrate generate` only writes it if it doesn't exist yet.

For the change above, `Dropped.g.cs` declares the old `Character` table:

```csharp
namespace MyModule.Migrations;

[SpacetimeDB.Migration(Hash = "0x95a00106bdf5bd06c1e2d3f4a5b6c7d8e9f0a1b2c3d4e5f60718293a4b5c6d7e")]
public static partial class Migration_95a00106bdf5bd06
{
    internal static partial class Dropped
    {
        [SpacetimeDB.Table(Accessor = "Character", Name = "character", Public = true)]
        internal partial struct Character
        {
            [SpacetimeDB.PrimaryKey]
            public SpacetimeDB.Identity PlayerId;

            [SpacetimeDB.Unique]
            public string Nickname;

            public uint Level;

            public Class Class;
        }

        [SpacetimeDB.Type]
        internal enum Class
        {
            Fighter,
            Caster,
            Medic,
        }
    }
}
```

The old types, like `Dropped.Class`, are separate from your module's types of the same name, so old rows are read in their old shape.

`Migrate.cs` starts out refusing to drop any rows, so that publishing it unchanged can't lose data:

```csharp
namespace MyModule.Migrations;

public static partial class Migration_95a00106bdf5bd06
{
    public static void Migrate(MigrationContext ctx)
    {
        // TODO: Copy the rows of each dropped table into the new tables.
        // ...
        if (ctx.Dropped.Character.Count != 0)
        {
            throw new System.InvalidOperationException("rows of the old `Character` table have not been migrated");
        }
    }
}
```

**The migration's namespace.** Both files declare the same namespace. `spacetime migrate generate` uses the first of these that applies:

1. **`--namespace`**, for example:

   ```bash
   spacetime migrate generate my-database --namespace MyGame.Server.Migrations
   ```

2. **`migrations-namespace`** on the database's entry in [`spacetime.json`](../../../00300-resources/00100-cli-reference/00300-spacetime-json.md), so you don't have to pass it every time:

   ```json
   {
     "database": "my-database",
     "module-path": "./spacetimedb",
     "migrations-namespace": "MyGame.Server.Migrations"
   }
   ```

3. **Your project's root namespace, followed by `.Migrations`**: `MyModule.Migrations` for a project whose root namespace is `MyModule`. The root namespace is the project's `RootNamespace` property, which defaults to the project's name.
4. **`Migrations`**, if the root namespace isn't a valid C# namespace, as with a project named `my-module`.

A namespace you choose with `--namespace` or `migrations-namespace` must be a valid C# namespace, or the command fails.

</TabItem>
</Tabs>

### Fill in the migration

Replace the checks with code that copies each old row into the new table, filling in what the new schema adds. Here, every existing character starts out neutral:

<Tabs groupId="syntax" queryString>
<TabItem value="csharp" label="C#">

```csharp
namespace MyModule.Migrations;

public static partial class Migration_95a00106bdf5bd06
{
    public static void Migrate(MigrationContext ctx)
    {
        foreach (var old in ctx.Dropped.Character.Iter())
        {
            ctx.Db.Character.Insert(new Character
            {
                PlayerId = old.PlayerId,
                Nickname = old.Nickname,
                Level = old.Level,
                // `Dropped.Class` is the old schema's own type, with the same variants.
                Class = (Class)old.Class,
                Alliance = Alliance.Neutral,
            });
        }
    }
}
```

`ctx.Db` is your module's database, with the new tables. `ctx.Dropped` has a read-only handle for each old table: `Count`, `Iter()`, and lookups through its unique columns and indexes, such as `ctx.Dropped.Character.PlayerId.Find(id)`. Throwing an exception aborts the publish.

</TabItem>
</Tabs>

### Publish

Publish the module as usual:

```bash
spacetime publish my-database
```

If the publish fails, fix the migration and publish again: the database is unchanged until a migration succeeds. Once it has, the migration's code can be deleted, since no database has the old schema anymore. Keep it while other databases, such as a production one, still have to be migrated.

## Regenerating a migration

If you change your module again before publishing, run `spacetime migrate generate` again. The migration is still identified by the database's schema, so it's the same migration, but the tables it drops may have changed.

<Tabs groupId="syntax" queryString>
<TabItem value="csharp" label="C#">

`Dropped.g.cs` is rewritten and `Migrate.cs` is kept. The command lists the tables the migration now drops that it didn't before, whose rows `Migrate` has to copy or they're lost, and the ones it no longer drops, which `Migrate` can't use anymore.

</TabItem>
</Tabs>

## Limitations

- **Sequences.** A changed table's sequences continue only if the new table has a sequence of the same name. `spacetime migrate generate` warns about sequences that would start over, since copied rows may already use the values they generate.
- **Submodules.** A migration only covers tables in the root module.
