---
title: Manual Migrations
slug: /databases/manual-migrations
---

A manual migration lets a module make schema changes that [automatic migration](./00200-automatic-migrations.md) forbids, such as removing a non-empty table, changing the type of a column, or adding a unique constraint. The module declares a migration function that copies the rows worth keeping from the old version of each affected table into the new one. The migration runs when the module is published, in the same transaction as the rest of the update.

The `spacetime migrate generate` command writes the code for a manual migration: it compares the schema of a running database to the schema of the module that will replace it, and generates a Rust file that declares the old tables, along with a `migrate` function for you to fill in.

:::note
Manual migrations are currently supported only for Rust modules.
:::

## How a manual migration works

A manual migration defines a transformation from a specific database schema, which it names by its hash. When a module is published to a database, SpacetimeDB looks for a migration whose hash matches the database's current schema. If it finds one:

1. Every table that the new schema removes, or changes in a way automatic migration can't handle, is moved out of the way. The migration sees these old tables in its `dropped` namespace.
2. The new versions of the changed tables are created empty, along with their indexes, constraints and sequences. Tables that changed compatibly are migrated automatically, as usual.
3. The migration function runs. It reads the old tables through `ctx.dropped`, and writes to the new tables through `ctx.db`.
4. The old tables are deleted after the function returns.

If the migration function returns an error or panics, the publish fails, and the database keeps its old module and its old data. The error message is shown to the person publishing.

Rows that the migration function doesn't copy are lost once it returns.

If no migration matches the database's schema, SpacetimeDB attempts an automatic migration instead. A migration therefore does nothing once the database has moved past the schema it was written for, and it can be removed from the module after it has been published.

## Generating a migration

Change the module's schema first, then run:

```bash
spacetime migrate generate {database}
```

where _database_ is the name or identity of the database to migrate. For example:

```bash
spacetime migrate generate my-game --server maincloud
```

The command:

1. Builds the module and reads its schema.
2. Downloads the schema of the database.
3. Prints the tables the migration will see in `dropped`.
4. Asks where to write the migration. By default, this is `src/migration/migration_{hash}.rs` in the module, where _hash_ is the start of the hash of the database's schema.

The migration is written as two files:

| File | Contents |
| --- | --- |
| `src/migration/migration_{hash}.rs` | The declarations of the old tables. This file is generated, and you don't edit it. |
| `src/migration/migration_{hash}/migrate.rs` | The `migrate` function, which you fill in. |
| `src/migration/mod.rs` | A `mod migration_{hash};` line for each migration. The command creates this file and adds the line. If the module has a `src/migration.rs`, the line goes there instead. |

To write the files without being asked, pass `--out {path}` with the path of the first. The second goes in `migrate.rs`, in the directory named after it. Outside `src/migration`, the command doesn't declare the migration's module for you.

### Generating a migration again

If you change the module's schema again before publishing, run the command again. It replaces the file that declares the old tables, and leaves an existing `migrate.rs` as it is, so the work you've done on the migration is kept.

A `migrate` function written earlier doesn't know about tables that a later schema change removes or changes. The command warns about any dropped table that `migrate.rs` doesn't read through `ctx.dropped`, since the rows of such a table are lost when the migration runs.

The command only overwrites a file that it generated. If the path holds anything else, it asks first.

By default, the command builds the module at the path that `spacetime publish` would use, or the `module-path` configured for the database in `spacetime.json`. Use `--module-path` to build a different module, or `--bin-path` to read the schema from a module that is already built. See the [CLI reference](../../../00300-resources/00100-cli-reference/00100-cli-reference.md#spacetime-migrate-generate) for all options.

## Filling in the migration

Suppose a module has a `person` table whose `age` column is a `u8`:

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

and the new version of the module widens `age` to a `u32` and adds a `nickname` column with no default value. Neither change is allowed by automatic migration. Running `spacetime migrate generate` against the database writes `src/migration/migration_5c1b3f0a9e2d4c81.rs`:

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

As generated, `migrate` refuses to run while any dropped table has rows, so publishing the module before filling it in can't delete data by accident. Replace each check with code that copies the table's rows into the new schema:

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

To discard the rows of a table on purpose, delete its check without copying anything.

The old row type is `super::dropped::Person`, should you need to name it.

Then add the `migration` module to the module, if it isn't there already, for example in `src/lib.rs`:

```rust
mod migration;
```

and publish the module:

```bash
spacetime publish my-game --server maincloud
```

Like other changes to a table's schema, a manual migration can break clients that use the old schema. Regenerate client bindings after publishing.

### Sequences

When the migration copies rows into a recreated table, that table's sequences continue from where the old table's sequences of the same name left off, so `#[auto_inc]` columns don't hand out values that are already in use.

If a changed table has a sequence that the new schema doesn't have under the same name, `spacetime migrate generate` prints a warning. That sequence's state is lost, and the new table's sequence starts over. If the migration copies rows with values that sequence generated, new rows may be given values that are already in use.
