---
title: C# Reference
toc_max_heading_level: 6
slug: /clients/c-sharp
---


The SpacetimeDB client for C# contains all the tools you need to build native clients for SpacetimeDB modules using C#.

## Server module quick reference

If you are **writing a SpacetimeDB module** (tables and reducers), use these patterns:

- **Module class**: `public static partial class Module`
- **Tables**: `[SpacetimeDB.Table(Accessor = "TableName", Public = true)]` on `partial struct` (or `partial class`) — `Accessor` controls generated API names, and canonical SQL names are derived unless `Name` is explicitly set
- **Primary key**: Define `[SpacetimeDB.PrimaryKey]` on one column when you need key-based lookups or updates
- **Reducers**: `[SpacetimeDB.Reducer]` on static methods with `ReducerContext ctx` as first parameter
- **Required**: `using SpacetimeDB;` and `partial` on all table structs and the Module class
- **Index**: Always use `SpacetimeDB.Index.BTree` (never bare `Index`). Bare `Index` is ambiguous with `System.Index`. For multi-column: `Columns = new[] { nameof(Col1), nameof(Col2) }`, not collection expressions `[nameof(X)]`
- **Sum types**: Use `TaggedEnum<(VariantA A, VariantB B)>` with `partial record`, not `partial class`
- **Scheduled tables**: `ScheduledAt` should reference a field of type `ScheduleAt` in the schedule table

See [Tables](/tables), [Reducers](/functions/reducers), and [Column Types](/tables/column-types) for full server-side documentation. The rest of this page covers the **client SDK** (connections, subscriptions, callbacks).

---

Before diving into the reference, you may want to review:

- [Generating Client Bindings](./00200-codegen.md) - How to generate C# bindings from your module
- [Connecting to SpacetimeDB](./00300-connection.md) - Establishing and managing connections (important: C# requires manual connection advancement!)
- [SDK API Reference](./00400-sdk-api.md) - Core concepts that apply across all SDKs

| Name                                                              | Description                                                                                             |
| ----------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------- |
| [Project setup](#project-setup)                                   | Configure a C# project to use the SpacetimeDB C# client SDK.                                            |
| [Generate module bindings](#generate-module-bindings)             | Use the SpacetimeDB CLI to generate module-specific types and interfaces.                               |
| [`DbConnection` type](#type-dbconnection)                         | A connection to a remote database.                                                                      |
| [`IDbContext` interface](#interface-idbcontext)                   | Methods for interacting with the remote database.                                                       |
| [`EventContext` type](#type-eventcontext)                         | Implements [`IDbContext`](#interface-idbcontext) for [row callbacks](#callback-oninsert).               |
| [`ReducerEventContext` type](#type-reducereventcontext)           | Implements [`IDbContext`](#interface-idbcontext) for [reducer callbacks](#observe-and-invoke-reducers). |
| [`SubscriptionEventContext` type](#type-subscriptioneventcontext) | Implements [`IDbContext`](#interface-idbcontext) for [subscription callbacks](#subscribe-to-queries).   |
| [`ErrorContext` type](#type-errorcontext)                         | Implements [`IDbContext`](#interface-idbcontext) for subscription error callbacks.                      |
| [Query Builder API](#query-builder-api)                           | Type-safe query builder for typed subscription queries.                                                  |
| [Access the client cache](#access-the-client-cache)               | Access to your local view of the database.                                                              |
| [Observe and invoke reducers](#observe-and-invoke-reducers)       | Send requests to the database to run reducers, and register callbacks to run when notified of reducers. |
| [Identify a client](#identify-a-client)                           | Types for identifying users and client connections.                                                     |

## Project setup

### Using the `dotnet` CLI tool

If you would like to create a console application using .NET, you can create a new project using `dotnet new console` and add the SpacetimeDB SDK to your dependencies:

```bash
dotnet add package SpacetimeDB.ClientSDK
```

(See also the [CSharp Quickstart](../../00100-intro/00200-quickstarts/00600-c-sharp.md) for an in-depth example of such a console application.)

### Using Unity

Add the SpacetimeDB Unity Package using the Package Manager. Open the Package Manager window by clicking on Window -> Package Manager. Click on the + button in the top left corner of the window and select "Add package from git URL". Enter the following URL and click Add.

```bash
https://github.com/clockworklabs/com.clockworklabs.spacetimedbsdk.git
```

(See also the [Unity Tutorial](../../00100-intro/00300-tutorials/00300-unity-tutorial/00200-part-1.md))

The Unity package includes a `SpacetimeDBNetworkManager` component. Add one instance to a scene GameObject if you want the SDK to advance active connections from Unity's `Update` loop automatically. If you do not use the manager, call [`FrameTick`](#method-frametick) yourself every frame.

## Generate module bindings

Each SpacetimeDB client depends on some bindings specific to your module. Create a `module_bindings` directory in your project's directory and generate the C# interface files using the Spacetime CLI. From your project directory, run:

```bash
mkdir -p module_bindings
spacetime generate --lang csharp --out-dir module_bindings --module-path PATH-TO-MODULE-DIRECTORY
```

Replace `PATH-TO-MODULE-DIRECTORY` with the path to your SpacetimeDB module.

## Type `DbConnection`

A connection to a remote database is represented by the `DbConnection` class. This class is generated per module and contains information about the types, tables, and reducers defined by your module.

| Name                                                                   | Description                                                                   |
| ---------------------------------------------------------------------- | ----------------------------------------------------------------------------- |
| [Connect to a database](#connect-to-a-database)                        | Construct a `DbConnection` instance.                                          |
| [Advance the connection](#advance-the-connection-and-process-messages) | Poll the `DbConnection` or run it in the background.                          |
| [Access tables and reducers](#access-tables-and-reducers)              | Access the client cache, request reducer invocations, and register callbacks. |

### Connect to a database

```csharp
class DbConnection
{
    public static DbConnectionBuilder<DbConnection> Builder();
}
```

Construct a `DbConnection` by calling `DbConnection.Builder()`, chaining configuration methods, and finally calling `.Build()`. At a minimum, you must specify `WithUri` to provide the URI of the SpacetimeDB instance, and `WithDatabaseName` to specify the database's name or identity.

| Name                                                    | Description                                                                          |
|---------------------------------------------------------|--------------------------------------------------------------------------------------|
| [WithUri method](#method-withuri)                       | Set the URI of the SpacetimeDB instance hosting the remote database.                 |
| [WithDatabaseName method](#method-withdatabasename)     | Set the name or identity of the remote database.                                     |
| [WithConfirmedReads method](#method-withconfirmedreads) | Enable or disable confirmed reads.                                                   |
| [WithCompression method](#method-withcompression)       | Set the compression method for WebSocket messages.                                   |
| [OnConnect callback](#callback-onconnect)               | Register a callback for the first successful connection.                            |
| [OnAutomaticReconnect callback](#callback-onautomaticreconnect) | Register a callback for each successful automatic reconnect.                  |
| [OnConnectError callback](#callback-onconnecterror)     | Register a callback to run if the connection is rejected or the host is unreachable. |
| [OnDisconnect callback](#callback-ondisconnect)         | Register a callback to run when the connection ends.                                 |
| [WithToken method](#method-withtoken)                   | Supply a token to authenticate with the remote database.                             |
| [WithAutomaticReconnect method](#method-withautomaticreconnect) | Reconnect automatically after an established connection is lost.             |
| [WithTokenProvider method](#method-withtokenprovider)   | Obtain refreshed credentials before a reconnect attempt.                            |
| [Build method](#method-build)                           | Finalize configuration and open the connection.                                      |

#### Method `WithUri`

```csharp
class DbConnectionBuilder<DbConnection>
{
    public DbConnectionBuilder<DbConnection> WithUri(string uri);
}
```

Configure the URI of the SpacetimeDB instance or cluster which hosts the remote module and database.

#### Method `WithDatabaseName`

```csharp
class DbConnectionBuilder
{
    public DbConnectionBuilder<DbConnection> WithDatabaseName(string nameOrIdentity);
}
```

Configure the SpacetimeDB domain name or `Identity` of the remote database which identifies it within the SpacetimeDB instance or cluster.

#### Method `WithConfirmedReads`

```csharp
class DbConnectionBuilder
{
    public DbConnectionBuilder<DbConnection> WithConfirmedReads(bool confirmedReads);
}
```

Configure the connection to request confirmed reads.

When enabled, the server will send query results only after they are confirmed to be durable, i.e. persisted to disk on one or more replicas depending on the replication settings of the database. When set to `false`, the server will send results as soon as transactions are committed in memory.

Procedures called over this connection inherit the same setting. With confirmed reads enabled, each successful transaction block waits for durability before procedure code continues.

If this method is not called, the server chooses the default.

#### Method `WithCompression`

```csharp
class DbConnectionBuilder
{
    public DbConnectionBuilder<DbConnection> WithCompression(Compression compression);
}
```

Configure compression for WebSocket messages. Available options are `Compression.Brotli`, `Compression.Gzip`, and `Compression.None`.

If this method is not called, the SDK uses `Compression.Brotli`. Use `Compression.None` only when you need to debug raw message sizes or avoid compression overhead for very small local test payloads.

#### Callback `OnConnect`

```csharp
class DbConnectionBuilder<DbConnection>
{
    public delegate void ConnectCallback(DbConnection conn, Identity identity, string token);

    public DbConnectionBuilder<DbConnection> OnConnect(ConnectCallback callback);
}
```

Chain a call to `.OnConnect(callback)` to your builder to register a callback to run when your new `DbConnection` successfully initiates its connection to the remote database. The callback accepts three arguments: a reference to the `DbConnection`, the `Identity` by which SpacetimeDB identifies this connection, and a private access token which can be saved and later passed to [`WithToken`](#method-withtoken) to authenticate the same user in future connections.

`OnConnect` runs once per `DbConnection`, on its first successful connection. Register subscriptions and row callbacks here, or once after `Build()`. Automatic recovery does not repeat this setup; use [`OnAutomaticReconnect`](#callback-onautomaticreconnect) for work that should run after recovery. With automatic reconnect enabled, the token argument is the retained authentication token, including on Unity WebGL, rather than the transport's short-lived WebSocket token.

#### Callback `OnAutomaticReconnect`

```csharp
class DbConnectionBuilder<DbConnection>
{
    public DbConnectionBuilder<DbConnection> OnAutomaticReconnect(ConnectCallback callback);
}
```

Register a callback for each successful automatic reconnect by chaining `.OnAutomaticReconnect(callback)` alongside [`.WithAutomaticReconnect()`](#method-withautomaticreconnect). It uses the same `ConnectCallback` delegate as `OnConnect`: the existing connection object, its unchanged identity, and the retained or refreshed authentication token. If your application persists tokens, save the token from both callbacks, including on Unity WebGL.

This callback runs on the thread calling `FrameTick()`, after the new connection is established and before subscription replay. It does not run for the initial connection or a failed attempt. `IsActive` is true and `IsReconnecting` is false, but cached rows may still be stale. Use subscription `OnApplied` callbacks to know when replay has reconciled the cache.

Existing subscriptions and row callbacks survive recovery. Do not register them again in `OnAutomaticReconnect`. This callback is optional; the SDK replays retained subscriptions whether or not one is registered.

#### Callback `OnConnectError`

```csharp
class DbConnectionBuilder<DbConnection>
{
    public delegate void ConnectErrorCallback(Exception error);
    public delegate void ConnectErrorWithReconnectCallback(Exception error, NextReconnect? nextReconnect);

    public DbConnectionBuilder<DbConnection> OnConnectError(ConnectErrorCallback callback);
    public DbConnectionBuilder<DbConnection> OnConnectError(ConnectErrorWithReconnectCallback callback);
}
```

Register a callback for an initial connection failure or a failed reconnect attempt. The overload accepting [`NextReconnect?`](#type-nextreconnect) reports the next attempt and delay, or `null` when no retry will occur. Initial connection failures never retry automatically. Both overloads remain supported.

#### Callback `OnDisconnect`

```csharp
class DbConnectionBuilder<DbConnection>
{
    public delegate void DisconnectCallback(DbConnection conn, Exception? error);
    public delegate void DisconnectWithReconnectCallback(DbConnection conn, Exception? error, NextReconnect? nextReconnect);

    public DbConnectionBuilder<DbConnection> OnDisconnect(DisconnectCallback callback);
    public DbConnectionBuilder<DbConnection> OnDisconnect(DisconnectWithReconnectCallback callback);
}
```

Chain a call to `.OnDisconnect(callback)` to your builder to register a callback to run when your `DbConnection` disconnects from the remote database, either as a result of a call to [`Disconnect`](#method-disconnect) or due to an error.

With automatic reconnect enabled, losing an established connection reports the scheduled retry through [`NextReconnect?`](#type-nextreconnect). Keep the connection and its update loop running when this value is non-null. A null value means the connection has ended permanently. An explicit `Disconnect()` reports a null error and no retry, including when called during recovery.

#### Method `WithToken`

```csharp
class DbConnectionBuilder<DbConnection>
{
    public DbConnectionBuilder<DbConnection> WithToken(string? token);
}
```

Chain a call to `.WithToken(token)` to your builder to provide an OpenID Connect compliant JSON Web Token to authenticate with, or to explicitly select an anonymous connection. If this method is not called or `null` is passed, SpacetimeDB will generate a new `Identity` and sign a new private access token for the connection.

#### Method `WithAutomaticReconnect`

```csharp
class DbConnectionBuilder<DbConnection>
{
    public DbConnectionBuilder<DbConnection> WithAutomaticReconnect(AutomaticReconnectOptions? options = null);
}

class AutomaticReconnectOptions
{
    public TimeSpan? MinDelay { get; set; } // default 1 second
    public TimeSpan? MaxDelay { get; set; } // default 30 seconds
}
```

Enable automatic recovery after a connection has succeeded at least once. This is opt-in; without it, a lost connection must be replaced by the application. Initial connection failures do not retry.

Retries use exponential backoff: the delay starts at `MinDelay` and doubles after each failed attempt up to `MaxDelay`, with ±50% jitter clamped to those bounds. With the defaults, the base delays are 1, 2, 4, 8, 16, and 30 seconds. There is no attempt limit, and a successful connection resets the retry counter.

To keep clients from overwhelming a database with rapid retries, `MinDelay` is never lower than 500 ms and `MaxDelay` is never lower than 1 second or lower than `MinDelay`. Values below these floors are raised to them and a warning is logged. Explicit `Disconnect()`, a changed identity, or a terminal protocol or authentication error stops recovery. See [token refresh](#method-withtokenprovider) for authentication rejection handling.

The SDK keeps the same `DbConnection`, `Identity`, table handles, subscriptions, and callbacks. Each reconnect attempt uses a fresh `ConnectionId`. Keep calling `FrameTick()` during outages; it drives retries as well as callbacks.

```csharp
var conn = DbConnection.Builder()
    .WithUri("http://localhost:3000")
    .WithDatabaseName("my-database")
    .WithAutomaticReconnect()
    .OnConnect((connection, identity, token) => Console.WriteLine($"Connected as {identity}"))
    .OnAutomaticReconnect((connection, identity, token) => Console.WriteLine($"Reconnected as {identity}"))
    .OnDisconnect((connection, error, next) =>
    {
        if (next is { } retry)
            Console.WriteLine($"Retry {retry.Attempt} in {retry.Delay}.");
    })
    .OnConnectError((error, next) => Console.WriteLine(error.Message))
    .Build();

conn.SubscriptionBuilder()
    .OnApplied(ctx => Console.WriteLine("Subscription ready"))
    .SubscribeToAllTables();
```

Arrange for your application's update loop to call `conn.FrameTick()`. With automatic reconnect enabled, subscriptions may be created immediately after `Build()` or during an outage; they are sent once the connection is ready.

During an outage, cached rows remain readable but may be stale. After `OnAutomaticReconnect`, the SDK replays the retained subscriptions in one batch and reconciles the resulting snapshot with the cache. All tables are updated before row callbacks run; unchanged rows do not fire callbacks, and changed rows produce net insert, update, or delete events. Each successful subscription's `OnApplied` runs again. A rejected subscription gets `OnError` after the successful subscriptions are reconciled.

Reducer, procedure, and one-off query calls made while disconnected fail immediately and are not queued. Calls awaiting a result when the connection is lost are not replayed: reducer callbacks receive [`Status.UnknownResult`](#variant-unknownresult), while procedures and one-off queries fail with `UnknownResultException`. The server may already have executed those calls; do not automatically repeat non-idempotent operations.

#### Method `WithTokenProvider`

```csharp
class DbConnectionBuilder<DbConnection>
{
    public DbConnectionBuilder<DbConnection> WithTokenProvider(Func<Task<string>> provider);
}
```

Register an optional asynchronous provider of authentication tokens for automatic reconnect. Use it together with `WithAutomaticReconnect()`. The provider is not called for the initial connection; supply the initial token through `WithToken(initialToken)`.

```csharp
var conn = DbConnection.Builder()
    .WithUri("http://localhost:3000")
    .WithDatabaseName("my-database")
    .WithToken(initialToken)
    .WithAutomaticReconnect()
    .WithTokenProvider(() => RefreshTokenAsync())
    .Build();
```

`initialToken` and `RefreshTokenAsync` come from your authentication integration. The provider must return a non-empty token for the same identity. To switch users, disconnect and build a new connection.

Before each reconnect attempt, the SDK checks the retained token's JWT `exp` and `iat` claims. It calls the provider when the remaining lifetime is at most 30 seconds or 5% of the token's original lifetime, whichever is greater. If expiry cannot be read, it calls the provider on every attempt. Without a provider, the SDK reuses the retained token. This does not schedule background token refresh while the connection is healthy.

If the server rejects a reused token, the next attempt forces a provider call regardless of expiry. Rejection of a freshly provided token, or rejection with no provider available, is terminal. If the provider throws, its task faults, or it returns an empty token, `OnConnectError` reports the failure and schedules another attempt.

After a successful reconnect, `OnAutomaticReconnect` receives the token used for authentication. Persist it there if your application saves tokens for future sessions.

The provider is invoked from `FrameTick`; return a task instead of blocking that thread. `Disconnect()` prevents a pending provider result from opening another connection, but does not cancel the provider's own asynchronous work.

#### Type `NextReconnect`

```csharp
public readonly struct NextReconnect
{
    public int Attempt { get; }
    public TimeSpan Delay { get; }
}
```

Retry information supplied to the connection-error and disconnect callbacks. `Attempt` starts at 1 and `Delay` is the scheduled wait before that attempt. A nullable `NextReconnect` value of `null` means no retry is scheduled. A server response indicating that the previous session is still closing retains the current attempt number and uses the initial backoff delay.

#### Method `WithPingInterval`

```csharp
class DbConnectionBuilder
{
    public DbConnectionBuilder<DbConnection> WithPingInterval(TimeSpan interval);
}
```

Set how often the connection pings the server to measure [`stats.Network`](#property-statsnetwork). The first ping is sent as soon as the connection is established, then one every `interval`, checked on each `FrameTick()`. Defaults to 1 second. `TimeSpan.Zero` disables periodic pinging, which leaves `stats.Network` null until a [`Ping()`](#method-ping) is answered. Throws `ArgumentOutOfRangeException` if `interval` is negative.

#### Method `WithPingTimeout`

```csharp
class DbConnectionBuilder
{
    public DbConnectionBuilder<DbConnection> WithPingTimeout(TimeSpan timeout);
}
```

Set how long pings may go unanswered before the connection is treated as lost. Defaults to 10 seconds. Only takes effect in Unity WebGL players; other builds (including the Unity Editor with WebGL as the build target), accept and ignore it. A silently failed network closes the connection once the oldest unanswered ping is older than this, or than a few round-trip timeouts on a slow link, and another ping has been sent since. It reconnects if [automatic reconnect](#method-withautomaticreconnect) is enabled, and disconnects with an error otherwise. The check runs once per ping interval, and is off when periodic pinging is disabled. See [Detecting a Dead Connection](./00300-connection.md#detecting-a-dead-connection). Throws `ArgumentOutOfRangeException` if `timeout` is not positive.

#### Method `Build`

```csharp
class DbConnectionBuilder<DbConnection>
{
    public DbConnection Build();
}
```

After configuring the connection and registering callbacks, attempt to open the connection.

### Advance the connection and process messages

In the interest of supporting a wide variety of client applications with different execution strategies, the SpacetimeDB SDK allows you to choose when the `DbConnection` spends compute time and processes messages. If you do not arrange for the connection to advance by calling one of these methods, the `DbConnection` will never advance, and no callbacks will ever be invoked.

| Name                                    | Description                                           |
| --------------------------------------- | ----------------------------------------------------- |
| [`FrameTick` method](#method-frametick) | Process messages on the main thread without blocking. |

#### Method `FrameTick`

```csharp
class DbConnection {
    public void FrameTick();
}
```

`FrameTick` processes pending updates and advances reconnect timers and token-provider tasks, then returns rather than blocking. Games might call this method every frame. Keep calling it even when `IsActive` is false so automatic reconnect can progress.

In Unity projects, a `SpacetimeDBNetworkManager` component can call `FrameTick` for active and reconnecting connections automatically. Use either the manager or your own update loop; without one of them, callbacks will not be invoked.

In Godot projects, register the connection with `STDBUpdateManager.Add(conn)` and keep it registered during recovery, or call `FrameTick()` from your own `_Process` method. Remove and disconnect it when the application is done with the connection.

It is not advised to run `FrameTick` on a background thread, since it modifies [`dbConnection.Db`](#property-db). If main thread code is also accessing the `Db`, it may observe data races when `FrameTick` runs on another thread.

(Note that the SDK already does most of the work for parsing messages on a background thread. `FrameTick()` does the minimal amount of work needed to apply updates to the `Db`.)

### Access tables and reducers

#### Property `Db`

```csharp
class DbConnection
{
    public RemoteTables Db;
    /* other members */
}
```

The `Db` property of the `DbConnection` provides access to the subscribed view of the remote database's tables. See [Access the client cache](#access-the-client-cache).

#### Property `Reducers`

```csharp
class DbConnection
{
    public RemoteReducers Reducers;
    /* other members */
}
```

The `Reducers` field of the `DbConnection` provides access to reducers exposed by the module of the remote database. See [Observe and invoke reducers](#observe-and-invoke-reducers).

### Interface `IDbContext`

```csharp
interface IDbContext<DbView, RemoteReducers, ..>
{
    /* methods */
}
```

[`DbConnection`](#type-dbconnection), [`EventContext`](#type-eventcontext), [`ReducerEventContext`](#type-reducereventcontext), [`SubscriptionEventContext`](#type-subscriptioneventcontext) and [`ErrorContext`](#type-errorcontext) all implement `IDbContext`. `IDbContext` has methods for inspecting and configuring your connection to the remote database.

The `IDbContext` interface is implemented by connections and contexts to _every_ module - hence why it takes [`DbView`](#method-db) and [`RemoteReducers`](#method-reducers) as type parameters.

| Name                                                        | Description                                                             |
| ----------------------------------------------------------- | ----------------------------------------------------------------------- |
| [`IRemoteDbContext` interface](#interface-iremotedbcontext) | Module-specific `IDbContext`.                                           |
| [`Db` method](#method-db)                                   | Provides access to the subscribed view of the remote database's tables. |
| [`Reducers` method](#method-reducers)                       | Provides access to reducers exposed by the remote module.               |
| [`Disconnect` method](#method-disconnect)                   | End the connection.                                                     |
| [Subscribe to queries](#subscribe-to-queries)               | Register subscription queries to receive updates about matching rows.    |
| [Read connection metadata](#read-connection-metadata)       | Access the connection's `Identity` and `ConnectionId`                   |

### Interface `IRemoteDbContext`

Each module's `module_bindings` exports an interface `IRemoteDbContext` which inherits from `IDbContext`, with the type parameters `DbView` and `RemoteReducers` bound to the types defined for that module. This can be more convenient when creating functions that can be called from any callback for a specific module, but which access the database or invoke reducers, and so must know the type of the `DbView` or `Reducers`.

#### Method `Db`

```csharp
interface IRemoteDbContext
{
    public DbView Db { get; }
}
```

`Db` will have methods to access each table defined by the module.

##### Example

```csharp
var conn = ConnectToDB();

// Get a handle to the User table
var tableHandle = conn.Db.User;
```

#### Method `Reducers`

```csharp
interface IRemoteDbContext
{
    public RemoteReducers Reducers { get; }
}
```

`Reducers` will have methods to invoke each reducer defined by the module,
plus events for observing the result of reducer calls made by this connection.

##### Example

```csharp
var conn = ConnectToDB();

// Register a callback to observe the result of SendMessage calls made by this connection.
conn.Reducers.OnSendMessage += Reducer_OnSendMessageEvent;
```

#### Method `Disconnect`

```csharp
interface IRemoteDbContext
{
    public void Disconnect();
}
```

Permanently close the `DbConnection`, cancel scheduled reconnects, and ignore any pending token-provider result. This also works during an outage. Repeated calls have no effect. To connect again after an explicit disconnect or terminal failure, build a new connection.

### Subscribe to queries

| Name                                                    | Description                                                 |
| ------------------------------------------------------- | ----------------------------------------------------------- |
| [`SubscriptionBuilder` type](#type-subscriptionbuilder) | Builder-pattern constructor to register subscribed queries. |
| [`TypedSubscriptionBuilder` type](#type-typedsubscriptionbuilder) | Builder for typed query subscriptions. |
| [`SubscriptionHandle` type](#type-subscriptionhandle)   | Manage an active subscription.                              |

#### Type `SubscriptionBuilder`

| Name                                                                           | Description                                                     |
| ------------------------------------------------------------------------------ | --------------------------------------------------------------- |
| [`ctx.SubscriptionBuilder()` constructor](#constructor-ctxsubscriptionbuilder) | Begin configuring a new subscription.                           |
| [`OnApplied` callback](#callback-onapplied)                                    | Register a callback to run when matching rows become available. |
| [`OnError` callback](#callback-onerror)                                        | Register a callback to run if the subscription fails.           |
| [`Subscribe` method](#method-subscribe)                                        | Finish configuration and subscribe to one or more queries.       |
| [`AddQuery` method](#method-addquery)                                          | Build a typed subscription query without writing query strings. |
| [`SubscribeToAllTables` method](#method-subscribetoalltables)                  | Convenience method to subscribe to the entire database.         |

##### Constructor `ctx.SubscriptionBuilder()`

```csharp
interface IRemoteDbContext
{
    public SubscriptionBuilder SubscriptionBuilder();
}
```

Subscribe to queries by calling `ctx.SubscriptionBuilder()` and chaining configuration methods, then calling `.Subscribe(queries)`.

##### Callback `OnApplied`

```csharp
class SubscriptionBuilder
{
    public SubscriptionBuilder OnApplied(Action<SubscriptionEventContext> callback);
}
```

Register a callback to run when the subscription is applied and the matching rows are inserted into the client cache.

With automatic reconnect enabled, this callback runs again after each successful replay. Use it to mark data ready, and keep one-time setup separate so it is not repeated on every reconnect.

##### Callback `OnError`

```csharp
class SubscriptionBuilder
{
    public SubscriptionBuilder OnError(Action<ErrorContext, Exception> callback);
}
```

Register a callback to run if the subscription is rejected or unexpectedly terminated by the server. This is most frequently caused by passing an invalid query to [`Subscribe`](#method-subscribe).

##### Method `Subscribe`

```csharp
class SubscriptionBuilder
{
    public SubscriptionHandle Subscribe(string[] querySqls);
}
```

Subscribe to a set of queries. `queries` should be an array of SQL query strings.

See [the SpacetimeDB SQL Reference](../../00300-resources/00400-sql-reference.md#subscriptions) for information on the queries SpacetimeDB supports as subscriptions.

For typed query subscriptions, use [`AddQuery`](#method-addquery).

##### Method `AddQuery`

```csharp
class SubscriptionBuilder
{
    public TypedSubscriptionBuilder AddQuery<TRow>(
        Func<QueryBuilder, IQuery<TRow>> build
    );
}
```

Start a typed query subscription. Once a typed query is added, continue with typed queries on `TypedSubscriptionBuilder` and finish with `Subscribe()`.

```csharp
var handle = conn
    .SubscriptionBuilder()
    .AddQuery(q => q.From.User())
    .AddQuery(q => q.From.Message())
    .Subscribe();
```

##### Method `SubscribeToAllTables`

```csharp
class SubscriptionBuilder
{
    public void SubscribeToAllTables();
}
```

Subscribe to all rows from all public tables, including public event tables. This method is provided as a convenience for simple clients. The subscription initiated by `SubscribeToAllTables` cannot be canceled after it is initiated. You should [`subscribe` to specific queries](#method-subscribe) if you need fine-grained control over the lifecycle of your subscriptions.

#### Type `TypedSubscriptionBuilder`

| Name                                             | Description |
| ------------------------------------------------ | ----------- |
| [`AddQuery` method](#method-addquery-typedsubscriptionbuilder) | Add another typed query to the same subscription. |
| [`Subscribe` method](#method-subscribe-typedsubscriptionbuilder) | Subscribe to all typed queries added so far. |

##### Method `AddQuery` (TypedSubscriptionBuilder)

```csharp
class TypedSubscriptionBuilder
{
    public TypedSubscriptionBuilder AddQuery<TRow>(
        Func<QueryBuilder, IQuery<TRow>> build
    );
}
```

Add another typed query. This keeps all added queries grouped under one returned `SubscriptionHandle`.

##### Method `Subscribe` (TypedSubscriptionBuilder)

```csharp
class TypedSubscriptionBuilder
{
    public SubscriptionHandle Subscribe();
}
```

Subscribe to the set of typed queries that were added to the builder.

## Query Builder API

The C# SDK provides a type-safe query builder for subscriptions. You use it through `SubscriptionBuilder.AddQuery(...)` and `TypedSubscriptionBuilder.AddQuery(...)`.

### Entry Point

Typed query builders are created from generated table accessors under `QueryBuilder.From`.

```csharp
var handle = conn
    .SubscriptionBuilder()
    .AddQuery(q => q.From.User())
    .Subscribe();
```

### Building Queries with `Where` / `Filter`

Each generated table accessor supports both `Where(...)` and `Filter(...)`. They are equivalent. Chaining multiple `Where`/`Filter` calls combines conditions with logical `AND`.

```csharp
// All users
q.From.User()

// Filtered users
q.From.User().Where(u => u.Online.Eq(true))
q.From.User().Filter(u => u.Name.Neq("Anonymous"))

// Chained filters (AND semantics)
q.From.User()
    .Where(u => u.Score.Gte(1000UL))
    .Filter(u => u.Level.Gte(10U))
```

### Comparison Operators

| Operator | Description              | Example                      |
| --- | --- | --- |
| `Eq` | Equal to | `u.Online.Eq(true)` |
| `Neq` | Not equal to | `u.Name.Neq("BOT")` |
| `Lt` | Less than | `u.Level.Lt(10U)` |
| `Lte` | Less than or equal to | `u.Level.Lte(10U)` |
| `Gt` | Greater than | `u.Score.Gt(1000UL)` |
| `Gte` | Greater than or equal to | `u.Score.Gte(1000UL)` |

### Boolean Combinators

Combine conditions with `And`, `Or`, and `Not`:

```csharp
q.From.User().Where(u => u.Level.Gte(5U).And(u.Level.Lt(10U)))
q.From.User().Where(u => u.Online.Eq(true).Or(u.Name.Eq("Admin")))
q.From.User().Where(u => u.Banned.Eq(true).Not())
```

### Semijoins

Semijoins match rows across two tables and return rows from one side:

- `LeftSemijoin(...)` returns rows from the left side that match at least one row on the right.
- `RightSemijoin(...)` returns rows from the right side that match at least one row on the left.
- The join predicate uses indexed columns (`IxCols`) and must compare one indexed column from each side with `Eq`.
- Filters before a semijoin apply to the pre-join source side. Filters after a semijoin apply to the returned side.

```csharp
var handle = conn
    .SubscriptionBuilder()
    .AddQuery(q => q.From.Player()
        .Where(p => p.Score.Gte(1000UL))
        .LeftSemijoin(q.From.PlayerLevel(), (p, pl) => p.Id.Eq(pl.PlayerId))
        .Where(p => p.Online.Eq(true)))
    .AddQuery(q => q.From.Player()
        .Where(p => p.Score.Gte(1000UL))
        .RightSemijoin(q.From.PlayerLevel(), (p, pl) => p.Id.Eq(pl.PlayerId))
        .Where(pl => pl.Level.Gte(10U)))
    .Subscribe();
```

### Using Query Builders with Subscriptions

`AddQuery` accepts a builder function that returns an `IQuery<TRow>`. You can add multiple typed queries and subscribe once.

```csharp
var handle = conn
    .SubscriptionBuilder()
    .AddQuery(q => q.From.User().Where(u => u.Online.Eq(true)))
    .AddQuery(q => q.From.Message().Where(m => m.ChannelId.Eq(1U)))
    .Subscribe();
```

#### Type `SubscriptionHandle`

A `SubscriptionHandle` represents a subscribed query or a group of subscribed queries.

The `SubscriptionHandle` does not contain or provide access to the subscribed rows. Subscribed rows of all subscriptions by a connection are contained within that connection's [`ctx.Db`](#property-db). See [Access the client cache](#access-the-client-cache).

| Name                                                | Description                                                                                                      |
| --------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------- |
| [`IsEnded` property](#property-isended)             | Determine whether the subscription has ended.                                                                    |
| [`IsActive` property](#property-isactive)           | Determine whether the subscription is active and its matching rows are present in the client cache.              |
| [`Unsubscribe` method](#method-unsubscribe)         | Discard a subscription.                                                                                          |
| [`UnsubscribeThen` method](#method-unsubscribethen) | Discard a subscription, and register a callback to run when its matching rows are removed from the client cache. |

##### Property `IsEnded`

```csharp
class SubscriptionHandle
{
    public bool IsEnded;
}
```

True if this subscription has been terminated due to an unsubscribe call or an error.

##### Property `IsActive`

```csharp
class SubscriptionHandle
{
    public bool IsActive;
}
```

True if this subscription has been applied and has not yet been unsubscribed.

##### Method `Unsubscribe`

```csharp
class SubscriptionHandle
{
    public void Unsubscribe();
}
```

Terminate this subscription, causing matching rows to be removed from the client cache. Any rows removed from the client cache this way will have [`OnDelete` callbacks](#callback-ondelete) run for them.

Unsubscribing is an asynchronous operation. Matching rows are not removed from the client cache immediately. Use [`UnsubscribeThen`](#method-unsubscribethen) to run a callback once the unsubscribe operation is completed.

With automatic reconnect enabled, you can also unsubscribe while offline or while the subscription is pending. An offline unsubscribe ends the handle locally and excludes it from replay; its cached rows remain until the next snapshot reconciliation. In that case, `UnsubscribeThen` runs when the handle ends, before stale rows are removed.

Returns an error if the subscription has already ended, either due to a previous call to `Unsubscribe` or [`UnsubscribeThen`](#method-unsubscribethen), or due to an error.

##### Method `UnsubscribeThen`

```csharp
class SubscriptionHandle
{
    public void UnsubscribeThen(Action<SubscriptionEventContext>? onEnded);
}
```

Terminate this subscription, and run the `onEnded` callback when the subscription is ended and its matching rows are removed from the client cache. Any rows removed from the client cache this way will have [`OnDelete` callbacks](#callback-ondelete) run for them.

During an automatic-reconnect outage, the callback instead runs when the handle ends locally. Stale rows are removed on the next snapshot reconciliation, as described under [`Unsubscribe`](#method-unsubscribe).

Returns an error if the subscription has already ended, either due to a previous call to [`Unsubscribe`](#method-unsubscribe) or `UnsubscribeThen`, or due to an error.

### Read connection metadata

#### Property `Identity`

```csharp
interface IDbContext
{
    public Identity? Identity { get; }
}
```

Get the `Identity` with which SpacetimeDB identifies the connection. This method returns null if the connection was initiated anonymously and the newly-generated `Identity` has not yet been received, i.e. if called before the [`OnConnect` callback](#callback-onconnect) is invoked.

#### Property `ConnectionId`

```csharp
interface IDbContext
{
    public ConnectionId ConnectionId { get; }
}
```

Get the [`ConnectionId`](#type-connectionid) with which SpacetimeDB identifies the connection.

Automatic reconnect preserves `Identity` but assigns a fresh `ConnectionId` for each attempt.

#### Property `IsActive`

```csharp
interface IDbContext
{
    public bool IsActive { get; }
}
```

`true` when the transport is connected and the connection has not closed. With automatic reconnect enabled, it also requires the initial handshake to have completed; it is false before the first `OnConnect` and during outages. It becomes true before subscription replay completes, so use subscription `OnApplied` to determine when cached data is current.

#### Property `IsReconnecting`

```csharp
class DbConnection
{
    public bool IsReconnecting { get; }
}
```

`true` while an automatically reconnecting connection that previously succeeded is waiting for a retry, obtaining a token, or connecting again. It is false during the initial connection, after a successful reconnect handshake, and after a terminal failure or explicit `Disconnect()`. Continue ticking the connection while this property is true.

#### Property `stats.Network`

```csharp
class Stats
{
    public NetworkStats? Network { get; }
}

public readonly struct NetworkStats
{
    public TimeSpan Rtt { get; }
    public TimeSpan RttLatest { get; }
    public TimeSpan RttMin { get; }
    public TimeSpan Jitter { get; }
    public Timestamp ServerNow { get; }
    public Timestamp ServerTimeLatest { get; }
    public TimeSpan PongWait { get; }
}
```

A snapshot of the connection's network statistics, measured by periodically pinging the server, read from the connection's `stats` object as `conn.stats.Network`. Null until the first ping is answered, and after the connection closes or is lost. With periodic pinging disabled by [`WithPingInterval(TimeSpan.Zero)`](#method-withpinginterval), it stays null until a [`Ping()`](#method-ping) is answered. Each read returns a fresh snapshot, a value that doesn't change as later pings are answered and doesn't allocate. Since `Network` is a nullable struct, test it with a pattern such as `if (conn.stats.Network is NetworkStats stats)`. `ServerNow` estimates the server's current time on the same clock as a reducer's `ctx.Timestamp`; it adjusts gradually and never goes backwards. See [Connection Metrics](./00300-connection.md#connection-metrics) for what each property means.

#### Method `Ping`

```csharp
class DbConnection
{
    public Task<PingResult> Ping();
}

public readonly struct PingResult
{
    public TimeSpan Rtt { get; }
    public TimeSpan RoundTrip { get; }
    public TimeSpan ServerHold { get; }
    public Timestamp ServerReceiveTime { get; }
    public long SentAt { get; }
    public long ReceivedAt { get; }
}
```

Send a single ping now and complete with the timings from its reply. `Rtt` is `RoundTrip - ServerHold`, floored at zero. `SentAt` and `ReceivedAt` are `Stopwatch.GetTimestamp()` readings. `SentAt` is when the ping left the connection's send queue, so time spent waiting behind earlier messages doesn't count towards `RoundTrip`. The sample also feeds [`stats.Network`](#property-statsnetwork), and this works even with periodic pinging disabled.

You can call `Ping()` from any thread, including the continuation of an earlier `Ping()`. Like a one-off query, the task completes on the SDK's message parsing thread, without waiting for `FrameTick()`. Its continuations run on the thread pool, or on the `SynchronizationContext` the `await` captured, such as Unity's main thread. Since WebGL players have no parsing thread, there the task completes on the main thread, once a `FrameTick()` has received the reply.

The task fails immediately with `InvalidOperationException` if the connection isn't established, and with `OperationCanceledException` if the connection closes before the reply arrives.

## Type `EventContext`

An `EventContext` is an [`IDbContext`](#interface-idbcontext) augmented with an [`Event`](#record-event) property. `EventContext`s are passed as the first argument to row callbacks [`OnInsert`](#callback-oninsert), [`OnDelete`](#callback-ondelete) and [`OnUpdate`](#callback-onupdate).

| Name                                      | Description                                                   |
| ----------------------------------------- | ------------------------------------------------------------- |
| [`Event` property](#property-event)       | Enum describing the cause of the current row callback.        |
| [`Db` property](#property-db)             | Provides access to the client cache.                          |
| [`Reducers` property](#property-reducers) | Allows requesting reducers run on the remote database.        |
| [`Event` record](#record-event)           | Possible events which can cause a row callback to be invoked. |

### Property `Event`

```csharp
class EventContext {
    public readonly Event<Reducer> Event;
    /* other fields */
}
```

The [`Event`](#record-event) contained in the `EventContext` describes what happened to cause the current row callback to be invoked.

### Property `Db`

```csharp
class EventContext {
    public RemoteTables Db;
    /* other fields */
}
```

The `Db` property of the context provides access to the subscribed view of the remote database's tables. See [Access the client cache](#access-the-client-cache).

### Field `Reducers`

```csharp
class EventContext {
    public RemoteReducers Reducers;
    /* other fields */
}
```

The `Reducers` property of the context provides access to reducers exposed by the remote module. See [Observe and invoke reducers](#observe-and-invoke-reducers).

### Record `Event`

| Name                                                        | Description                                                                                                                              |
| ----------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------- |
| [`Reducer` variant](#variant-reducer)                       | A reducer ran in the remote database.                                                                                                    |
| [`SubscribeApplied` variant](#variant-subscribeapplied)     | A new subscription was applied to the client cache.                                                                                      |
| [`UnsubscribeApplied` variant](#variant-unsubscribeapplied) | A previous subscription was removed from the client cache after a call to [`Unsubscribe`](#method-unsubscribe).                          |
| [`SubscribeError` variant](#variant-subscribeerror)         | A previous subscription was removed from the client cache due to an error.                                                               |
| [`UnknownTransaction` variant](#variant-unknowntransaction) | A transaction ran in the remote database, but was not attributed to a known reducer.                                                     |
| [`ReducerEvent` record](#record-reducerevent)               | Metadata about a reducer run. Contained in a [`Reducer` event](#variant-reducer) and [`ReducerEventContext`](#type-reducereventcontext). |
| [`Status` record](#record-status)                           | Completion status of a reducer run.                                                                                                      |
| [`Reducer` record](#record-reducer)                         | Module-specific generated record with a variant for each reducer defined by the module.                                                  |

#### Variant `Reducer`

```csharp
record Event<R>
{
    public record Reducer(ReducerEvent<R> ReducerEvent) : Event<R>;
}
```

Event when we are notified of the result of a reducer call made by this connection. The [`ReducerEvent`](#record-reducerevent) contains metadata about the reducer run, including its arguments and termination [`Status`](#record-status).

For changes caused by other clients' reducer calls, use table row callbacks or event tables rather than reducer callbacks. The server does not broadcast reducer arguments globally.

#### Variant `SubscribeApplied`

```csharp
record Event<R>
{
    public record SubscribeApplied : Event<R>;
}
```

Event when our subscription is applied and its rows are inserted into the client cache.

This event is passed to [row `OnInsert` callbacks](#callback-oninsert) resulting from the new subscription.

#### Variant `UnsubscribeApplied`

```csharp
record Event<R>
{
    public record UnsubscribeApplied : Event<R>;
}
```

Event when our subscription is removed after a call to [`SubscriptionHandle.Unsubscribe`](#method-unsubscribe) or [`SubscriptionHandle.UnsubscribeTthen`](#method-unsubscribethen) and its matching rows are deleted from the client cache.

This event is passed to [row `OnDelete` callbacks](#callback-ondelete) resulting from the subscription ending.

#### Variant `SubscribeError`

```csharp
record Event<R>
{
    public record SubscribeError(Exception Exception) : Event<R>;
}
```

Event when a subscription ends unexpectedly due to an error.

This event is passed to [row `OnDelete` callbacks](#callback-ondelete) resulting from the subscription ending.

#### Variant `UnknownTransaction`

```csharp
record Event<R>
{
    public record UnknownTransaction : Event<R>;
}
```

Event when we are notified of a transaction in the remote database which we cannot associate with a known reducer. This may be an ad-hoc SQL query or a reducer for which we do not have bindings.

This event is passed to [row callbacks](#callback-oninsert) resulting from modifications by the transaction.

### Record `ReducerEvent`

```csharp
record ReducerEvent<R>(
    Timestamp Timestamp,
    Status Status,
    Identity CallerIdentity,
    ConnectionId? CallerConnectionId,
    U128? EnergyConsumed,
    R Reducer
)
```

A `ReducerEvent` contains metadata about a reducer run.

### Record `Status`

```csharp
record Status : TaggedEnum<(
    Unit Committed,
    string Failed,
    Unit OutOfEnergy,
    Unit UnknownResult
)>;
```

<!-- TODO: Link to the definition of TaggedEnum in the module docs -->

| Name                                          | Description                                         |
| --------------------------------------------- | --------------------------------------------------- |
| [`Committed` variant](#variant-committed)     | The reducer ran successfully.                       |
| [`Failed` variant](#variant-failed)           | The reducer errored.                                |
| [`OutOfEnergy` variant](#variant-outofenergy) | The reducer was aborted due to insufficient energy. |
| [`UnknownResult` variant](#variant-unknownresult) | The connection was lost before the reducer's result arrived. |

#### Variant `Committed`

The reducer returned successfully and its changes were committed into the database state. An [`Event.Reducer`](#variant-reducer) passed to a row callback must have this status in its [`ReducerEvent`](#record-reducerevent).

#### Variant `Failed`

The reducer returned an error, panicked, or threw an exception. The record payload is the stringified error message. Formatting of the error message is unstable and subject to change, so clients should use it only as a human-readable diagnostic, and in particular should not attempt to parse the message.

#### Variant `OutOfEnergy`

The reducer was aborted due to insufficient energy balance of the module owner.

#### Variant `UnknownResult`

With automatic reconnect enabled, the SDK reports this status for reducer calls whose results were still pending when the connection was lost. The reducer may have committed; this status does not mean that it failed. The SDK does not retry the call. Check the reconciled state or use an application-level idempotency key before deciding to repeat it.

Regenerate your C# bindings when upgrading. Generated dispatch code forwards this status as an `UnknownResultException` to `OnUnhandledReducerError` when no callback is registered for that reducer. Include `Status.UnknownResult` in your own reducer-result handling as well.

### Record `Reducer`

The module bindings contains an record `Reducer` with a variant for each reducer defined by the module. Each variant has a payload containing the arguments to the reducer.

## Type `ReducerEventContext`

A `ReducerEventContext` is an [`IDbContext`](#interface-idbcontext) augmented with an [`Event`](#record-reducerevent) property. `ReducerEventContext`s are passed as the first argument to [reducer callbacks](#observe-and-invoke-reducers).

| Name                                      | Description                                                         |
| ----------------------------------------- | ------------------------------------------------------------------- |
| [`Event` property](#property-event)       | [`ReducerEvent`](#record-reducerevent) containing reducer metadata. |
| [`Db` property](#property-db)             | Provides access to the client cache.                                |
| [`Reducers` property](#property-reducers) | Allows requesting reducers run on the remote database.              |

### Property `Event`

```csharp
class ReducerEventContext {
    public readonly ReducerEvent<Reducer> Event;
    /* other fields */
}
```

The [`ReducerEvent`](#record-reducerevent) contained in the `ReducerEventContext` has metadata about the reducer which ran.

### Property `Db`

```csharp
class ReducerEventContext {
    public RemoteTables Db;
    /* other fields */
}
```

The `Db` property of the context provides access to the subscribed view of the remote database's tables. See [Access the client cache](#access-the-client-cache).

### Property `Reducers`

```csharp
class ReducerEventContext {
    public RemoteReducers Reducers;
    /* other fields */
}
```

The `Reducers` property of the context provides access to reducers exposed by the remote module. See [Observe and invoke reducers](#observe-and-invoke-reducers).

## Type `SubscriptionEventContext`

A `SubscriptionEventContext` is an [`IDbContext`](#interface-idbcontext). Unlike the other context types, `SubscriptionEventContext` doesn't have an `Event` property. `SubscriptionEventContext`s are passed to subscription [`OnApplied`](#callback-onapplied) and [`UnsubscribeThen`](#method-unsubscribethen) callbacks.

| Name                                      | Description                                            |
| ----------------------------------------- | ------------------------------------------------------ |
| [`Db` property](#property-db)             | Provides access to the client cache.                   |
| [`Reducers` property](#property-reducers) | Allows requesting reducers run on the remote database. |

### Property `Db`

```csharp
class SubscriptionEventContext {
    public RemoteTables Db;
    /* other fields */
}
```

The `Db` property of the context provides access to the subscribed view of the remote database's tables. See [Access the client cache](#access-the-client-cache).

### Property `Reducers`

```csharp
class SubscriptionEventContext {
    public RemoteReducers Reducers;
    /* other fields */
}
```

The `Reducers` property of the context provides access to reducers exposed by the remote module. See [Observe and invoke reducers](#observe-and-invoke-reducers).

## Type `ErrorContext`

An `ErrorContext` is an [`IDbContext`](#interface-idbcontext) augmented with an `Event` property. `ErrorContext`s are passed to subscriptions' [`OnError`](#callback-onerror) callbacks.

| Name                                      | Description                                            |
| ----------------------------------------- | ------------------------------------------------------ |
| [`Event` property](#property-event)       | The error which caused the current error callback.     |
| [`Db` property](#property-db)             | Provides access to the client cache.                   |
| [`Reducers` property](#property-reducers) | Allows requesting reducers run on the remote database. |

### Property `Event`

```csharp
class SubscriptionEventContext {
    public readonly Exception Event;
    /* other fields */
}
```

### Property `Db`

```csharp
class ErrorContext {
    public RemoteTables Db;
    /* other fields */
}
```

The `Db` property of the context provides access to the subscribed view of the remote database's tables. See [Access the client cache](#access-the-client-cache).

### Property `Reducers`

```csharp
class ErrorContext {
    public RemoteReducers Reducers;
    /* other fields */
}
```

The `Reducers` property of the context provides access to reducers exposed by the remote database. See [Observe and invoke reducers](#observe-and-invoke-reducers).

## Access the client cache

All [`IDbContext`](#interface-idbcontext) implementors, including [`DbConnection`](#type-dbconnection) and [`EventContext`](#type-eventcontext), have `.Db` properties, which in turn have methods for accessing tables in the client cache.

Each table defined by a module has an accessor method on this `.Db` property, generated from the table accessor name using C# naming conventions (for example, `player_score` becomes `PlayerScore`). The table accessor methods return table handles which inherit from [`RemoteTableHandle`](#type-remotetablehandle) and have methods for searching by index.

| Name                                                              | Description                                                                     |
| ----------------------------------------------------------------- | ------------------------------------------------------------------------------- |
| [`RemoteTableHandle`](#type-remotetablehandle)                    | Provides access to subscribed rows of a specific table within the client cache. |
| [Unique constraint index access](#unique-constraint-index-access) | Seek a subscribed row by the value in its unique or primary key column.         |
| [BTree index access](#btree-index-access)                         | Seek subscribed rows by the value in its indexed column.                        |

### Type `RemoteTableHandle`

Implemented by all table handles.

| Name                                      | Description                                                                          |
| ----------------------------------------- | ------------------------------------------------------------------------------------ |
| [`Row` type parameter](#type-row)         | The type of rows in the table.                                                       |
| [`Count` property](#property-count)       | The number of subscribed rows in the table.                                          |
| [`Iter` method](#method-iter)             | Iterate over all subscribed rows in the table.                                       |
| [`OnInsert` callback](#callback-oninsert) | Register a callback to run whenever a row is inserted into the client cache.         |
| [`OnDelete` callback](#callback-ondelete) | Register a callback to run whenever a row is deleted from the client cache.          |
| [`OnUpdate` callback](#callback-onupdate) | Register a callback to run whenever a subscribed row is replaced with a new version. |

#### Type `Row`

```csharp
class RemoteTableHandle<EventContext, Row>
{
    /* members */
}
```

The type of rows in the table.

#### Property `Count`

```csharp
class RemoteTableHandle
{
    public int Count;
}
```

The number of rows of this table resident in the client cache, i.e. the total number which match any subscribed query.

#### Method `Iter`

```csharp
class RemoteTableHandle
{
    public IEnumerable<Row> Iter();
}
```

An iterator over all the subscribed rows in the client cache, i.e. those which match any subscribed query.

#### Callback `OnInsert`

```csharp
class RemoteTableHandle
{
    public delegate void RowEventHandler(EventContext context, Row row);
    public event RowEventHandler? OnInsert;
}
```

The `OnInsert` callback runs whenever a new row is inserted into the client cache, either when applying a subscription or being notified of a transaction. The passed [`EventContext`](#type-eventcontext) contains an [`Event`](#record-event) which can identify the change which caused the insertion, and also allows the callback to interact with the connection, inspect the client cache and invoke reducers. Newly registered or canceled callbacks do not take effect until the following event.

See [the quickstart](../../00100-intro/00200-quickstarts/00600-c-sharp.md) for examples of registering and unregistering row callbacks.

#### Callback `OnDelete`

```csharp
class RemoteTableHandle
{
    public delegate void RowEventHandler(EventContext context, Row row);
    public event RowEventHandler? OnDelete;
}
```

The `OnDelete` callback runs whenever a previously-resident row is deleted from the client cache. Newly registered or canceled callbacks do not take effect until the following event.

See [the quickstart](../../00100-intro/00200-quickstarts/00600-c-sharp.md) for examples of registering and unregistering row callbacks.

#### Callback `OnUpdate`

```csharp
class RemoteTableHandle
{
    public delegate void RowEventHandler(EventContext context, Row row);
    public event RowEventHandler? OnUpdate;
}
```

The `OnUpdate` callback runs whenever an already-resident row in the client cache is updated, i.e. replaced with a new row that has the same primary key. The handle must have a known primary key for callbacks to be triggered. This includes tables with primary keys, query builder views with inferred primary keys, and procedural views declared with `PrimaryKey`. Newly registered or canceled callbacks do not take effect until the following event.

See [the quickstart](../../00100-intro/00200-quickstarts/00600-c-sharp.md) for examples of registering and unregistering row callbacks.

### Unique constraint index access

For each unique constraint on a table, its table handle has a property which is a unique index handle and whose name is the unique column name. This unique index handle has a method `.Find(Column value)`. If a `Row` with `value` in the unique column is resident in the client cache, `.Find` returns it. Otherwise it returns null.

Primary keys and other unique indexes also expose `TryFind(value, out var row)` and `Contains(value)`. Read `row` only when `TryFind` returns true. Use `Contains` if you only need to check membership. Both methods check the local cache, not the server.

#### Example

Given the following module-side `User` definition:

```csharp
[Table(Accessor = "User", Public = true)]
public partial class User
{
    [Unique] // Or [PrimaryKey]
    public Identity Identity;
    ..
}
```

a client would lookup a user as follows:

```csharp
User? FindUser(RemoteTables tables, Identity id) => tables.User.Identity.Find(id);
```

### BTree index access

For each btree index defined on a remote table, its corresponding table handle has a property which is a btree index handle and whose name is the name of the index. This index handle has a method `IEnumerable<Row> Filter(Column value)` which will return `Row`s with `value` in the indexed `Column`, if there are any in the cache.

#### Example

Given the following module-side `Player` definition:

```csharp
[Table(Accessor = "Player", Public = true)]
public partial class Player
{
    [PrimaryKey]
    public Identity id;

    [SpacetimeDB.Index.BTree(Accessor = "Level")]
    public uint level;
    ..
}
```

a client would count the number of `Player`s at a certain level as follows:

```csharp
int CountPlayersAtLevel(RemoteTables tables, uint level) => tables.Player.Level.Filter(level).Count();
```

## Observe and invoke reducers

All [`IDbContext`](#interface-idbcontext) implementors, including [`DbConnection`](#type-dbconnection) and [`EventContext`](#type-eventcontext), have a `.Reducers` property. Generated module bindings expose one invoke method and one result event for each reducer.

For a reducer named `send_message`, generated C# bindings use PascalCase names:

- An invoke method, like `SendMessage(...)`. This requests that the module run the reducer.
- A result event, like `OnSendMessage`. This event fires on the calling connection for committed, failed, and out-of-energy results, or with `Status.UnknownResult` if automatic reconnect is enabled and the connection is lost before the result arrives.

Subscribe to reducer result events with `+=` and unsubscribe with `-=`, as with any C# event.

Reducer result events are not global notifications. They are for reducer calls made by this connection. To notify other clients that something happened, write to a public table or event table and subscribe to it.

## Identify a client

### Type `Identity`

A unique public identifier for a client connected to a database.
See the [module docs](../../00100-intro/00100-getting-started/00400-key-architecture.md#identity) for more details.

### Type `ConnectionId`

An opaque identifier for a client connection to a database, intended to differentiate between connections from the same [`Identity`](#type-identity).
See the [module docs](../../00100-intro/00100-getting-started/00400-key-architecture.md#connectionid) for more details.

### Type `Timestamp`

A point in time, measured in microseconds since the Unix epoch.
See the [module docs](../00300-tables/00200-column-types.md) for more details.

### Type `TaggedEnum`

A [tagged union](https://en.wikipedia.org/wiki/Tagged_union) type. When defining TaggedEnum types in a module, use `partial record`, not `partial class`.
See the [module docs](../00300-tables/00200-column-types.md) for more details.
