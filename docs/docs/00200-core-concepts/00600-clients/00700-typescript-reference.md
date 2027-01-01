---
title: TypeScript Reference
slug: /clients/typescript
---


The SpacetimeDB client SDK for TypeScript contains all the tools you need to build clients for SpacetimeDB modules using Typescript, either in the browser or with NodeJS.

Before diving into the reference, you may want to review:

- [Generating Client Bindings](./00200-codegen.md) - How to generate TypeScript bindings from your module
- [Connecting to SpacetimeDB](./00300-connection.md) - Establishing and managing connections
- [SDK API Reference](./00400-sdk-api.md) - Core concepts that apply across all SDKs

| Name                                                              | Description                                                                                                                            |
| ----------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------- |
| [Project setup](#project-setup)                                   | Configure your TypeScript project to use the SpacetimeDB TypeScript client SDK.                                                        |
| [Generate module bindings](#generate-module-bindings)             | Use the SpacetimeDB CLI to generate module-specific types and interfaces.                                                              |
| [`DbConnection` type](#type-dbconnection)                         | A connection to a remote database.                                                                                                     |
| [`DbContext` interface](#interface-dbcontext)                     | Methods for interacting with the remote database. Implemented by [`DbConnection`](#type-dbconnection) and various event context types. |
| [`EventContext` type](#type-eventcontext)                         | [`DbContext`](#interface-dbcontext) available in [row callbacks](#callback-oninsert).                                                  |
| [`ReducerEventContext` type](#type-reducereventcontext)           | [`DbContext`](#interface-dbcontext) available in [reducer callbacks](#observe-and-invoke-reducers).                                    |
| [`SubscriptionEventContext` type](#type-subscriptioneventcontext) | [`DbContext`](#interface-dbcontext) available in [subscription-related callbacks](#subscribe-to-queries).                              |
| [`ErrorContext` type](#type-errorcontext)                         | [`DbContext`](#interface-dbcontext) available in error-related callbacks.                                                              |
| [Access the client cache](#access-the-client-cache)               | Make local queries against subscribed rows, and register [row callbacks](#callback-oninsert) to run when subscribed rows change.       |
| [Observe and invoke reducers](#observe-and-invoke-reducers)       | Send requests to the database to run reducers, and register callbacks to run when notified of reducers.                                |
| [React Integration](#react-integration)                           | React hooks and components for SpacetimeDB (`spacetimedb/react`).                                                                      |
| [Identify a client](#identify-a-client)                           | Types for identifying users and client connections.                                                                                    |
| [Query Builder API](#query-builder-api)                           | Type-safe query builder for subscriptions using the `tables` export.                                                                   |
| [Framework Integrations](#framework-integrations)                 | React, SolidJS, Vue, and Svelte hooks for reactive SpacetimeDB data.                                                                   |

## Project setup

First, create a new client project, and add the following to your `tsconfig.json` file:

```json
{
  "compilerOptions": {
    //You can use any target higher than this one
    //https://www.typescriptlang.org/tsconfig#target
    "target": "es2015"
  }
}
```

Then add the SpacetimeDB SDK to your dependencies:

```bash
cd client
npm install spacetimedb
```

> WARNING! The `@clockworklabs/spacetimedb-sdk` package has been deprecated in favor of the `spacetimedb` package as of SpacetimeDB version 1.4.0. If you are using the old SDK package, you will need to switch to `spacetimedb`. You will also need a SpacetimeDB CLI version of 1.4.0+ to generate bindings for the new `spacetimedb` package.

You should have this folder layout starting from the root of your project:

```bash
quickstart-chat
├── client
│   ├── node_modules
│   ├── public
│   └── src
└── server
    └── src
```

### Tip for utilities/scripts

If want to create a quick script to test your module bindings from the command line, you can use [https://www.npmjs.com/package/tsx](https://www.npmjs.com/package/tsx) to execute TypeScript files.

Then you create a `script.ts` file and add the imports, code and execute with:

```bash
npx tsx src/script.ts
```

## Generate module bindings

Each SpacetimeDB client depends on some bindings specific to your module. Create a `module_bindings` directory in your project's `src` directory and generate the Typescript interface files using the Spacetime CLI. From your project directory, run:

```bash
mkdir -p client/src/module_bindings
spacetime generate --lang typescript \
    --out-dir client/src/module_bindings \
    --module-path PATH-TO-MODULE-DIRECTORY
```

### Import extensions

The default generated imports are extensionless, which suits bundler-based clients. For TypeScript projects using `moduleResolution: "nodenext"`, add `--import-extension js` to the generate command. Generated files then import each other with `.js` extensions, which TypeScript resolves to their `.ts` sources and preserves when emitting JavaScript. Use explicit file paths in your own imports too, for example `./module_bindings/index.js` rather than a directory import.

For runtimes that execute TypeScript source directly, use `--import-extension ts` and import `./module_bindings/index.ts` in your application. If typechecking those imports with TypeScript, enable `allowImportingTsExtensions` with `noEmit` (or another compatible emit configuration). The flag controls imports within the generated bindings, not your application's imports or how it is executed.

Set `"import-extension": "js"` or `"ts"` on a `generate` entry in [`spacetime.json`](../../00300-resources/00100-cli-reference/00300-spacetime-json.md#generate-configuration) to retain the choice across generation runs.

For the default bundler configuration, import the `module_bindings` in your client's _main_ file:

```typescript
import * as moduleBindings from './module_bindings/index';
```

You may also need to import some definitions from the SDK library:

```typescript
import { Identity, ConnectionId, Event, ReducerEvent } from 'spacetimedb';
```

## Type `DbConnection`

```typescript
DbConnection;
```

A connection to a remote database is represented by the `DbConnection` type. This type is generated per-module, and contains information about the types, tables and reducers defined by your module.

| Name                                                      | Description                                                                                      |
| --------------------------------------------------------- | ------------------------------------------------------------------------------------------------ |
| [Connect to a database](#connect-to-a-database)           | Construct a `DbConnection`.                                                                      |
| [Access tables and reducers](#access-tables-and-reducers) | Access subscribed rows in the client cache, request reducer invocations, and register callbacks. |

### Connect to a database

```typescript
class DbConnection {
  public static builder(): DbConnectionBuilder;
}
```

Construct a `DbConnection` by calling `DbConnection.builder()` and chaining configuration methods, then calling `.build()`. You must at least specify `withUri`, to supply the URI of the SpacetimeDB to which you published your module, and `withDatabaseName`, to supply the human-readable SpacetimeDB domain name or the raw `Identity` which identifies the database.

| Name                                                      | Description                                                                          |
|-----------------------------------------------------------|--------------------------------------------------------------------------------------|
| [`withUri` method](#method-withuri)                       | Set the URI of the SpacetimeDB instance which hosts the remote database.             |
| [`withDatabaseName` method](#method-withdatabasename)     | Set the name or `Identity` of the remote database.                                   |
| [`withConfirmedReads` method](#method-withconfirmedreads) | Enable or disable confirmed reads.                                                   |
| [`onConnect` callback](#callback-onconnect)               | Register a callback to run on the first successful connection.          |
| [`onAutomaticReconnect` callback](#callback-onautomaticreconnect) | Register a callback to run after each successful automatic reconnect. |
| [`onConnectError` callback](#callback-onconnecterror)     | Register a callback to run if the connection is rejected or the host is unreachable. |
| [`onDisconnect` callback](#callback-ondisconnect)         | Register a callback to run when the connection ends.                                 |
| [`withToken` method](#method-withtoken)                   | Supply a token to authenticate with the remote database.                             |
| [`withAutomaticReconnect` method](#method-withautomaticreconnect) | Keep the connection and subscriptions usable across connection loss. |
| [`withTokenProvider` method](#method-withtokenprovider) | Refresh credentials before reconnecting. |
| [`build` method](#method-build)                           | Finalize configuration and connect.                                                  |

#### Method `withUri`

```typescript
class DbConnectionBuilder {
  public withUri(uri: string): DbConnectionBuilder;
}
```

Configure the URI of the SpacetimeDB instance or cluster which hosts the remote database.

The SDK preserves a path prefix, with or without a trailing slash. For example, `wss://example.com/stdb` connects to `/stdb/v1/database/<database>/subscribe` and exchanges authentication tokens at `https://example.com/stdb/v1/identity/websocket-token`. Configure your reverse proxy to forward both endpoints to SpacetimeDB, stripping the `/stdb` prefix if the server is mounted at `/`. Supply only the server base URI, not the database subscription endpoint.

#### Method `withDatabaseName`

```typescript
class DbConnectionBuilder {
  public withDatabaseName(nameOrIdentity: string): DbConnectionBuilder;
}
```

Configure the SpacetimeDB domain name or hex string encoded `Identity` of the remote database which identifies it within the SpacetimeDB instance or cluster.

#### Method `withConfirmedReads`

```typescript
class DbConnectionBuilder {
  public withConfirmedReads(confirmedReads: boolean): DbConnectionBuilder;
}
```

Configure the connection to request confirmed reads.

When enabled, the server will send query results only after they are confirmed to be durable, i.e. persisted to disk on one or more replicas depending on the replication settings of the database. When set to `false`, the server will send results as soon as transactions are committed in memory.

Procedures called over this connection inherit the same setting. With confirmed reads enabled, each successful transaction block waits for durability before procedure code continues.

If this method is not called, the server chooses the default.

#### Callback `onConnect`

```typescript
class DbConnectionBuilder {
  public onConnect(
    callback: (ctx: DbConnection, identity: Identity, token: string) => void
  ): DbConnectionBuilder;
}
```

Chain a call to `.onConnect(callback)` to your builder to register a callback to run when your new `DbConnection` successfully initiates its connection to the remote database. The callback accepts three arguments: a reference to the `DbConnection`, the `Identity` by which SpacetimeDB identifies this connection, and a private access token which can be saved and later passed to [`withToken`](#method-withtoken) to authenticate the same user in future connections.

`onConnect` fires once per `DbConnection` object, on its first successful connection. You can register subscriptions and row callbacks here, or once after `build()`. Automatic reconnects preserve those registrations and invoke [`onAutomaticReconnect`](#callback-onautomaticreconnect) instead.

#### Callback `onAutomaticReconnect`

```typescript
class DbConnectionBuilder {
  public onAutomaticReconnect(
    callback: (ctx: DbConnection, identity: Identity, token: string) => void
  ): DbConnectionBuilder;
}
```

Called after each successful automatic reconnect enabled by [`withAutomaticReconnect`](#method-withautomaticreconnect). It receives the same `DbConnection` object, its identity, and the token used for the new connection, including any token refreshed by [`withTokenProvider`](#method-withtokenprovider). It does not fire for the initial connection or failed reconnect attempts, and `onConnect` does not fire again on automatic reconnect.

Use this callback to update connection status or restore application state that must be sent to the server after every reconnect. Register a shared handler for both `onConnect` and `onAutomaticReconnect` for work needed on every successful connection, such as persisting the current token.

The callback runs before subscription replay. Cached data may still be stale; wait for subscription `onApplied` callbacks when you need refreshed data. Existing subscriptions and row listeners survive automatically, so do not register them again here. Reconnection and subscription replay do not require an `onAutomaticReconnect` callback.

To remove a registered callback, call `conn.removeOnAutomaticReconnect(callback)` with the same function.

#### Callback `onConnectError`

```typescript
class DbConnectionBuilder {
  public onConnectError(
    callback: (
      ctx: ErrorContext,
      error: Error,
      nextReconnectAttempt?: number,
      nextReconnectDelayMs?: number
    ) => void
  ): DbConnectionBuilder;
}
```

Called when the initial connection or a reconnect attempt fails before it is established. When another attempt is scheduled, `nextReconnectAttempt` is its one-based number and `nextReconnectDelayMs` is the delay in milliseconds. Both are `undefined` when the SDK will not retry. Initial connection failures are never retried by the core SDK.

#### Callback `onDisconnect`

```typescript
class DbConnectionBuilder {
  public onDisconnect(
    callback: (
      ctx: ErrorContext,
      error?: Error,
      nextReconnectAttempt?: number,
      nextReconnectDelayMs?: number
    ) => void
  ): DbConnectionBuilder;
}
```

Called when an established connection is lost, or when the application calls [`disconnect`](#method-disconnect). With automatic reconnection enabled, the trailing parameters describe the next attempt and delay in milliseconds. Both are `undefined` when no retry is scheduled. An explicit `disconnect()` also passes `undefined` for `error`, including when called between reconnect attempts.

If a server message cannot be decoded or applied, the SDK ends the connection without retrying, even when automatic reconnect is enabled. The error reaches `onConnectError` before the first successful handshake, or `onDisconnect` afterwards. Synchronous exceptions thrown by user callbacks are logged and do not prevent other callbacks from running.

#### Method `withToken`

```typescript
class DbConnectionBuilder {
  public withToken(token?: string): DbConnectionBuilder;
}
```

Chain a call to `.withToken(token)` to your builder to provide an OpenID Connect compliant JSON Web Token to authenticate with, or to explicitly select an anonymous connection. If this method is not called or `undefined` is passed, SpacetimeDB will generate a new `Identity` and sign a new private access token for the connection.

#### Method `withAutomaticReconnect`

```typescript
class DbConnectionBuilder {
  public withAutomaticReconnect(options?: AutomaticReconnectOptions): this;
}

type AutomaticReconnectOptions = {
  minDelayMs?: number; // default 1000
  maxDelayMs?: number; // default 30000
};
```

Enable automatic reconnection after an established connection drops. This is opt-in for plain TypeScript connections and requires a server with session IDs and batch subscription support.

The SDK keeps the same connection object, table handles, subscription handles, and registered callbacks. Each new connection has a fresh `ConnectionId`, while the SDK retains the authentication token to preserve the client's `Identity`, including for anonymous clients.

Retries continue until `disconnect()` or a recognized terminal failure, such as a changed identity, rejected credentials with no remaining refresh attempt, or a fatal protocol error. The delay starts at `minDelayMs` and doubles after each failed attempt up to `maxDelayMs`, with ±50% jitter clamped to those bounds. With the defaults, the base delays are 1, 2, 4, 8, 16, and 30 seconds. A successful connection resets the backoff. Initial connection failures do not retry. Browser resume events also check for silently closed sockets and bring scheduled retries forward.

To keep clients from overwhelming a database with rapid retries, `minDelayMs` is never lower than 500 ms and `maxDelayMs` is never lower than 1 second or lower than `minDelayMs`. Values below these floors are raised to them and a warning is logged.

```typescript
import { DbConnection, tables } from './module_bindings';

const conn = DbConnection.builder()
  .withUri('http://localhost:3000')
  .withDatabaseName('my-database')
  .withAutomaticReconnect()
  .onConnect((_conn, identity) => {
    console.log('Connected:', identity.toHexString());
  })
  .onAutomaticReconnect((_conn, identity) => {
    console.log('Reconnected:', identity.toHexString());
  })
  .onDisconnect((_ctx, error, attempt, delayMs) => {
    if (attempt !== undefined) {
      console.log(`Disconnected; retry ${attempt} in ${delayMs} ms`, error);
    } else {
      console.log('Connection ended', error);
    }
  })
  .onConnectError((_ctx, error, attempt, delayMs) => {
    if (attempt !== undefined) {
      console.log(`Connect failed; retry ${attempt} in ${delayMs} ms`, error);
    } else {
      console.error('Connection failed; no retry scheduled', error);
    }
  })
  .build();

conn.db.player.onInsert((_ctx, player) => console.log(player));
conn.subscriptionBuilder()
  .onApplied(() => console.log('Subscription applied'))
  .subscribe(tables.player);
```

While reconnecting:

- `conn.isActive` is `false` and `conn.isReconnecting` is `true`.
- Cache reads still return the last known rows, which may be stale.
- Reducer and procedure calls fail immediately with `DisconnectedError` and are not sent. Calls already in flight fail with `UnknownCallResultError`: they may have executed, so retrying them could repeat an effect.
- New subscriptions are retained for the next connection. Unsubscribing ends the handle locally and removes it from replay.

On reconnect, the SDK replays subscriptions in one batch and reconciles the cache before notifying row and subscription callbacks. Unchanged rows produce no row callbacks; changed rows produce the usual insert, update, or delete callbacks. Each replayed subscription fires `onApplied` again, or `onError` if rejected. `onAutomaticReconnect` precedes subscription replay, so wait for `onApplied` when you need refreshed data.

#### Method `withTokenProvider`

```typescript
class DbConnectionBuilder {
  public withTokenProvider(provider: () => Promise<string>): this;
}
```

Supply fresh credentials for reconnect attempts. This method does not enable automatic reconnection by itself, and the provider is not called for the initial connection. Obtain the initial token first and pass it to `withToken`:

```typescript
const initialToken = await auth.getAccessToken();
const conn = DbConnection.builder()
  .withUri('https://maincloud.spacetimedb.com')
  .withDatabaseName('my-database')
  .withToken(initialToken)
  .withAutomaticReconnect()
  .withTokenProvider(() => auth.getAccessToken())
  .build();
```

Here `auth` is your application's authentication client. Its method should return a usable token, refreshing it through your identity provider when necessary. The returned token must identify the same user; use a new connection for sign-in or account changes.

Before each reconnect attempt, the SDK reads the retained JWT's `exp` and `iat` claims. It calls the provider when the remaining validity is at most 5% of the token's lifetime, with a minimum margin of 30 seconds. Without `iat`, it uses the 30-second margin. If expiry cannot be read, it calls the provider on every attempt.

A recognized rejection of the retained token forces a refresh on the next attempt. Rejection of a freshly supplied token is terminal. If the provider throws or rejects, the attempt fails and the SDK retries with backoff. A token exchange service outage is also retryable.

Refresh happens before reconnecting, not on a periodic timer while connected. The SDK retains tokens in memory; persistence across page reloads remains the application's responsibility. If your application persists tokens, save the token from both `onConnect` and `onAutomaticReconnect` so that successful reconnects also save refreshed credentials.

#### Method `withPingInterval`

```typescript
class DbConnectionBuilder {
  public withPingInterval(intervalMs: number): DbConnectionBuilder;
}
```

Set how often the connection pings the server to measure [`networkStats`](#field-networkstats), in milliseconds. The first ping is sent as soon as the connection is established. Defaults to `1000`. `0` disables periodic pinging, which leaves `networkStats` `undefined` unless [`ping()`](#method-ping) is called, and turns off the dead-connection check described under [`withPingTimeout`](#method-withpingtimeout). Throws a `RangeError` if `intervalMs` is negative or not an integer.

#### Method `withPingTimeout`

```typescript
class DbConnectionBuilder {
  public withPingTimeout(timeoutMs: number): DbConnectionBuilder;
}
```

Set how long pings may go unanswered before the connection is treated as lost, in milliseconds. Defaults to `10000`. A silently failed network closes the connection with an error once the oldest unanswered ping is older than this, or than a few round-trip timeouts on a slow link, and another ping has been sent since. It reconnects if [`withAutomaticReconnect`](#method-withautomaticreconnect) is set, and disconnects otherwise. The check runs once per ping interval. See [Detecting a Dead Connection](./00300-connection.md#detecting-a-dead-connection). Throws a `RangeError` if `timeoutMs` is not a positive integer.

#### Method `build`

```typescript
class DbConnectionBuilder {
  public build(): DbConnection;
}
```

After configuring the connection and registering callbacks, attempt to open the connection.

### Access tables and reducers

#### Field `db`

```typescript
class DbConnection {
  public db: RemoteTables;
}
```

The `db` field of the `DbConnection` provides access to the subscribed view of the remote database's tables. See [Access the client cache](#access-the-client-cache).

#### Field `reducers`

```typescript
class DbConnection {
  public reducers: RemoteReducers;
}
```

The `reducers` field of the `DbConnection` provides access to reducers exposed by the remote module. See [Observe and invoke reducers](#observe-and-invoke-reducers).

## Interface `DbContext`

```typescript
interface DbContext<
    DbView,
    Reducers,
>
```

[`DbConnection`](#type-dbconnection), [`EventContext`](#type-eventcontext), [`ReducerEventContext`](#type-reducereventcontext), [`SubscriptionEventContext`](#type-subscriptioneventcontext) and [`ErrorContext`](#type-errorcontext) all implement `DbContext`. `DbContext` has fields and methods for inspecting and configuring your connection to the remote database.

The `DbContext` interface is implemented by connections and contexts to _every_ module. This means that its [`DbView`](#field-db) and [`Reducers`](#field-reducers) are generic types.

| Name                                                  | Description                                                  |
| ----------------------------------------------------- | ------------------------------------------------------------ |
| [`db` field](#field-db)                               | Access subscribed rows of tables and register row callbacks. |
| [`reducers` field](#field-reducers)                   | Request reducer invocations and register reducer callbacks.  |
| [`disconnect` method](#method-disconnect)             | End the connection.                                          |
| [Subscribe to queries](#subscribe-to-queries)         | Register subscription queries to receive updates about matching rows. |
| [Read connection metadata](#read-connection-metadata) | Access the connection's `Identity` and `ConnectionId`        |

#### Field `db`

```typescript
interface DbContext {
  db: DbView;
}
```

The `db` field of a `DbContext` provides access to the subscribed view of the remote database's tables. See [Access the client cache](#access-the-client-cache).

#### Field `reducers`

```typescript
interface DbContext {
  reducers: Reducers;
}
```

The `reducers` field of a `DbContext` provides access to reducers exposed by the remote module. See [Observe and invoke reducers](#observe-and-invoke-reducers).

### Method `disconnect`

```typescript
interface DbContext {
  disconnect(): void;
}
```

Close the `DbConnection`. With automatic reconnection enabled, this cancels any scheduled or pending reconnect and fires `onDisconnect` with no error or retry parameters. The connection cannot be restarted; build a new one to connect again.

### Subscribe to queries

| Name                                                    | Description                                                 |
| ------------------------------------------------------- | ----------------------------------------------------------- |
| [`SubscriptionBuilder` type](#type-subscriptionbuilder) | Builder-pattern constructor to register subscribed queries. |
| [`SubscriptionHandle` type](#type-subscriptionhandle)   | Manage an active subscription.                              |

#### Type `SubscriptionBuilder`

```typescript
SubscriptionBuilder;
```

| Name                                                                           | Description                                                     |
| ------------------------------------------------------------------------------ | --------------------------------------------------------------- |
| [`ctx.subscriptionBuilder()` constructor](#constructor-ctxsubscriptionbuilder) | Begin configuring a new subscription.                           |
| [`onApplied` callback](#callback-onapplied)                                    | Register a callback to run when matching rows become available. |
| [`onError` callback](#callback-onerror)                                        | Register a callback to run if the subscription fails.           |
| [`subscribe` method](#method-subscribe)                                        | Finish configuration and subscribe to one or more queries.       |
| [`subscribeToAllTables` method](#method-subscribetoalltables)                  | Convenience method to subscribe to the entire database.         |

##### Constructor `ctx.subscriptionBuilder()`

```typescript
interface DbContext {
  subscriptionBuilder(): SubscriptionBuilder;
}
```

Subscribe to queries by calling `ctx.subscriptionBuilder()` and chaining configuration methods, then calling `.subscribe(queries)`.

##### Callback `onApplied`

```typescript
class SubscriptionBuilder {
  public onApplied(
    callback: (ctx: SubscriptionEventContext) => void
  ): SubscriptionBuilder;
}
```

Register a callback to run when the subscription is applied and the matching rows are inserted into the client cache.

##### Callback `onError`

```typescript
class SubscriptionBuilder {
  public onError(
    callback: (ctx: ErrorContext, error: Error) => void
  ): SubscriptionBuilder;
}
```

Register a callback to run if the subscription is rejected or unexpectedly terminated by the server. This is most frequently caused by passing an invalid query to [`subscribe`](#method-subscribe).

##### Method `subscribe`

```typescript
class SubscriptionBuilder {
  // Subscribe using raw SQL strings
  subscribe(queries: string | string[]): SubscriptionHandle;

  // Subscribe using query builders (recommended)
  subscribe(query: TableRef | TableRef[]): SubscriptionHandle;
}
```

Subscribe to a set of queries. Use [query builders](#query-builder-api) as the default for type-safe, auto-completing queries. Raw SQL strings are also supported for advanced use cases.

```typescript
import { tables } from './module_bindings';

// Query builder (recommended) — type-safe, auto-completing
conn.subscriptionBuilder().subscribe(tables.user);
conn.subscriptionBuilder().subscribe([tables.user, tables.message]);
conn.subscriptionBuilder().subscribe(
  tables.user.where(r => r.online.eq(true))
);
```

For raw SQL subscription syntax, see [the SpacetimeDB SQL Reference](../../00300-resources/00400-sql-reference.md#subscriptions).

##### Method `subscribeToAllTables`

```typescript
class SubscriptionBuilder {
  subscribeToAllTables(): void;
}
```

Subscribe to all rows from all public tables, including public event tables. This method is provided as a convenience for simple clients. The subscription initiated by `subscribeToAllTables` cannot be canceled after it is initiated. You should [`subscribe` to specific queries](#method-subscribe) if you need fine-grained control over the lifecycle of your subscriptions.

## Query Builder API

The TypeScript SDK provides a type-safe query builder as the recommended way to define subscriptions. Query builders give you auto-completion and compile-time type checking.

### The `tables` export

Your generated `module_bindings` exports a `tables` object. Each property on `tables` corresponds to a public table in your module. These table refs serve double duty: they are both table references _and_ query builders.

```typescript
import { tables } from './module_bindings';

// `tables.user` selects all rows from `user`
// `tables.message` selects all rows from `message`
```

### Building queries with `where`

Call `.where()` on a table ref to add a filter. The predicate function receives a row expression with typed column accessors:

```typescript
// All users
tables.user

// Online users only
tables.user.where(r => r.online.eq(true))

// Users with a specific name
tables.user.where(r => r.name.eq('Alice'))
```

### Column operators

Each column accessor on the row expression supports the following comparison operators:

| Operator | Description              | Example                          |
| -------- | ------------------------ | -------------------------------- |
| `eq`     | Equal to                 | `r.online.eq(true)`              |
| `ne`     | Not equal to             | `r.name.ne('Anonymous')`         |
| `lt`     | Less than                | `r.age.lt(18)`                   |
| `lte`    | Less than or equal to    | `r.level.lte(5)`                 |
| `gt`     | Greater than             | `r.score.gt(100)`                |
| `gte`    | Greater than or equal to | `r.requiredLevel.gte(10)`        |

### Boolean combinators

Combine multiple conditions using instance methods or standalone functions:

```typescript
// Instance methods — chain on a boolean expression
tables.user.where(r => r.age.gte(18).and(r.age.lt(65)))
tables.user.where(r => r.online.eq(true).or(r.name.eq('Admin')))
tables.user.where(r => r.online.eq(true).not())

// Standalone functions — useful for combining many conditions
import { and, or, not } from './module_bindings';

tables.user.where(r => and(r.age.gte(18), r.age.lt(65)))
tables.user.where(r => or(r.online.eq(true), r.name.eq('Admin')))
tables.user.where(r => not(r.online.eq(true)))
```

### Semijoins

Semijoins match rows across two tables and return rows from one side:

- `leftSemijoin(...)` returns rows from the left side that match at least one row on the right.
- `rightSemijoin(...)` returns rows from the right side that match at least one row on the left.
- The join predicate is built from indexed row expressions and should compare indexed columns.
- Filters before a semijoin apply to the pre-join source side. Filters after a semijoin apply to the returned side.

```typescript
const leftSide = tables.player
  .where(p => p.score.gte(1000))
  .leftSemijoin(tables.playerLevel, (p, pl) => p.id.eq(pl.playerId))
  .where(p => p.online.eq(true));

const rightSide = tables.player
  .where(p => p.score.gte(1000))
  .rightSemijoin(tables.playerLevel, (p, pl) => p.id.eq(pl.playerId))
  .where(pl => pl.level.gte(10));
```

### Using query builders with subscriptions

Query builders can be passed directly to `subscribe`:

```typescript
import { tables } from './module_bindings';

// Subscribe to a single table (all rows)
conn.subscriptionBuilder().subscribe(tables.user);

// Subscribe to a filtered query
conn.subscriptionBuilder().subscribe(
  tables.user.where(r => r.online.eq(true))
);

// Subscribe to multiple queries
conn.subscriptionBuilder().subscribe([
  tables.user,
  tables.message,
]);
```

#### Type `SubscriptionHandle`

```typescript
SubscriptionHandle;
```

A `SubscriptionHandle` represents a subscribed query or a group of subscribed queries.

The `SubscriptionHandle` does not contain or provide access to the subscribed rows. Subscribed rows of all subscriptions by a connection are contained within that connection's [`ctx.db`](#field-db). See [Access the client cache](#access-the-client-cache).

| Name                                                | Description                                                                                                      |
| --------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------- |
| [`isEnded` method](#method-isended)                 | Determine whether the subscription has ended.                                                                    |
| [`isActive` method](#method-isactive)               | Determine whether the subscription is active and its matching rows are present in the client cache.              |
| [`unsubscribe` method](#method-unsubscribe)         | Discard a subscription.                                                                                          |
| [`unsubscribeThen` method](#method-unsubscribethen) | Discard a subscription, and register a callback to run when its matching rows are removed from the client cache. |

##### Method `isEnded`

```typescript
class SubscriptionHandle {
  public isEnded(): boolean;
}
```

Returns true if this subscription has been terminated due to an unsubscribe call or an error.

##### Method `isActive`

```typescript
class SubscriptionHandle {
  public isActive(): boolean;
}
```

Returns true if this subscription has been applied and has not yet been unsubscribed.

##### Method `unsubscribe`

```typescript
class SubscriptionHandle {
  public unsubscribe(): void;
}
```

Terminate this subscription, causing matching rows to be removed from the client cache. Any rows removed from the client cache this way will have [`onDelete` callbacks](#callback-ondelete) run for them.

Unsubscribing is an asynchronous operation. Matching rows are not removed from the client cache immediately. Use [`unsubscribeThen`](#method-unsubscribethen) to run a callback once the unsubscribe operation is completed.

Throws an error if the subscription has already ended, either due to a previous call to `unsubscribe` or [`unsubscribeThen`](#method-unsubscribethen), or due to an error.

##### Method `unsubscribeThen`

```typescript
class SubscriptionHandle {
  public unsubscribeThen(onEnd: (ctx: SubscriptionEventContext) => void): void;
}
```

Terminate this subscription, and run the `onEnd` callback when the subscription is ended and its matching rows are removed from the client cache. Any rows removed from the client cache this way will have [`onDelete` callbacks](#callback-ondelete) run for them.

Returns an error if the subscription has already ended, either due to a previous call to [`unsubscribe`](#method-unsubscribe) or `unsubscribeThen`, or due to an error.

### Read connection metadata

#### Field `isActive`

```typescript
interface DbContext {
  isActive: boolean;
}
```

Whether the connection is currently active. With automatic reconnection enabled, this remains `false` until the server's initial connection message arrives, and becomes `false` again during an outage. It does not indicate whether subscriptions have finished applying.

#### Field `isReconnecting`

```typescript
class DbConnection {
  readonly isReconnecting: boolean;
}
```

`true` after losing an established connection while the SDK is waiting for or attempting a reconnect. It is `false` during the initial connection, after a successful reconnect, and after the connection ends. This field is on `DbConnection`, not the general `DbContext` interface.

#### Field `networkStats`

```typescript
class DbConnection {
  readonly networkStats: NetworkStats | undefined;
}

type NetworkStats = Readonly<{
  rtt: number;
  rttLatest: number;
  rttMin: number;
  jitter: number;
  serverNow: Timestamp;
  serverTimeLatest: Timestamp;
  pongWait: number;
}>;
```

A snapshot of the connection's network statistics, measured by periodically pinging the server. Durations are in milliseconds. `undefined` until the first ping is answered and after the connection closes. When periodic pings are disabled, a reply to an explicit [`ping()`](#method-ping) still updates the stats. Each access returns a fresh snapshot. `serverNow` estimates the server's current time on the same clock as a reducer's `ctx.timestamp`; it adjusts gradually and never goes backwards. See [Connection Metrics](./00300-connection.md#connection-metrics) for what each field means.

#### Method `ping`

```typescript
class DbConnection {
  ping(): Promise<PingResult>;
}

type PingResult = Readonly<{
  rtt: number;
  roundTrip: number;
  serverHold: number;
  serverReceiveTime: Timestamp;
  sentAt: number;
  receivedAt: number;
}>;
```

Send a single ping now and resolve with the timings from its reply. `rtt` is `roundTrip - serverHold`, floored at zero; durations are in milliseconds, and `sentAt` and `receivedAt` are `performance.now()` readings. The sample also feeds [`networkStats`](#field-networkstats), and this works even with periodic pinging disabled. Rejects if the connection isn't established, including during an automatic reconnect, or if it closes before the reply arrives.

## Type `EventContext`

```typescript
EventContext;
```

An `EventContext` is a [`DbContext`](#interface-dbcontext) augmented with a field [`event: Event`](#type-event). `EventContext`s are passed as the first argument to row callbacks [`onInsert`](#callback-oninsert), [`onDelete`](#callback-ondelete) and [`onUpdate`](#callback-onupdate).

| Name                                | Description                                                   |
| ----------------------------------- | ------------------------------------------------------------- |
| [`event` field](#field-event)       | Enum describing the cause of the current row callback.        |
| [`db` field](#field-db)             | Provides access to the client cache.                          |
| [`reducers` field](#field-reducers) | Allows requesting reducers run on the remote database.        |
| [`Event` type](#type-event)         | Possible events which can cause a row callback to be invoked. |

### Field `event`

```typescript
class EventContext {
  public event: Event<Reducer>;
}
/* other fields */
```

The [`Event`](#type-event) contained in the `EventContext` describes what happened to cause the current row callback to be invoked.

### Field `db`

```typescript
class EventContext {
  public db: RemoteTables;
}
```

The `db` field of the context provides access to the subscribed view of the remote database's tables. See [Access the client cache](#access-the-client-cache).

### Field `reducers`

```typescript
class EventContext {
  public reducers: RemoteReducers;
}
```

The `reducers` field of the context provides access to reducers exposed by the remote module. See [Observe and invoke reducers](#observe-and-invoke-reducers).

### Type `Event`

```typescript
type Event<Reducer> =
  | { tag: 'Reducer'; value: ReducerEvent<Reducer> }
  | { tag: 'SubscribeApplied' }
  | { tag: 'UnsubscribeApplied' }
  | { tag: 'Error'; value: Error }
  | { tag: 'Transaction' };
```

| Name                                                        | Description                                                                                                                             |
| ----------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------- |
| [`Reducer` variant](#variant-reducer)                       | A reducer ran in the remote database.                                                                                                   |
| [`SubscribeApplied` variant](#variant-subscribeapplied)     | A new subscription was applied to the client cache.                                                                                     |
| [`UnsubscribeApplied` variant](#variant-unsubscribeapplied) | A previous subscription was removed from the client cache after a call to [`unsubscribe`](#method-unsubscribe).                         |
| [`Error` variant](#variant-error)                           | A previous subscription was removed from the client cache due to an error.                                                              |
| [`Transaction` variant](#variant-transaction)        | A transaction ran in the remote database, but was not attributed to a known reducer.                                                    |
| [`ReducerEvent` type](#type-reducerevent)                   | Metadata about a reducer run. Contained in [`Event::Reducer`](#variant-reducer) and [`ReducerEventContext`](#type-reducereventcontext). |
| [`UpdateStatus` type](#type-updatestatus)                   | Completion status of a reducer run.                                                                                                     |
| [`Reducer` type](#type-reducer)                             | Module-specific generated enum with a variant for each reducer defined by the module.                                                   |

#### Variant `Reducer`

```typescript
{
  tag: 'Reducer';
  value: ReducerEvent<Reducer>;
}
```

Event when we are notified that a reducer ran in the remote database. The [`ReducerEvent`](#type-reducerevent) contains metadata about the reducer run, including its arguments and termination status(#type-updatestatus).

This event is passed to row callbacks resulting from modifications by the reducer.

#### Variant `SubscribeApplied`

```typescript
{
  tag: 'SubscribeApplied';
}
```

Event when our subscription is applied and its rows are inserted into the client cache.

This event is passed to [row `onInsert` callbacks](#callback-oninsert) resulting from the new subscription.

#### Variant `UnsubscribeApplied`

```typescript
{
  tag: 'UnsubscribeApplied';
}
```

Event when our subscription is removed after a call to [`SubscriptionHandle.unsubscribe`](#method-unsubscribe) or [`SubscriptionHandle.unsubscribeThen`](#method-unsubscribethen) and its matching rows are deleted from the client cache.

This event is passed to [row `onDelete` callbacks](#callback-ondelete) resulting from the subscription ending.

#### Variant `Error`

```typescript
{
  tag: 'Error';
  value: Error;
}
```

Event when a subscription ends unexpectedly due to an error.

This event is passed to [row `onDelete` callbacks](#callback-ondelete) resulting from the subscription ending.

#### Variant `Transaction`

```typescript
{
  tag: 'Transaction';
}
```

Event when we are notified of a transaction in the remote database which we cannot associate with a known reducer. This may be an ad-hoc SQL query or a reducer for which we do not have bindings.

This event is passed to [row callbacks](#callback-oninsert) resulting from modifications by the transaction.

### Type `ReducerEvent`

A `ReducerEvent` contains metadata about a reducer run.

```typescript
type ReducerEvent<Reducer> = {
  /**
   * The time when the reducer started running.
   */
  timestamp: Timestamp;

  /**
   * Whether the reducer committed, was aborted due to insufficient energy, or failed with an error message.
   */
  status: UpdateStatus;

  /**
   * The identity of the caller.
   * TODO: Revise these to reflect the forthcoming Identity proposal.
   */
  callerIdentity: Identity;

  /**
   * The connection ID of the caller.
   *
   * May be `null`, e.g. for scheduled reducers.
   */
  callerConnectionId?: ConnectionId;

  /**
   * The amount of energy consumed by the reducer run, in eV.
   * (Not literal eV, but our SpacetimeDB energy unit eV.)
   * May be present or undefined at the implementor's discretion;
   * future work may determine an interface for module developers
   * to request this value be published or hidden.
   */
  energyConsumed?: bigint;

  /**
   * The `Reducer` enum defined by the `moduleBindings`, which encodes which reducer ran and its arguments.
   */
  reducer: Reducer;
};
```

### Type `UpdateStatus`

```typescript
type UpdateStatus =
  | { tag: 'Committed'; value: __DatabaseUpdate }
  | { tag: 'Failed'; value: string }
  | { tag: 'OutOfEnergy' };
```

| Name                                          | Description                                         |
| --------------------------------------------- | --------------------------------------------------- |
| [`Committed` variant](#variant-committed)     | The reducer ran successfully.                       |
| [`Failed` variant](#variant-failed)           | The reducer errored.                                |
| [`OutOfEnergy` variant](#variant-outofenergy) | The reducer was aborted due to insufficient energy. |

#### Variant `Committed`

```typescript
{
  tag: 'Committed';
}
```

The reducer returned successfully and its changes were committed into the database state. An [`Event` with `tag: 'Reducer'`](#variant-reducer) passed to a row callback must have this status in its [`ReducerEvent`](#type-reducerevent).

#### Variant `Failed`

```typescript
{
  tag: 'Failed';
  value: string;
}
```

The reducer returned an error, panicked, or threw an exception. The `value` is the stringified error message. Formatting of the error message is unstable and subject to change, so clients should use it only as a human-readable diagnostic, and in particular should not attempt to parse the message.

#### Variant `OutOfEnergy`

```typescript
{
  tag: 'OutOfEnergy';
}
```

The reducer was aborted due to insufficient energy balance of the module owner.

### Type `Reducer`

```typescript
type Reducer =
  | { name: 'ReducerA'; args: ReducerA }
  | { name: 'ReducerB'; args: ReducerB }
```

The module bindings contains a type `Reducer` with a variant for each reducer defined by the module. Each variant has a field `args` containing the arguments to the reducer.

## Type `ReducerEventContext`

A `ReducerEventContext` is a [`DbContext`](#interface-dbcontext) augmented with a field [`event: ReducerEvent`](#type-reducerevent). `ReducerEventContext`s are passed as the first argument to [reducer callbacks](#observe-and-invoke-reducers).

| Name                                | Description                                                       |
| ----------------------------------- | ----------------------------------------------------------------- |
| [`event` field](#field-event)       | [`ReducerEvent`](#type-reducerevent) containing reducer metadata. |
| [`db` field](#field-db)             | Provides access to the client cache.                              |
| [`reducers` field](#field-reducers) | Allows requesting reducers run on the remote database.            |

### Field `event`

```typescript
class ReducerEventContext {
  public event: ReducerEvent<Reducer>;
}
```

The [`ReducerEvent`](#type-reducerevent) contained in the `ReducerEventContext` has metadata about the reducer which ran.

### Field `db`

```typescript
class ReducerEventContext {
  public db: RemoteTables;
}
```

The `db` field of the context provides access to the subscribed view of the remote database's tables. See [Access the client cache](#access-the-client-cache).

### Field `reducers`

```typescript
class ReducerEventContext {
  public reducers: RemoteReducers;
}
```

The `reducers` field of the context provides access to reducers exposed by the remote module. See [Observe and invoke reducers](#observe-and-invoke-reducers).

## Type `SubscriptionEventContext`

A `SubscriptionEventContext` is a [`DbContext`](#interface-dbcontext). Unlike the other context types, `SubscriptionEventContext` doesn't have an `event` field. `SubscriptionEventContext`s are passed to subscription [`onApplied`](#callback-onapplied) and [`unsubscribeThen`](#method-unsubscribethen) callbacks.

| Name                                | Description                                            |
| ----------------------------------- | ------------------------------------------------------ |
| [`db` field](#field-db)             | Provides access to the client cache.                   |
| [`reducers` field](#field-reducers) | Allows requesting reducers run on the remote database. |

### Field `db`

```typescript
class SubscriptionEventContext {
  public db: RemoteTables;
}
```

The `db` field of the context provides access to the subscribed view of the remote database's tables. See [Access the client cache](#access-the-client-cache).

### Field `reducers`

```typescript
class SubscriptionEventContext {
  public reducers: RemoteReducers;
}
```

The `reducers` field of the context provides access to reducers exposed by the remote module. See [Observe and invoke reducers](#observe-and-invoke-reducers).

## Type `ErrorContext`

An `ErrorContext` is a [`DbContext`](#interface-dbcontext) augmented with a field `event: Error`. `ErrorContext`s are to connections' [`onDisconnect`](#callback-ondisconnect) and [`onConnectError`](#callback-onconnecterror) callbacks, and to subscriptions' [`onError`](#callback-onerror) callbacks.

| Name                                | Description                                            |
| ----------------------------------- | ------------------------------------------------------ |
| [`event` field](#field-event)       | The error which caused the current error callback.     |
| [`db` field](#field-db)             | Provides access to the client cache.                   |
| [`reducers` field](#field-reducers) | Allows requesting reducers run on the remote database. |

### Field `event`

```typescript
class ErrorContext {
  public event: Error;
}
```

### Field `db`

```typescript
class ErrorContext {
  public db: RemoteTables;
}
```

The `db` field of the context provides access to the subscribed view of the remote database's tables. See [Access the client cache](#access-the-client-cache).

### Field `reducers`

```typescript
class ErrorContext {
  public reducers: RemoteReducers;
}
```

The `reducers` field of the context provides access to reducers exposed by the remote module. See [Observe and invoke reducers](#observe-and-invoke-reducers).

## Access the client cache

All [`DbContext`](#interface-dbcontext) implementors, including [`DbConnection`](#type-dbconnection) and [`EventContext`](#type-eventcontext), have fields `.db`, which in turn has methods for accessing tables and views in the client cache.

Each table or view defined by a module has an accessor method, whose name is the table or view name converted to `camelCase`, on this `.db` field. The accessor methods return table handles. Table handles have methods for [accessing rows](#accessing-rows) and [registering `onInsert`](#callback-oninsert) and [`onDelete` callbacks](#callback-ondelete). Handles with a known primary key also expose [`onUpdate` callbacks](#callback-onupdate). Table handles also offer the ability to find subscribed rows by unique index.

| Name                                                   | Description                                                                      |
| ------------------------------------------------------ | -------------------------------------------------------------------------------- |
| [Accessing rows](#accessing-rows)                      | Iterate over or count subscribed rows.                                           |
| [`onInsert` callback](#callback-oninsert)              | Register a function to run when a row is added to the client cache.              |
| [`onDelete` callback](#callback-ondelete)              | Register a function to run when a row is removed from the client cache.          |
| [`onUpdate` callback](#callback-onupdate)              | Register a function to run when a subscribed row is replaced with a new version. |
| [Unique index access](#unique-constraint-index-access) | Seek a subscribed row by the value in its unique or primary key column.          |
| [BTree index access](#btree-index-access)              | Not supported.                                                                   |

### Accessing rows

#### Method `count`

```typescript
class TableHandle {
  public count(): bigint;
}
```

Returns the number of rows of this table resident in the client cache, i.e. the total number which match any subscribed query.

#### Method `iter`

```typescript
class TableHandle {
  public iter(): Iterable<Row>;
}
```

An iterator over all the subscribed rows in the client cache, i.e. those which match any subscribed query.

The `Row` type will be an autogenerated type which matches the row type defined by the module.

### Callback `onInsert`

```typescript
class TableHandle {
  public onInsert(callback: (ctx: EventContext, row: Row) => void): void;

  public removeOnInsert(callback: (ctx: EventContext, row: Row) => void): void;
}
```

The `onInsert` callback runs whenever a new row is inserted into the client cache, either when applying a subscription or being notified of a transaction. The passed [`EventContext`](#type-eventcontext) contains an [`Event`](#type-event) which can identify the change which caused the insertion, and also allows the callback to interact with the connection, inspect the client cache and invoke reducers.

The `Row` type will be an autogenerated type which matches the row type defined by the module.

`removeOnInsert` may be used to un-register a previously-registered `onInsert` callback.

### Callback `onDelete`

```typescript
class TableHandle {
  public onDelete(callback: (ctx: EventContext, row: Row) => void): void;

  public removeOnDelete(callback: (ctx: EventContext, row: Row) => void): void;
}
```

The `onDelete` callback runs whenever a previously-resident row is deleted from the client cache.

The `Row` type will be an autogenerated type which matches the row type defined by the module.

`removeOnDelete` may be used to un-register a previously-registered `onDelete` callback.

### Callback `onUpdate`

```typescript
class TableHandle {
  public onUpdate(
    callback: (ctx: EventContext, old: Row, new: Row) => void
  ): void;

  public removeOnUpdate(
    callback: (ctx: EventContext, old: Row, new: Row) => void
  ): void;
}
```

The `onUpdate` callback runs whenever an already-resident row in the client cache is updated, i.e. replaced with a new row that has the same primary key.

Only handles with a declared primary key expose `onUpdate` callbacks. Handles for tables or views without a primary key will not have `onUpdate` or `removeOnUpdate` methods. TypeScript view handles expose `onUpdate` callbacks when the returned row type has exactly one column marked with `.primaryKey()`.

The `Row` type will be an autogenerated type which matches the row type defined by the module. Its field names are the module's column names converted to camelCase, so a column declared `trip_id` appears as `tripId`.

`removeOnUpdate` may be used to un-register a previously-registered `onUpdate` callback.

### Unique constraint index access

For each unique constraint on a table, its table handle has a field whose name is the unique column name. This field is a unique index handle. The unique index handle has a method `.find(desiredValue: Col) -> Row | undefined`, where `Col` is the type of the column, and `Row` the type of rows. If a row with `desiredValue` in the unique column is resident in the client cache, `.find` returns it.

### BTree index access

The SpacetimeDB TypeScript client SDK does not support non-unique BTree indexes.

## Observe and invoke reducers

All [`DbContext`](#interface-dbcontext) implementors, including [`DbConnection`](#type-dbconnection) and [`EventContext`](#type-eventcontext), have fields `.reducers`, which in turn has methods for invoking reducers defined by the module and registering callbacks on it.

Each reducer defined by the module has three methods on the `.reducers`:

- An invoke method, whose name is the reducer's name converted to camel case, like `setName`. This requests that the module run the reducer. It returns a `Promise<void>` which rejects with `SenderError` if the reducer fails, so `await` it in a `try`/`catch` to handle errors.
- A callback registration method, whose name is prefixed with `on`, like `onSetName`. This registers a callback to run whenever we are notified that the reducer ran, including successfully committed runs and runs we requested which failed. This method returns a callback id, which can be passed to the callback remove method.
- A callback remove method, whose name is prefixed with `removeOn`, like `removeOnSetName`. This cancels a callback previously registered via the callback registration method.

For example:

```typescript
try {
  await conn.reducers.setName({ name: newName });
} catch (err) {
  if (err instanceof SenderError) {
    console.log(`You made an error: ${err}`);
  } else if (err instanceof InternalError) {
    console.log(`The server had an error: ${err}`);
  }
}
```

## React Integration

The SpacetimeDB TypeScript SDK includes React bindings under the `spacetimedb/react` subpath. These bindings provide a `SpacetimeDBProvider` component and hooks for easily integrating SpacetimeDB into React applications.

The React integration is fully compatible with React StrictMode and correctly handles the double-mount behavior (only one WebSocket connection is created).

The React provider enables core automatic reconnection. After an established connection drops, it retains the same `DbConnection` and reflects its lifecycle events in provider state. `useSpacetimeDB().isActive` is `false` during the outage; `useTable` reports `isReady` as `false` until its subscription applies again. Cached rows can remain visible while stale, so use these flags for a connection-status indicator.

The shared connection manager still creates a replacement connection when the core SDK reports that it will not retry, including initial connection failures. Those replacements use the manager's existing exponential backoff. Each replacement is a new `DbConnection`, so its first successful connection fires `onConnect`. Recovery within the same object fires `onAutomaticReconnect`. Calling `disconnect()` explicitly prevents this recovery.

Pass `withTokenProvider` on the provider's builder when your credentials expire. Keep the builder stable across renders, as in the example below.

| Name                                                        | Description                                               |
| ----------------------------------------------------------- | --------------------------------------------------------- |
| [`SpacetimeDBProvider` component](#component-spacetimedbprovider) | Context provider that manages the database connection.    |
| [`useSpacetimeDB` hook](#hook-usespacetimedb)               | Access the connection and connection state.               |
| [`useTable` hook](#hook-usetable)                           | Subscribe to table data with automatic re-renders.        |
| [`useReducer` hook](#hook-usereducer)                       | Call reducers from components.                            |

### Component `SpacetimeDBProvider`

```tsx
import { SpacetimeDBProvider } from 'spacetimedb/react';
```

Wrap your application with `SpacetimeDBProvider` to provide connection context to child components. Pass a configured `DbConnectionBuilder` (without calling `.build()`).

```tsx
import { DbConnection, tables } from './module_bindings';
import { SpacetimeDBProvider } from 'spacetimedb/react';

const connectionBuilder = DbConnection.builder()
  .withUri('ws://localhost:3000')
  .withDatabaseName('my-module')
  .onConnect((conn, identity, token) => {
    console.log('Connected:', identity.toHexString());
    conn.subscriptionBuilder().subscribe(tables.player);
  })
  .onAutomaticReconnect(() => console.log('Reconnected'))
  .onDisconnect(() => console.log('Disconnected'));

function App() {
  return (
    <SpacetimeDBProvider connectionBuilder={connectionBuilder}>
      <MyComponent />
    </SpacetimeDBProvider>
  );
}
```

### Hook `useSpacetimeDB`

```tsx
import { useSpacetimeDB } from 'spacetimedb/react';

function useSpacetimeDB<DbConnection>(): {
  isActive: boolean;
  identity?: Identity;
  token?: string;
  connectionId: ConnectionId;
  connectionError?: Error;
  getConnection(): DbConnection | null;
};
```

Returns the current connection state and a function to access the connection. The hook re-renders the component when the connection state changes.

```tsx
function MyComponent() {
  const { isActive, identity, getConnection } = useSpacetimeDB<DbConnection>();
  const conn = getConnection();

  if (!isActive) {
    return <div>Connecting...</div>;
  }

  return (
    <div>
      <p>Connected as: {identity?.toHexString()}</p>
      <button onClick={() => conn?.reducers.createPlayer({ name: 'Alice' })}>
        Create Player
      </button>
    </div>
  );
}
```

### Hook `useTable`

```tsx
import { useTable } from 'spacetimedb/react';

function useTable<TableDef extends UntypedTableDef>(
  query: Query<TableDef>,
  callbacks?: UseTableCallbacks<RowType<TableDef>>
): [readonly RowType<TableDef>[], boolean];
```

Subscribe to a table or filtered query and receive automatic re-renders when rows change. Returns a tuple of `[rows, isReady]`.

```tsx
import { tables } from './module_bindings';

function PlayerList() {
  const [players, isReady] = useTable(tables.player);

  if (!isReady) {
    return <div>Loading players...</div>;
  }

  return (
    <ul>
      {players.map(player => (
        <li key={player.id}>{player.name}</li>
      ))}
    </ul>
  );
}
```

### Hook `useReducer`

```tsx
import { useReducer } from 'spacetimedb/react';
import { reducers } from './module_bindings';

const createPlayer = useReducer(reducers.createPlayer);
createPlayer({ name: 'Alice' });
```

`useReducer` returns a function that calls the generated reducer. Calls made before the connection is ready are queued and flushed once the connection is established.

## Identify a client

### Type `Identity`

```typescript
Identity
```

A unique public identifier for a client connected to a database.

### Type `ConnectionId`

```typescript
ConnectionId
```

An opaque identifier for a client connection to a database, intended to differentiate between connections from the same [`Identity`](#type-identity).

## Framework Integrations

The SpacetimeDB TypeScript SDK includes built-in integrations for React, SolidJS, Vue, Svelte, and Angular.

React, Solid, and Svelte use the shared connection manager, which enables automatic reconnection on their builders. Vue and Angular build connections directly: add `.withAutomaticReconnect()` to the builder passed to their provider. All integrations accept `.withTokenProvider(...)` on that builder. These settings belong on the builder, not on individual table hooks. All providers update their connection state after both `onConnect` and `onAutomaticReconnect`.

Use `onConnect` for initialization that should run once per connection object, including manual subscription and row-listener registration. Use `onAutomaticReconnect` for application work needed after recovery. Table hooks manage their own subscriptions; you do not need to subscribe again from either callback when using those hooks.

For example, configure a Vue or Angular connection builder with:

```typescript
const connectionBuilder = DbConnection.builder()
  .withUri('http://localhost:3000')
  .withDatabaseName('my-database')
  .withAutomaticReconnect();
```

For expiring credentials, obtain the initial token with your auth client, then add `.withToken(initialToken).withTokenProvider(() => auth.getAccessToken())`. See [token refresh](#method-withtokenprovider) for when the provider runs.

### React

```typescript
import { SpacetimeDBProvider, useSpacetimeDB, useTable, useReducer } from 'spacetimedb/react';
```

#### `SpacetimeDBProvider`

Wrap your app in `SpacetimeDBProvider` to provide the SpacetimeDB connection to all child components. Pass a configured `DbConnectionBuilder` (without calling `.build()`):

```tsx
import { SpacetimeDBProvider } from 'spacetimedb/react';
import { DbConnection } from './module_bindings';

const connectionBuilder = DbConnection.builder()
  .withUri('wss://maincloud.spacetimedb.com')
  .withDatabaseName('my_module')
  .onConnect((conn, identity, token) => {
    console.log('Connected:', identity.toHexString());
    conn.subscriptionBuilder().subscribeToAllTables();
  })
  .onAutomaticReconnect(() => console.log('Reconnected'))
  .onDisconnect(() => console.log('Disconnected'));

function Root() {
  return (
    <SpacetimeDBProvider connectionBuilder={connectionBuilder}>
      <App />
    </SpacetimeDBProvider>
  );
}
```

#### `useSpacetimeDB()`

Returns the current connection state and a `getConnection()` function for accessing the provider-managed `DbConnection`:

```tsx
const { isActive, identity, token, getConnection } = useSpacetimeDB<DbConnection>();
const conn = getConnection();
```

#### `useTable(query, callbacks?)`

Subscribe to a table or filtered query and return a reactive array of rows:

```tsx
import { useTable } from 'spacetimedb/react';
import { tables } from './module_bindings';

// Subscribe to all users
const [users, isReady] = useTable(tables.user);

// Subscribe with a filter
const [onlineUsers, isReady] = useTable(
  tables.user.where(r => r.online.eq(true))
);

// Subscribe with callbacks
const [onlineUsers, isReady] = useTable(
  tables.user.where(r => r.online.eq(true)),
  {
    onInsert: (user) => console.log('User connected:', user.name),
    onDelete: (user) => console.log('User disconnected:', user.name),
    onUpdate: (oldUser, newUser) => console.log('User updated:', newUser.name),
  }
);
```

Returns a tuple of `[rows, isReady]` where `rows` is a `readonly Row[]` and `isReady` is a `boolean` indicating whether the subscription has been applied.

#### `useReducer(reducer)`

Returns a function to call a reducer:

```tsx
import { useReducer } from 'spacetimedb/react';
import { reducers } from './module_bindings';

const sendMessage = useReducer(reducers.sendMessage);
sendMessage({ text: 'Hello!' });
```

### SolidJS

```typescript
import { SpacetimeDBProvider, useSpacetimeDB, useTable, useReducer, useProcedure } from 'spacetimedb/solid';
```

The SolidJS integration provides primitives that use Solid's fine-grained reactivity. `useTable` takes a getter function so queries can depend on signals, and returns `[readonly Row[], () => boolean]`:

```tsx
import { For, Show, createSignal } from 'solid-js';
import { useTable, useReducer } from 'spacetimedb/solid';
import { reducers, tables } from './module_bindings';

const [onlineOnly, setOnlineOnly] = createSignal(false);

const [users, isReady] = useTable(
  () => onlineOnly()
    ? tables.user.where(r => r.online.eq(true))
    : tables.user,
  {
    onInsert: user => console.log('User connected:', user.name),
    onDelete: user => console.log('User disconnected:', user.name),
    enabled: () => true,
  }
);

const sendMessage = useReducer(reducers.sendMessage);

<Show when={isReady()} fallback={<div>Loading users...</div>}>
  <button onClick={() => sendMessage({ text: 'Hello!' })}>Send</button>
  <button onClick={() => setOnlineOnly(value => !value)}>Toggle online</button>
  <For each={users}>{user => <div>{user.name}</div>}</For>
</Show>
```

`useReducer` and `useProcedure` queue calls made before the connection is ready and flush them once connected.

### Vue

```typescript
import { SpacetimeDBProvider, useSpacetimeDB, useTable, useReducer } from 'spacetimedb/vue';
```

The Vue integration provides the same hooks as React. `useTable` returns `[DeepReadonly<Ref<readonly Row[]>>, DeepReadonly<Ref<boolean>>]` for Vue's reactivity system:

```vue
<script setup lang="ts">
import { useTable } from 'spacetimedb/vue';
import { tables } from './module_bindings';

const [users, isReady] = useTable(tables.user);
const [onlineUsers] = useTable(
  tables.user.where(r => r.online.eq(true))
);
</script>

<template>
  <div v-if="isReady">
    <div v-for="user in users" :key="user.identity.toHexString()">
      {{ user.name }}
    </div>
  </div>
</template>
```

### Svelte

```typescript
import { SpacetimeDBProvider, useSpacetimeDB, useTable, useReducer } from 'spacetimedb/svelte';
```

The Svelte integration provides the same hooks as React. `useTable` returns `[Readable<readonly Row[]>, Readable<boolean>]` using Svelte stores:

```svelte
<script lang="ts">
import { useTable } from 'spacetimedb/svelte';
import { tables } from './module_bindings';

const [users, isReady] = useTable(tables.user);
const [onlineUsers] = useTable(
  tables.user.where(r => r.online.eq(true))
);
</script>

{#if $isReady}
  {#each $users as user}
    <div>{user.name}</div>
  {/each}
{/if}
```
