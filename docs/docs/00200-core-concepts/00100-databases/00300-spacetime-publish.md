---
title: spacetime publish
slug: /databases/building-publishing
---

import Tabs from '@theme/Tabs';
import TabItem from '@theme/TabItem';

# `spacetime publish`

This guide covers how to build and publish your SpacetimeDB module.

## Building Modules

Before you can publish a module to SpacetimeDB, you need to build it for the appropriate runtime:

- **Rust and C#** modules compile to WebAssembly (WASM)
- **TypeScript** modules bundle for V8 JavaScript engine

Navigate to your module directory (typically `spacetimedb/` within your project) and run:

```bash
spacetime build
```

This compiles your module and validates its structure.

:::tip
If you're publishing your module, you don't need to run `spacetime build` separately - `spacetime publish` will automatically build your module if needed.
:::

For all build options, see the [`spacetime build` CLI reference](../../00300-resources/00100-cli-reference/00100-cli-reference.md#spacetime-build).

## Publishing Modules

Once you've built your module, you can publish it to create a new database or update an existing one.

### Prerequisites

Before publishing, authenticate with SpacetimeDB:

```bash
spacetime login
```

This opens a browser window for authentication. Once complete, your credentials are saved locally. This login also works with local servers.

If no login is saved, the CLI offers browser login by default. Declining it shows a warning and asks you to confirm creating a server-issued identity; pressing Enter at this second prompt cancels. A server-issued identity works only on that server, and databases you publish belong to it. Running `spacetime login` later replaces its saved token, and a lost server-issued token cannot be recovered.

For compatibility, `--yes` (including `--yes=skip-login`) or closed standard input can still create a server-issued identity when no login is saved. These are not substitutes for authentication: log in before running unattended publishes.

### Publishing a New Database

To publish your module and create a new database:

```bash
spacetime publish <DATABASE_NAME>
```

This command:

1. Builds your module (if not already built)
2. Creates a new database with the specified name
3. Uploads and installs your module
4. Runs the `init` lifecycle reducer (if defined)
5. Starts accepting client connections

New databases receive a server-allocated identity; you cannot create one at an identity you supply. An existing database can be updated by name or identity. If a deleted database name is still registered, only its name owner can recreate it.

After publishing, SpacetimeDB outputs your database identity. **Save this identity** - you'll need it for administrative tasks.

### Updating an Existing Database

To update a module that's already published:

```bash
spacetime publish <DATABASE_NAME>
```

SpacetimeDB will:

1. Build your module
2. Attempt to automatically migrate the schema
3. Swap in the new module atomically
4. Maintain active client connections unless the migration plan requires disconnecting them

#### Breaking Changes

If the migration plan is supported but breaks existing clients, approve it with:

```bash
spacetime publish --break-clients <DATABASE_NAME>
```

⚠️ **Warning:** This will break existing clients that haven't been updated to match your new schema. `--break-clients` does not bypass migration restrictions or implement a data transformation. For unsupported automatic changes, use [incremental migrations](./00500-migrations/00300-incremental-migrations.md) or, with compatible development builds, the [Rust manual migration API](./00500-migrations/00200-automatic-migrations.md#manual-migrations-in-rust-development-builds).

If this publish is a major upgrade from 1.x to 2.0, read [1.x to 2.0 Upgrade Notes](../../00250-how-to/00600-migrating-to-2.0.md) first.

#### Clearing Data

To completely reset your database and delete all data:

```bash
spacetime publish <DATABASE_NAME> --delete-data
```

⚠️ **Warning:** This permanently deletes all data in your database!

### Publishing Options

For all available publishing options and flags, see the [`spacetime publish` CLI reference](../../00300-resources/00100-cli-reference/00100-cli-reference.md#spacetime-publish).

### Environment Variables

Modules can declare environment variables for configuration and secrets. Each publish supplies values from the target's `env` configuration and declared shell variables, then preserves unspecified stored values by default. Required values must exist in the resulting environment; optional values are removed only when you unset them explicitly or use `--replace-env`. The module and its environment update atomically.

See [Environment Variables](./00700-environment-variables.md) for declarations, reading values in module code, publishing examples, and private tables for secrets that need to change without republishing.

## Next Steps

After publishing:

- Learn about [connecting a client](../00600-clients.md) to your database
- Learn about [Tables](../00300-tables.md), [Reducers](../00200-functions/00300-reducers/00300-reducers.md), and [Procedures](../00200-functions/00400-procedures.md)
