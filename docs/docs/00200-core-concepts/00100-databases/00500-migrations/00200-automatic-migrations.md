---
title: Automatic Migrations
slug: /databases/automatic-migrations
---


When you republish a module to an existing database using `spacetime publish {database-name}`, SpacetimeDB attempts to automatically migrate your database schema to match the new module definition. This allows you to update your module code and redeploy without losing existing data, as long as the changes are compatible.

:::note
The "schema" refers to the collection of tables, reducers, procedures, views, and the types they depend on that are declared in your module code.
:::

:::warning
If you are upgrading an existing 1.x database to 2.0, review [1.x to 2.0 Upgrade Notes](../../../00250-how-to/00600-migrating-to-2.0.md) before publishing.
:::

## ✅ Safe Changes (Always Allowed)

The following changes are always allowed and will not break existing clients:

- **Adding new tables.** Non-updated clients will not be able to see them.
- **Adding indexes.**
- **Adding or removing `Auto Inc` annotations.**
- **Changing tables from private to public.**
- **Adding new reducers.**
- **Removing `Unique` constraints.**

:::note Older bindings and newer SDKs
TypeScript and C# SDKs containing the [row-boundary decoding fix](https://github.com/clockworklabs/SpacetimeDB/pull/6091) can read rows with appended columns using bindings generated from the older schema: they skip the trailing fields they do not know. Older SDK versions may fail to decode those rows; keeping old bindings is not the same as keeping an old SDK. Regenerate bindings to access the new fields. Removing, reordering, or changing the types of existing columns is not covered by this compatibility.
:::

## Changing a table's cache policy

To change which storage tiers an existing table can use, update its [cache policy](../../00300-tables/00700-storage-and-cache-policies.md) in your module and republish. For a database named `my-database` on Maincloud, use:

```bash
spacetime publish my-database --server maincloud --delete-data=never
```

Once the new policy allows paging, SpacetimeDB can evict the table's pages and blobs from memory as it needs room. Changing back to the in-memory policy requires enough room to load and keep the table's data in memory. If there isn't enough room, the migration fails and the existing policy stays in effect.

## ⚠️ Potentially Breaking Changes

These changes are allowed by automatic migration, but may cause runtime errors for clients that haven't been updated:

- **Adding new columns to the end of a table with a default value.** The new column must be added at the end of the table definition and must have a default value specified. Non-updated clients will not be aware of the new column.
- **Changing or removing reducers.** Clients attempting to call the old version of a changed reducer or a removed reducer will receive runtime errors.
- **Changing tables from public to private.** Clients subscribed to a newly-private table will receive runtime errors.
- **Changing table or column accessor names while preserving canonical names.** The stored data can be migrated, but source code that refers to the old accessors must be updated.
- **Removing empty tables.** SpacetimeDB can remove a table only if it has no rows. Removing a table disconnects active clients. Clients using bindings or subscription queries generated from the old schema must be updated before reconnecting, because the removed table no longer exists.
- **Removing `Primary Key` annotations.** Non-updated clients will still use the old primary key as a unique key in their local cache, which can result in non-deterministic behavior when updates are received.
- **Removing indexes.** This is only breaking in specific situations. The main issue occurs with subscription queries involving semijoins, such as:

  ```typescript
  tables.employee.leftSemijoin(
    tables.dept,
    (employee, dept) => employee.deptName.eq(dept.deptName)
  )
  ```

  For performance reasons, SpacetimeDB will only allow this kind of subscription query if there are indexes on both join columns (`Employee.DeptName` and `Dept.DeptName`). Removing either index will invalidate this subscription query, resulting in client-side runtime errors.

## ❌ Forbidden Changes

The following changes cannot be performed with automatic migration and will cause the publish to fail:

- **Removing non-empty tables.** Empty tables can be removed automatically, but table removal fails if the existing table contains rows.
- **Removing or modifying existing columns.** This includes changing the type, canonical name, or order of columns. Changing only the generated accessor alias is allowed, but source code that refers to the old accessor must be updated.
- **Adding columns without a default value.** New columns must have a default value so existing rows can be populated.
- **Adding columns in the middle of a table.** New columns must be added at the end of the table definition.
- **Changing whether a table is used for `scheduling`.**
- **Adding `Unique` or `Primary Key` constraints.** This could result in existing tables being in an invalid state.
- **Changing an index accessor name.** Automatic migration matches an existing index by its canonical name, so renaming only the generated accessor for that index is not supported. Add a separate index definition with the desired accessor, then update code to use the new accessor.

## Working with Forbidden Changes

These restrictions apply to **automatic** migration. For a staged rollout that keeps old clients working, use [Incremental Migrations](./00300-incremental-migrations.md). Rust development builds also support the manual migration API described below.

`--break-clients` only approves a plan that can already be executed; it does not make an unsupported schema transformation possible.

For development and testing, you can use `spacetime publish --delete-data` to completely reset your database, but this should **not** be used in production as it permanently deletes all data.

## Best Practices

### During Development

- Use `--delete-data` freely during early development when data loss is acceptable
- Test migrations with sample data before applying to production databases
- Consider creating separate databases for development, staging, and production

### For Production

- **Plan schema changes carefully** - Review the migration compatibility rules before making changes
- **Coordinate with client updates** - When making potentially breaking changes, ensure clients are updated to handle the new schema
- **Use feature flags** - When adding new functionality, consider using feature flags in your reducers to enable gradual rollouts
- **Maintain backwards compatibility** - Where possible, add new tables/reducers rather than modifying existing ones
- **Document breaking changes** - Keep a changelog of schema changes that may affect clients

### Migration Strategies

For complex schema changes that aren't supported by automatic migration:

1. **Additive changes first** - Add new tables/columns before removing old ones
2. **Dual-write period** - Temporarily write to both old and new schema during transition
3. **Staged rollout** - Update clients to read from new schema while still supporting old schema
4. **Remove old schema** - Once all clients are updated, remove deprecated tables/columns

## Client Compatibility

During automatic migrations, active client connections are maintained and subscriptions continue to function. However:

- Clients may witness brief interruptions in scheduled reducers (such as game loops)
- Some migrations, such as removing a table, disconnect active clients so they reconnect against the new schema
- New module versions may remove or change reducers, causing runtime errors for clients calling those reducers
- Clients won't automatically know about schema changes - you may need to regenerate and update client bindings

## Manual migrations in Rust development builds

:::caution Availability and tooling
The Rust migration API and host execution landed in [#6025](https://github.com/clockworklabs/SpacetimeDB/pull/6025) and [#6322](https://github.com/clockworklabs/SpacetimeDB/pull/6322), after the 2.18.0 release. Use SDK and server builds containing both changes; do not assume a released SDK or Maincloud deployment includes them. TypeScript modules cannot execute manual migrations, and migration code generation is not yet implemented. This is an advanced source-build workflow, not a `spacetime migrate` command.
:::

A Rust module can declare a migration for one exact previous module schema. When that schema hash matches, the host combines compatible automatic steps with the manual transformation. Without a match, only the ordinary automatic migration rules apply; an incompatible update still fails.

- Apply `#[spacetimedb::migration(function = migrate, hash = ...)]` to an **inline module**, conventionally named `dropped`. Its contents are struct definitions. Declare the old versions of the tables that the plan moves under `dropped` (manually changed or removed tables). Keep the old column order, types, canonical names, and index definitions. For scheduled or outbox tables, omit the `scheduled(...)` and `outbox(...)` options in these old declarations.
- The `hash` argument is the old validated **module schema** hash: a `0x` literal with 64 hexadecimal digits, not the WASM file hash or the publish confirmation token. The current repository tests extract the old artifact's schema with `spacetimedb::host::extract_schema` and hash that `ModuleDef` with `spacetimedb_lib::hash_value`. There is not yet a CLI generator for this setup; do not invent a hash or derive it from `sha256sum` of the artifact.
- Define `migrate` outside the inline module. With `mod dropped`, the generated context type is `spacetimedb::MigrationContext<Dropped>`. Import `spacetimedb::Table` for table operations, and make old struct fields accessible to the migration function. Read old rows through `ctx.dropped.<accessor>()`; write transformed rows to the new schema through `ctx.db.<accessor>()`. The function can return `Result<(), String>` to reject the update.

The host moves manually changed or removed tables under `dropped`, creates replacement tables where needed, and invokes the migration in the update transaction. **Old rows are not copied automatically.** On success the old tables are dropped, so explicitly copy every row you intend to retain. A returned error or panic rejects the update and rolls back its schema and data changes. A recreated outbox must retain every pending call with its original message ID; otherwise the update fails.

Review the publish plan and coordinate client updates: incompatible changes disconnect clients and still require approval of the client-breaking plan. `--break-clients` is not a data reset; do not add `--delete-data` to bypass a failed migration on a database whose rows you need. Test against a disposable database first, including a deliberately rejected migration and a server restart. For a complete old/new schema, hash-extraction helper, migration function, and rollback checks, see the repository's [manual migration examples and smoketests](https://github.com/clockworklabs/SpacetimeDB/blob/master/crates/smoketests/tests/standalone/manual_migration.rs).

Manual migration is an atomic publish-time transformation, not the lazy, multi-transaction [incremental migration pattern](./00300-incremental-migrations.md). Use that pattern when you need to spread the work over time or keep old and new clients operating together.
