---
title: Maincloud
slug: /how-to/deploy/maincloud
---

import Tabs from '@theme/Tabs';
import TabItem from '@theme/TabItem';
import { CppModuleVersionNotice } from "@site/src/components/CppModuleVersionNotice";

Maincloud is SpacetimeDB's fully managed serverless platform. It handles infrastructure, scaling, replication, and backups so you can focus on building your application. Maincloud scales to zero when your database is idle, so you only pay for what you use.

For pricing details, see the [pricing page](https://spacetimedb.com/pricing).

## Prerequisites

1. Install the SpacetimeDB CLI: [Install SpacetimeDB](https://spacetimedb.com/install)
2. Log in to link your CLI identity with your web account:

```bash
spacetime login
```

This opens a browser window where you sign in with your GitHub or Google account. Once authenticated, your CLI identity is linked to your Maincloud account, and any databases you publish will appear on the web dashboard.

:::tip
If you previously published a database without logging in first, your CLI identity will not be linked to your web account. Run `spacetime logout` followed by `spacetime login` to re-authenticate.
:::

## Publishing to Maincloud

After creating your module (see [Getting Started](../../00100-intro/00100-getting-started/00100-getting-started.md)), publish it to Maincloud:

```bash
spacetime publish my-database --server maincloud
```

SpacetimeDB compiles your module, uploads it, runs your `init` reducer (if defined), and outputs the database identity. Save this identity for administrative tasks.

To update an existing module, run the same command. SpacetimeDB hot-swaps the module code without disconnecting clients. See [Automatic Migrations](../../00200-core-concepts/00100-databases/00500-migrations/00200-automatic-migrations.md) for details on schema changes during updates.

To clear all data and start fresh:

```bash
spacetime publish my-database --server maincloud --delete-data
```

## Publishing from CI

`spacetime login` needs a browser. In CI, log in with a token instead:

1. Create a token under [Settings → CLI Tokens](https://spacetimedb.com/settings/cli-tokens). Name it after the pipeline that will use it, so you can revoke it on its own. The website shows the token only once.
2. Store it as a secret in your CI provider.
3. Log in with it before you publish. For example, in GitHub Actions, with a secret named `SPACETIMEDB_TOKEN`:

```yaml
- name: Publish to Maincloud
  env:
    SPACETIMEDB_TOKEN: ${{ secrets.SPACETIMEDB_TOKEN }}
  run: |
    spacetime login --token "$SPACETIMEDB_TOKEN"
    spacetime publish my-database --server maincloud --yes=remote
```

`--yes=remote` skips the confirmation to publish to a remote server. A publish that would break clients or delete data still fails instead of going ahead.

A token expires after two years, or after a year without use. The CLI prints a warning during the last 14 days before the two-year expiry. Several jobs can use the same token, and `spacetime logout` does not revoke it. To revoke it, use the CLI Tokens page.

## Connecting Clients to Maincloud

To connect your client application to a module running on Maincloud, use `https://maincloud.spacetimedb.com` as the host URL and pass the database name to `withDatabaseName` / `WithDatabaseName`:

<Tabs groupId="syntax" queryString>
<TabItem value="typescript" label="TypeScript">

```ts
DbConnection.builder()
  .withUri("https://maincloud.spacetimedb.com")
  .withDatabaseName("my-database")
  .build();
```

</TabItem>
<TabItem value="csharp" label="C#">

```csharp
DbConnection.Builder()
    .WithUri("https://maincloud.spacetimedb.com")
    .WithDatabaseName("my-database")
    .Build();
```

</TabItem>
<TabItem value="rust" label="Rust">

```rust
DbConnection::builder()
    .with_uri("https://maincloud.spacetimedb.com")
    .with_database_name("my-database")
    .build()
    .expect("Failed to connect");
```

</TabItem>
<TabItem value="cpp" label="C++">

<CppModuleVersionNotice />

```cpp
auto conn = DbConnection::builder()
    .with_uri("https://maincloud.spacetimedb.com")
    .with_database_name("my-database")
    .build();
```

</TabItem>
</Tabs>

## Viewing Your Database on the Web Dashboard

After publishing, you can manage your database through the web dashboard at [spacetimedb.com](https://spacetimedb.com).

### Finding your database

There are two ways to navigate to your database:

1. **Direct URL**: Go to `https://spacetimedb.com/my-database` or `https://spacetimedb.com/@my-username/my-database` (replacing `my-database` with your database name).
2. **Profile page**: Click your profile picture in the top-right corner of [spacetimedb.com](https://spacetimedb.com) and select "My profile". All of your published databases are listed there. You can also navigate directly to `https://spacetimedb.com/@your-username`.

### Dashboard features

The database dashboard gives you access to:

- **Overview**: View your database identity, name, status (Running or Paused), table and reducer counts, and energy usage. The overview also shows stats for the past 24 hours including CCU, rows per table, and transactions.
- **Usage breakdown**: See this month's energy consumption broken down by bytes scanned, bytes written, index seeks, CPU instructions, bandwidth, and table storage.
- **Metrics**: Chart connected clients, requests and reducer calls per second, compute time, data read and written, memory and storage per table, network traffic, and billed usage.
- **Tables**: Browse each table's rows, filter them with a SQL `WHERE` clause, and copy or export them. Double-click a cell to edit its value, or right-click a row to view its details or delete it.
- **Functions**: Call your module's reducers and watch their logs.
- **Logs**: View your module's log output in real time.
- **SpacetimeAuth**: Enable and configure the built-in authentication provider (see [SpacetimeAuth](../../00200-core-concepts/00500-authentication/00100-spacetimeauth/index.md)).
- **Settings**: Rename the database, change its visibility, manage its [environment variables](../../00200-core-concepts/00100-databases/00700-environment-variables.md) and collaborators, or delete it.

## Resident memory limits

Maincloud limits the resident memory of each database to **1 GiB on the Free tier** and **24 GiB on paid plans**. Your database may have a different configured limit. This budget governs the memory used by the database's storage engine.

When an operation would exceed the memory budget, SpacetimeDB can make room by paging data to local disk or object storage, but only from tables whose cache policy is `required_on_disk` or `no_requirement`. Tables with the default `required_in_memory` policy always keep all of their data in memory. If it can't free enough memory, the operation fails with `Database resident memory budget exceeded`. The database stays running and can still serve reads and other operations that have enough memory to finish.

To store more data than your limit allows, give large tables, or tables whose older rows are rarely read, a `required_on_disk` or `no_requirement` cache policy so that their colder data can be paged out of memory. You can also delete data you no longer need, or upgrade to a paid plan.

For all of Maincloud's limits, see [Limits](../../00300-resources/00500-limits.md). For ways to free up memory, see [Troubleshooting](../00050-troubleshooting.md#database-resident-memory-budget-exceeded). To configure which storage tiers a table can use, see [Table Storage and Cache Policies](../../00200-core-concepts/00300-tables/00700-storage-and-cache-policies.md).

## Database Lifecycle

Maincloud databases have two states:

- **Running** (green dot on dashboard): The database is actively serving requests. Any client connection, reducer call, or dashboard visit will keep it in this state.
- **Paused** (pause icon on dashboard): The database is suspended. All data is preserved, but the database is not serving requests and does not consume energy.

### Automatic suspension (Free tier)

On the Free tier, Maincloud automatically pauses databases after a period of inactivity (no client connections, no reducer calls). A paused database resumes automatically when it receives a connection or request. Startup time is typically less than one second.

On the Pro and Team tiers, databases are never automatically suspended as long as you have pay-as-you-go enabled or have not exceeded your self-set spending limit. If you want to ensure your database is always available, upgrade to the [Pro or Team tier](https://spacetimedb.com/pricing).

### Manual pause and resume

You can manually pause and resume your database from the web dashboard:

1. Navigate to your database on [spacetimedb.com](https://spacetimedb.com).
2. In the left sidebar, check the **Status** field to see if your database is Running or Paused.
3. Click **Pause Database** to suspend the database, or **Start Database** to resume it.

Pausing a database stops all energy usage for that database. This is useful if you want to keep your data but are not actively using the database.

## Deleting a Database

To permanently delete a database and all its data:

```bash
spacetime delete my-database --server maincloud
```

This action cannot be undone.

## Next Steps

- **Explore the dashboard**: Visit [spacetimedb.com](https://spacetimedb.com) to browse and edit your data, call reducers, and check logs.
- **Set up authentication**: Enable [SpacetimeAuth](../../00200-core-concepts/00500-authentication/00100-spacetimeauth/index.md) or connect a third-party [OIDC provider](../../00200-core-concepts/00500-authentication.md) to authenticate your users.
- **Connect a client**: Follow a [quickstart guide](../../00100-intro/00200-quickstarts/00100-react.md) to build a client that connects to your Maincloud database.
- **Monitor your usage**: Check your energy consumption and plan limits on the [pricing page](https://spacetimedb.com/pricing).
