---
title: Manual Migrations
slug: /databases/manual-migrations
---

import Tabs from '@theme/Tabs';
import TabItem from '@theme/TabItem';

A manual migration lets a module make schema changes that [automatic migration](./00200-automatic-migrations.md) forbids, such as removing a non-empty table, changing the type of a column, adding a column without a default value, or adding a unique constraint. You write the code that copies the rows worth keeping from the old version of each affected table into the new one, and SpacetimeDB runs it when the module is published, in the same transaction as the rest of the update.

The `spacetime migrate generate` command writes the code for a manual migration: it compares the schema of a running database to the schema of the module that will replace it, and generates code that declares the old tables, along with a migration function for you to fill in.

:::note
Manual migrations are currently supported only for Rust and C# modules.
:::

## How a manual migration works

A manual migration defines a transformation from a specific database schema, which it names by its hash. When a module is published to a database, SpacetimeDB looks for a migration whose hash matches the database's current schema. If it finds one:

1. Every table that the new schema removes, or changes in a way automatic migration can't handle, is moved out of the way, with its rows. The migration sees these old tables as its dropped tables.
2. The new versions of the changed tables are created empty, along with their indexes, constraints and sequences. Tables that changed compatibly are migrated automatically, as usual.
3. The migration function runs. It reads the old tables and writes to the new ones.
4. The old tables are deleted after the function returns.

If the migration function fails, the publish is aborted, and the database keeps its old module and its old data. The error message is shown to the person publishing.

Rows that the migration function doesn't copy are lost once it returns.

If no migration matches the database's schema, SpacetimeDB attempts an automatic migration instead. A migration therefore does nothing once the database has moved past the schema it was written for.

## Writing a migration

Suppose a module has a `person` table whose `age` column is a `u8`:

<Tabs groupId="syntax" queryString>
<TabItem value="csharp" label="C#">

```csharp
[Table(Public = true)]
public partial struct Person
{
    [PrimaryKey, AutoInc]
    public ulong Id;
    public string Name;
    public byte Age;
}
```

</TabItem>
<TabItem value="rust" label="Rust">

```rust
#[spacetimedb::table(accessor = person, public)]
pub struct Person {
    #[primary_key]
    #[auto_inc]
    id: u64,
    name: String,
    age: u8,
}
```

</TabItem>
</Tabs>

and the new version of the module widens `age` to a `u32` and adds a `nickname` column with no default value. Neither change is allowed by automatic migration.

### Generate the migration

Change the module's schema first, then run `spacetime migrate generate` with the database you're going to publish to:

```bash
spacetime migrate generate {database}
```

where _database_ is the name or identity of the database to migrate. For example:

```bash
spacetime migrate generate my-game --server maincloud
```

The command builds the module and reads its schema, downloads the schema of the database, prints the tables the migration will see as dropped, and writes the migration.

By default, the command builds the module at the path that `spacetime publish` would use, or the `module-path` configured for the database in `spacetime.json`. Use `--module-path` to build a different module, or `--bin-path` to read the schema from a module that is already built. See the [CLI reference](../../../00300-resources/00100-cli-reference/00100-cli-reference.md#spacetime-migrate-generate) for all options.

<Tabs groupId="syntax" queryString>
<TabItem value="csharp" label="C#">

The migration is a folder, `Migrations/<the first 16 hex digits of the hash>/`, holding two halves of one `partial` class. Pass `--out {folder}` to write it somewhere else. You don't need to add the files to your project: SDK-style projects compile every `.cs` file in their folder.

- **`Dropped.g.cs`** declares the old schema of the dropped tables, and of the types they use, inside a `Dropped` class. It's generated, so don't edit it: `spacetime migrate generate` rewrites it every time it runs.
- **`Migrate.cs`** holds the `Migrate` method that you fill in. `spacetime migrate generate` only writes it if it doesn't exist yet.

For the change above, `Dropped.g.cs` declares the old `Person` table:

```csharp
namespace MyModule.Migrations;

[SpacetimeDB.Migration(Hash = "0x5c1b3f0a9e2d4c81a7f06b2e93d4c15e8b7a0f2c6d91e3b4a5f8c07d2e6b19a3")]
public static partial class Migration_5c1b3f0a9e2d4c81
{
    internal static partial class Dropped
    {
        [SpacetimeDB.Table(Accessor = "Person", Name = "person", Public = true)]
        internal partial struct Person
        {
            [SpacetimeDB.PrimaryKey]
            [SpacetimeDB.AutoInc]
            public ulong Id;

            public string Name;

            public byte Age;
        }
    }
}
```

The old tables and their columns keep the accessors your module gave them, so the old `Person` table is still `Person`, with columns `Id`, `Name` and `Age`. When a table's accessor differs from its canonical name, the name the database knows it by, `Name` records the canonical name. The types they use are declared inside `Dropped` too, separate from your module's types of the same name, so old rows are read in their old shape.

`Migrate.cs` starts out refusing to drop any rows, so that publishing it unchanged can't lose data:

```csharp
namespace MyModule.Migrations;

public static partial class Migration_5c1b3f0a9e2d4c81
{
    /// <summary>
    /// Copies the rows the new schema should keep out of the tables in <c>ctx.Dropped</c>.
    /// Anything not copied is lost once this returns.
    /// </summary>
    public static void Migrate(MigrationContext ctx)
    {
        // TODO: Copy the rows of each dropped table into the new tables.
        // For example:
        //
        //     foreach (var row in ctx.Dropped.Person.Iter())
        //     {
        //         ctx.Db.<new table>.Insert(new <new row type> { … });
        //     }
        //
        // Until then, refuse to delete any rows.
        if (ctx.Dropped.Person.Count != 0)
        {
            throw new System.InvalidOperationException("rows of the old `Person` table have not been migrated");
        }
    }
}
```

**The migration's namespace.** Both files declare the same namespace. `spacetime migrate generate` uses the first of these that applies:

1. **`--namespace`**, for example:

   ```bash
   spacetime migrate generate my-game --namespace MyGame.Server.Migrations
   ```

2. **`migrations-namespace`** on the database's entry in [`spacetime.json`](../../../00300-resources/00100-cli-reference/00300-spacetime-json.md), so you don't have to pass it every time:

   ```json
   {
     "database": "my-game",
     "module-path": "./spacetimedb",
     "migrations-namespace": "MyGame.Server.Migrations"
   }
   ```

3. **Your project's root namespace, followed by `.Migrations`**: `MyModule.Migrations` for a project whose root namespace is `MyModule`. The root namespace is the project's `RootNamespace` property, which defaults to the project's name.
4. **`Migrations`**, if the root namespace isn't a valid C# namespace, as with a project named `my-module`.

A namespace you choose with `--namespace` or `migrations-namespace` must be a valid C# namespace, or the command fails.

</TabItem>
<TabItem value="rust" label="Rust">

The command asks where to write the migration. By default, this is `src/migration/migration_{hash}.rs` in the module, where _hash_ is the start of the hash of the database's schema. The migration is written as two files:

| File | Contents |
| --- | --- |
| `src/migration/migration_{hash}.rs` | The declarations of the old tables. This file is generated, and you don't edit it. |
| `src/migration/migration_{hash}/migrate.rs` | The `migrate` function, which you fill in. |
| `src/migration/mod.rs` | A `mod migration_{hash};` line for each migration. The command creates this file and adds the line. If the module has a `src/migration.rs`, the line goes there instead. |

To write the files without being asked, pass `--out {path}` with the path of the first. The second goes in `migrate.rs`, in the directory named after it. Outside `src/migration`, the command doesn't declare the migration's module for you.

For the change above, the command writes `src/migration/migration_5c1b3f0a9e2d4c81.rs`:

```rust
mod migrate;

#[spacetimedb::migration(
    function = migrate::migrate,
    hash = 0x5c1b3f0a9e2d4c81a7f06b2e93d4c15e8b7a0f2c6d91e3b4a5f8c07d2e6b19a3,
)]
mod dropped {
    #[spacetimedb::table(accessor = person, public)]
    pub struct Person {
        #[primary_key]
        #[auto_inc]
        pub id: u64,
        pub name: String,
        pub age: u8,
    }
}
```

The `dropped` module declares the old schema of each table the migration replaces. Don't change this file, since the hash and the table definitions must match the database, and generating the migration again overwrites it.

The command also writes `src/migration/migration_5c1b3f0a9e2d4c81/migrate.rs`:

```rust
use super::Dropped;
use spacetimedb::MigrationContext;

/// Copies the rows the new schema should keep out of the tables in [`super::dropped`].
///
/// Anything not copied is lost once this returns.
pub(super) fn migrate(ctx: &MigrationContext<Dropped>) -> Result<(), String> {
    // TODO: Copy the rows of each dropped table into the new tables.
    // For example, with `spacetimedb::Table` and the new table's accessor in scope:
    //
    //     for row in ctx.dropped.person().iter() {
    //         ctx.db.person().insert(..);
    //     }
    //
    // Until then, refuse to delete any rows.
    if ctx.dropped.person().count() != 0 {
        return Err("rows of the old `person` table have not been migrated".into());
    }
    Ok(())
}
```

As generated, `migrate` refuses to run while any dropped table has rows, so publishing the module before filling it in can't delete data by accident.

</TabItem>
</Tabs>

### Fill in the migration

Replace each check with code that copies the table's rows into the new schema, filling in what the new schema adds:

<Tabs groupId="syntax" queryString>
<TabItem value="csharp" label="C#">

```csharp
namespace MyModule.Migrations;

public static partial class Migration_5c1b3f0a9e2d4c81
{
    public static void Migrate(MigrationContext ctx)
    {
        foreach (var old in ctx.Dropped.Person.Iter())
        {
            ctx.Db.Person.Insert(new Person
            {
                Id = old.Id,
                Nickname = old.Name.ToLowerInvariant(),
                Name = old.Name,
                Age = old.Age,
            });
        }
    }
}
```

`ctx.Db` is your module's database, with the new tables. `ctx.Dropped` has a read-only handle for each old table: `Count`, `Iter()`, and lookups through its unique columns and indexes, such as `ctx.Dropped.Person.Id.Find(id)`. Throwing an exception aborts the publish.

</TabItem>
<TabItem value="rust" label="Rust">

```rust
use super::Dropped;
use crate::{person, Person};
use spacetimedb::{MigrationContext, Table};

pub(super) fn migrate(ctx: &MigrationContext<Dropped>) -> Result<(), String> {
    for old in ctx.dropped.person().iter() {
        ctx.db.person().insert(Person {
            id: old.id,
            nickname: old.name.to_lowercase(),
            name: old.name,
            age: u32::from(old.age),
        });
    }
    Ok(())
}
```

`ctx.db` is your module's database, with the new tables. `ctx.dropped` has a read-only handle for each old table. Returning an error, or panicking, aborts the publish.

The old row type is `super::dropped::Person`, should you need to name it.

</TabItem>
</Tabs>

To discard the rows of a table on purpose, delete its check without copying anything.

### Publish

<Tabs groupId="syntax" queryString>
<TabItem value="csharp" label="C#">

The migration is already part of your project, so publish the module as usual:

</TabItem>
<TabItem value="rust" label="Rust">

Add the `migration` module to the module, if it isn't there already, for example in `src/lib.rs`:

```rust
mod migration;
```

and publish the module:

</TabItem>
</Tabs>

```bash
spacetime publish my-game --server maincloud
```

If the publish fails, fix the migration and publish again: the database is unchanged until a migration succeeds. Once it has, the migration's code can be deleted, since no database has the old schema anymore. Keep it while other databases, such as a production one, still have to be migrated.

Like other changes to a table's schema, a manual migration can break clients that use the old schema. Regenerate client bindings after publishing.

## Regenerating a migration

If you change your module again before publishing, run `spacetime migrate generate` again. The migration is still identified by the database's schema, so it's the same migration, but the tables it drops may have changed.

<Tabs groupId="syntax" queryString>
<TabItem value="csharp" label="C#">

`Dropped.g.cs` is rewritten and `Migrate.cs` is kept. The command lists the tables the migration now drops that it didn't before, whose rows `Migrate` has to copy or they're lost, and the ones it no longer drops, which `Migrate` can't use anymore.

</TabItem>
<TabItem value="rust" label="Rust">

The file that declares the old tables is replaced, and an existing `migrate.rs` is left as it is, so the work you've done on the migration is kept. The command only overwrites a file that it generated. If the path holds anything else, it asks first.

A `migrate` function written earlier doesn't know about tables that a later schema change removes or changes. The command warns about any dropped table that `migrate.rs` doesn't read through `ctx.dropped`, since the rows of such a table are lost when the migration runs.

</TabItem>
</Tabs>

## Sequences

When the migration copies rows into a recreated table, that table's sequences continue from where the old table's sequences of the same name left off, so auto-increment columns don't hand out values that are already in use.

If a changed table has a sequence that the new schema doesn't have under the same name, `spacetime migrate generate` prints a warning. That sequence's state is lost, and the new table's sequence starts over. If the migration copies rows with values that sequence generated, new rows may be given values that are already in use.

## Limitations

- **Submodules.** A migration only covers tables in the root module.
