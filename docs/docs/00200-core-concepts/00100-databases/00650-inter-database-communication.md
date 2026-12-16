---
title: Inter-Database Communication
slug: /databases/inter-database-communication
---

import Tabs from '@theme/Tabs';
import TabItem from '@theme/TabItem';

Asynchronous inter-database communication, or **async IDC**, lets a reducer in one database call a reducer in another by sending a message. The sending reducer inserts the message as a row in an **outbox table**. After its transaction commits, SpacetimeDB delivers the row as a call to the corresponding reducer on the target database. The sending reducer completes before the message is delivered. It doesn't wait for that call to run. To learn the result of a reducer call, the sending module can declare an `on_result` reducer, which SpacetimeDB runs in the sending database after the other database has run the call.

This page calls the database that sends the message the **sending database**, and the database whose reducer runs the **receiving database**. The receiving reducer is an ordinary reducer. Nothing marks it as callable from other databases, and the receiving module needs no changes to accept calls.

:::note
Outbox tables can be declared in Rust, TypeScript, C#, and C++ modules. A database with a module in any of these languages can call a database with a module in any other.
:::

## Why databases call each other

Applications often grow past a single database. A game might run a lobby and shard the game world, so that each world scales on its own and a busy world doesn't slow down the others. A company might keep accounts, billing, and its product in separate databases that different teams own and publish on their own schedules. These databases still need to communicate or coordinate. For example, the lobby sends players into a world, and the product tells billing that a customer upgraded.

Reducers are designed to be atomic and side-effect free. This means reducers can't make network requests, so without async IDC, these messages would otherwise have to be delivered by a service outside of the database, for example via a client, an external service, or a [procedure](../00200-functions/00400-procedures.md). If the caller crashes after the lobby removes a player but before the world admits them, the player is lost. If it retries after a timeout that hid a success, it could end up adding the player twice. Each developer would have to handle retries, deduplication, ordering, and credentials separately.

## Async IDC guarantees

By contrast, Spacetime async IDC provides a set of important guarantees that reduces complexity for the developer. When an outbox makes a call to another database, Spacetime delivers the call with these guarantees:

- **Atomic with the sending transaction** An outbox row is part of the transaction that inserts it. If the transaction commits, SpacetimeDB sends the call. If it rolls back, nothing is sent.
- **Exactly once semantics** Spacetime retries delivery until the receiving database answers, and the receiving database discards duplicates, so the receiving reducer runs once for each row. This invariant is maintained across crashes and server restarts, without any additional work from the module developer.
- **In order** Calls through one outbox table to one database run in the order their rows were inserted. Calls through different outbox tables, or to different databases, are not ordered relative to each other. Deliveries may be pipelined, but receiving calls and `on_result` callbacks retain stream order. A later receiving call can run before an earlier call's `on_result`; do not use that callback as a barrier for later receiving calls.
- **Durable first** Spacetime sends a call only after the transaction that inserted it is durable, so the receiving database never acts on a call from a transaction that the sending database could lose in a crash.
- **Non-blocking** The sending reducer finishes as soon as its transaction commits. The receiving database doesn't need to be available at the time of the call. The call will be made once the receiving database is available.
- **Authenticated** In the receiving reducer, `ctx.sender` is the sending database's identity. Spacetime authenticates all async IDC calls, so one database can't pose as another.
- **Type-checked** The sending module compiles against bindings generated from the receiving module, so a misspelled parameter or a wrong type is a compile error. If the receiving reducer's parameters change later, calls built from the old bindings fail with an error instead of being read with the wrong types.

Together, these let you split an application into databases that scale, deploy, and fail independently, while each call between them is sent if and only if its transaction commits, and runs exactly once, in order.

:::note
This is similar in spirit to actor systems like BEAM/Erlang or Scala Akka, but with the added guarantees and conveniences of a relational database.
:::

Note that async IDC doesn't make two databases commit together. The receiving reducer runs later, in its own transaction, and it can fail after the sending transaction has committed. If mutual or "synchronous commit" is important for your use case, use `on_result` to undo or record the work in the sending database, as the example below does. This is sometimes referred to as the "Saga Pattern".

## Example: lobby & game world

This example has two databases. Players wait in `lobby` and play in `game-world`. The lobby removes a player from its waiting list and sends them to the world in one transaction. The world contains up to two players, so that it's easy to fill. Once it's full, it turns players away, and the lobby puts them back on the waiting list.

The project has a directory for each module and a `spacetime.json` file:

```text
my-game/
├── spacetime.json
├── game_world/
└── lobby/
```

### Receiving reducer

In the `game_world` module, write `admit_player` as an ordinary reducer. It may turn away a player by failing with an error message, which rolls back the transaction:

<Tabs groupId="server-language" queryString>
<TabItem value="typescript" label="TypeScript">

```typescript
// game_world/src/index.ts
import { schema, table, t, SenderError } from 'spacetimedb/server';

const maxPlayers = 2n;

const player = table({ public: true }, { name: t.string().primaryKey() });

const spacetimedb = schema({ player });
export default spacetimedb;

export const admitPlayer = spacetimedb.reducer(
  { name: t.string() },
  (ctx, { name }) => {
    if (ctx.db.player.count() >= maxPlayers) {
      throw new SenderError('The world is full');
    }
    ctx.db.player.insert({ name });
  }
);
```

A reducer fails by throwing a `SenderError`, and its message is the error.

</TabItem>
<TabItem value="csharp" label="C#">

```csharp
// game_world/Lib.cs
using SpacetimeDB;

public static partial class Module
{
    const ulong MaxPlayers = 2;

    [SpacetimeDB.Table(Accessor = "Player", Public = true)]
    public partial struct Player
    {
        [SpacetimeDB.PrimaryKey]
        public string Name;
    }

    [SpacetimeDB.Reducer]
    public static void AdmitPlayer(ReducerContext ctx, string name)
    {
        if (ctx.Db.Player.Count >= MaxPlayers)
        {
            throw new Exception("The world is full");
        }
        ctx.Db.Player.Insert(new Player { Name = name });
    }
}
```

A reducer fails by throwing an exception, and the exception's message is the error.

</TabItem>
<TabItem value="rust" label="Rust">

```rust
// game_world/src/lib.rs
use spacetimedb::{reducer, table, ReducerContext, Table};

const MAX_PLAYERS: u64 = 2;

#[table(accessor = player, public)]
pub struct Player {
    #[primary_key]
    name: String,
}

#[reducer]
pub fn admit_player(ctx: &ReducerContext, name: String) -> Result<(), String> {
    if ctx.db.player().count() >= MAX_PLAYERS {
        return Err("The world is full".to_string());
    }
    ctx.db.player().insert(Player { name });
    Ok(())
}
```

A reducer fails by returning `Err`, and the `String` is the error message.

</TabItem>
<TabItem value="cpp" label="C++">

```cpp
// game_world/src/lib.cpp
#include <spacetimedb.h>

using namespace SpacetimeDB;

constexpr uint64_t MAX_PLAYERS = 2;

struct Player {
    std::string name;
};
SPACETIMEDB_STRUCT(Player, name)
SPACETIMEDB_TABLE(Player, player, Public)
FIELD_PrimaryKey(player, name)

SPACETIMEDB_REDUCER(admit_player, ReducerContext ctx, std::string name) {
    if (ctx.db[player].count() >= MAX_PLAYERS) {
        return Err("The world is full");
    }
    ctx.db[player].insert(Player{name});
    return Ok();
}
```

</TabItem>
</Tabs>

### Generate the receiver bindings

The sending module needs **receiver bindings**: code generated from the receiving module, in the sending module's language, that describes the receiving module's reducers. To set them up, list the receiving database in the sending database's `dependencies` in `spacetime.json`:

```json
{
  "server": "local",
  "database": "lobby",
  "module-path": "./lobby",
  "dependencies": [{ "name": "game_world", "database": "game-world" }],
  "children": [{ "database": "game-world", "module-path": "./game_world", "parent": "lobby" }]
}
```

`parent` makes `game-world` a child database of `lobby` when it's first published, so that it inherits the lobby's team permissions. Async IDC doesn't require this; any database can call another on the same server.

`name` is the name of the directory created for the generated code. `database` must match another target in the same `spacetime.json`; here, it selects the `game-world` child's local `./game_world` module source. It does not fetch a deployed database's schema, so the receiving module's source must be available locally. Next generate the bindings:

```bash
spacetime generate lobby
```

<Tabs groupId="server-language" queryString>
<TabItem value="typescript" label="TypeScript">

This writes the bindings for `game_world` to `lobby/src/remote_bindings/game_world`.

</TabItem>
<TabItem value="csharp" label="C#">

This writes the bindings for `game_world` to `lobby/remote_bindings/game_world`, in the `RemoteBindings.GameWorld` namespace. The module's project compiles them like any other source file.

</TabItem>
<TabItem value="rust" label="Rust">

This writes the bindings for `game_world` to `lobby/src/remote_bindings/game_world`, and declares them in `lobby/src/remote_bindings/mod.rs`.

</TabItem>
<TabItem value="cpp" label="C++">

This writes the bindings for `game_world` to `lobby/remote_bindings/game_world/bindings.h`. The module includes them as `<game_world/bindings.h>`, with `remote_bindings` on its include path, as the `basic-cpp` template sets up.

</TabItem>
</Tabs>

Generate them again whenever the receiving module's reducers change. [`spacetime dev`](./00200-spacetime-dev.md#receiver-dependencies) regenerates them before each build. See [Receiver dependencies](../../00300-resources/00100-cli-reference/00300-spacetime-json.md#receiver-dependencies) for other ways to configure them.

### Declare an outbox and send calls

In the `lobby` module, declare the outbox table, a reducer that sends players to a world, and an `on_result` reducer that handles rejections:

<Tabs groupId="server-language" queryString>
<TabItem value="typescript" label="TypeScript">

```typescript
// lobby/src/index.ts
import { schema, table, t, SenderError } from 'spacetimedb/server';
import gw from './remote_bindings/game_world';

const waitingPlayer = table(
  { public: true },
  { name: t.string().primaryKey() }
);

// Each row is a call to `admitPlayer` in a game world.
const admitPlayerOutbox = table(
  { outbox: { receiver: gw.reducers.admitPlayer } },
  {
    msgId: t.u64().primaryKey().autoInc(),
    world: gw.identity().target(),
    name: t.string(),
  }
);

const spacetimedb = schema({ waitingPlayer, admitPlayerOutbox });
export default spacetimedb;

export const joinLobby = spacetimedb.reducer(
  { name: t.string() },
  (ctx, { name }) => {
    ctx.db.waitingPlayer.insert({ name });
  }
);

export const sendToWorld = spacetimedb.reducer(
  { name: t.string(), world: gw.identity() },
  (ctx, { name, world }) => {
    if (!ctx.db.waitingPlayer.name.delete(name)) {
      throw new SenderError(`${name} is not in the lobby`);
    }
    // The call is sent if, and only if, this transaction commits.
    ctx.db.admitPlayerOutbox.insert({ msgId: 0n, world, name });
  }
);

export const onAdmitPlayerResult = spacetimedb.reducer(
  { onResult: admitPlayerOutbox },
  { row: admitPlayerOutbox.rowType, result: t.result(t.unit(), t.string()) },
  (ctx, { row, result }) => {
    if ('err' in result) {
      // The world turned the player away, so put them back in the lobby.
      console.warn(`${row.name} was not admitted: ${result.err}`);
      ctx.db.waitingPlayer.insert({ name: row.name });
    }
  }
);
```

</TabItem>
<TabItem value="csharp" label="C#">

```csharp
// lobby/Lib.cs
using SpacetimeDB;
using Gw = RemoteBindings.GameWorld;

public static partial class Module
{
    [SpacetimeDB.Table(Accessor = "WaitingPlayer", Public = true)]
    public partial struct WaitingPlayer
    {
        [SpacetimeDB.PrimaryKey]
        public string Name;
    }

    // Each row is a call to `AdmitPlayer` in a game world.
    [SpacetimeDB.Table(Accessor = "AdmitPlayerOutbox", Outbox = typeof(Gw.Reducers.AdmitPlayer))]
    public partial struct AdmitPlayerOutbox
    {
        [SpacetimeDB.PrimaryKey, SpacetimeDB.AutoInc]
        public ulong MsgId;

        [SpacetimeDB.Target]
        public Gw.Identity World;

        public string Name;
    }

    [SpacetimeDB.Reducer]
    public static void JoinLobby(ReducerContext ctx, string name)
    {
        ctx.Db.WaitingPlayer.Insert(new WaitingPlayer { Name = name });
    }

    [SpacetimeDB.Reducer]
    public static void SendToWorld(ReducerContext ctx, string name, Gw.Identity world)
    {
        if (!ctx.Db.WaitingPlayer.Name.Delete(name))
        {
            throw new Exception($"{name} is not in the lobby");
        }
        // The call is sent if, and only if, this transaction commits.
        ctx.Db.AdmitPlayerOutbox.Insert(new AdmitPlayerOutbox { MsgId = 0, World = world, Name = name });
    }

    [SpacetimeDB.Reducer, SpacetimeDB.OnResult(typeof(AdmitPlayerOutbox))]
    public static void OnAdmitPlayerResult(ReducerContext ctx, AdmitPlayerOutbox row, Result<Unit, string> result)
    {
        if (result is Result<Unit, string>.ErrR(var error))
        {
            // The world turned the player away, so put them back in the lobby.
            Log.Warn($"{row.Name} was not admitted: {error}");
            ctx.Db.WaitingPlayer.Insert(new WaitingPlayer { Name = row.Name });
        }
    }
}
```

</TabItem>
<TabItem value="rust" label="Rust">

```rust
// lobby/src/lib.rs
mod remote_bindings;

use remote_bindings::game_world;
use spacetimedb::{reducer, table, ReducerContext, Table};

#[table(accessor = waiting_player, public)]
pub struct WaitingPlayer {
    #[primary_key]
    name: String,
}

// Each row is a call to `admit_player` in a game world.
#[table(accessor = admit_player_outbox, outbox(game_world::admit_player))]
pub struct AdmitPlayerOutbox {
    #[primary_key]
    #[auto_inc]
    msg_id: u64,
    #[target]
    world: game_world::Identity,
    name: String,
}

#[reducer]
pub fn join_lobby(ctx: &ReducerContext, name: String) {
    ctx.db.waiting_player().insert(WaitingPlayer { name });
}

#[reducer]
pub fn send_to_world(ctx: &ReducerContext, name: String, world: game_world::Identity) -> Result<(), String> {
    if !ctx.db.waiting_player().name().delete(&name) {
        return Err(format!("{name} is not in the lobby"));
    }
    // The call is sent if, and only if, this transaction commits.
    ctx.db
        .admit_player_outbox()
        .insert(AdmitPlayerOutbox { msg_id: 0, world, name });
    Ok(())
}

#[reducer(on_result(admit_player_outbox))]
pub fn on_admit_player_result(ctx: &ReducerContext, row: AdmitPlayerOutbox, result: Result<(), String>) {
    if let Err(error) = result {
        // The world turned the player away, so put them back in the lobby.
        log::warn!("{} was not admitted: {error}", row.name);
        ctx.db.waiting_player().insert(WaitingPlayer { name: row.name });
    }
}
```

</TabItem>
<TabItem value="cpp" label="C++">

```cpp
// lobby/src/lib.cpp
#include <spacetimedb.h>
#include <game_world/bindings.h>

using namespace SpacetimeDB;
namespace gw = game_world;

struct WaitingPlayer {
    std::string name;
};
SPACETIMEDB_STRUCT(WaitingPlayer, name)
SPACETIMEDB_TABLE(WaitingPlayer, waiting_player, Public)
FIELD_PrimaryKey(waiting_player, name)

// Each row is a call to `admit_player` in a game world.
struct AdmitPlayerOutbox {
    uint64_t msg_id;
    gw::Identity world;
    std::string name;
};
SPACETIMEDB_STRUCT(AdmitPlayerOutbox, msg_id, world, name)
SPACETIMEDB_OUTBOX_TABLE(AdmitPlayerOutbox, admit_player_outbox, Private, gw::reducers::admit_player)
FIELD_PrimaryKeyAutoInc(admit_player_outbox, msg_id)
FIELD_Target(admit_player_outbox, world)

SPACETIMEDB_REDUCER(join_lobby, ReducerContext ctx, std::string name) {
    ctx.db[waiting_player].insert(WaitingPlayer{name});
    return Ok();
}

SPACETIMEDB_REDUCER(send_to_world, ReducerContext ctx, std::string name, gw::Identity world) {
    if (!ctx.db[waiting_player_name].delete_by_key(name)) {
        return Err(name + " is not in the lobby");
    }
    // The call is sent if, and only if, this transaction commits.
    ctx.db[admit_player_outbox].insert(AdmitPlayerOutbox{0, world, name});
    return Ok();
}

SPACETIMEDB_REDUCER_ON_RESULT(admit_player_outbox, on_admit_player_result,
                              ReducerContext ctx, AdmitPlayerOutbox row, OutboxResult result) {
    if (result.is_err()) {
        // The world turned the player away, so put them back in the lobby.
        LOG_WARN(row.name + " was not admitted: " + result.unwrap_err());
        ctx.db[waiting_player].insert(WaitingPlayer{row.name});
    }
    return Ok();
}
```

</TabItem>
</Tabs>

For clarity, the rest of this page uses the "canonical names" for tables and columns. Canonical names are the names that are used in SQL and the CLI, such as `admit_player_outbox`. Canonical names are distinguished from "accessor names", which are used as identifiers in source code and follow each language's conventions.

`admit_player_outbox` is the outbox table. Its outbox option declares the reducer it calls, `admit_player` from the `game_world` bindings, and each of its rows corresponds to a single reducer call. `msg_id` identifies the row and the call. `world` is the target column, which holds the identity of the database to call. `name` supplies the `name` parameter of `admit_player`. [Outbox tables](#outbox-tables) describes these rules in full.

`send_to_world` removes the player from `waiting_player` and inserts a row into the outbox, in the same transaction. If the player isn't waiting, the reducer fails, its transaction rolls back, and no call is sent.

`on_admit_player_result` is the outbox's `on_result` reducer. After `admit_player` has run in the world, Spacetime runs `on_admit_player_result` on the lobby database, passing it the row and the result of the call. If the world turned the player away, it puts them back on the waiting list. See [Handling results](#handling-results).

### Try it

With a local server running (`spacetime start`), publish both databases:

```bash
spacetime publish
```

The output includes each database's identity, which `spacetime list` also shows:

```text
Created new database with name: game-world, identity: c200a4f81288f09fafa9b3f785cf16732df3bea71a81cfaf3647e23cbc417e52
```

Add three players to the lobby, and send each of them to the world:

```bash
spacetime call lobby join_lobby alice
spacetime call lobby join_lobby bob
spacetime call lobby join_lobby carol
spacetime call lobby send_to_world alice {world_identity}
spacetime call lobby send_to_world bob {world_identity}
spacetime call lobby send_to_world carol {world_identity}
```

where _world_identity_ is the identity of `game-world`. For example:

```bash
spacetime call lobby send_to_world alice c200a4f81288f09fafa9b3f785cf16732df3bea71a81cfaf3647e23cbc417e52
```

The world allows the first two players to join:

```bash
spacetime sql game-world "SELECT * FROM player"
```

```text
 name
---------
 "alice"
 "bob"
```

It turns `carol` away, so the lobby's `on_result` reducer puts `carol` back on the waiting list:

```bash
spacetime sql lobby "SELECT * FROM waiting_player"
```

```text
 name
---------
 "carol"
```

We can see in the lobby's log, by running `spacetime logs lobby`, the reason why: `carol was not admitted: The world is full`.

## Outbox tables

An outbox table's rows are calls to one reducer in another database. To declare one, give a table the outbox option with a reducer from the receiver bindings. Its columns must follow these rules:

- **One message ID** The primary key must be a single `u64` column with auto-increment. If a `0` value is specified, Spacetime will automatically assign the ID on insert. The column can have any name.
- **One target** The target column references the identity of the database to call. It must have the identity type from the receiving module's bindings, and be marked as the target. A plain `Identity` column can't be the target. The column can have any name.
- **One column for each parameter** For each parameter of the receiving reducer, exactly one column must have the same name and type. The columns can be in any order. To give a column a different name, map it to its parameter with an alias. The message ID and target columns can supply parameters too.

The table can have other columns. Spacetime doesn't send them, but they stay on the row, so the `on_result` reducer can read them. This version of the lobby's outbox records when each call was requested, and specifies the `name` of the column as `player_name`:

<Tabs groupId="server-language" queryString>
<TabItem value="typescript" label="TypeScript">

```typescript
const admitPlayerOutbox = table(
  { outbox: { receiver: gw.reducers.admitPlayer } },
  {
    msgId: t.u64().primaryKey().autoInc(),
    world: gw.identity().target(),
    // Supplies the `name` parameter of admitPlayer.
    playerName: t.string().param({ name: 'name' }),
    // Not sent. The onResult reducer can read it.
    requestedAt: t.timestamp(),
  }
);
```

- `outbox: { receiver: gw.reducers.admitPlayer }` in the options of `table()` declares the outbox and the reducer it calls.
- The message ID column is `t.u64().primaryKey().autoInc()`.
- The target column is `gw.identity().target()`.
- A column supplies the parameter whose name in the bindings matches the column's key. `.param({ name: 'name' })` maps a column to a parameter with another name.

</TabItem>
<TabItem value="csharp" label="C#">

```csharp
[SpacetimeDB.Table(Accessor = "AdmitPlayerOutbox", Outbox = typeof(Gw.Reducers.AdmitPlayer))]
public partial struct AdmitPlayerOutbox
{
    [SpacetimeDB.PrimaryKey, SpacetimeDB.AutoInc]
    public ulong MsgId;

    [SpacetimeDB.Target]
    public Gw.Identity World;

    // Supplies the `name` parameter of AdmitPlayer.
    [SpacetimeDB.Param("name")]
    public string PlayerName;

    // Not sent. The OnResult reducer can read it.
    public Timestamp RequestedAt;
}
```

- `Outbox = typeof(Gw.Reducers.AdmitPlayer)` in `[Table]` declares the outbox and the reducer it calls.
- The message ID column is a `ulong` marked `[PrimaryKey, AutoInc]`.
- The target column is a `Gw.Identity` marked `[Target]`.
- A field supplies the parameter whose name is the field's name in snake case, so a `PlayerName` field would supply a `player_name` parameter. `[Param("name")]` maps a field to a parameter with another name, and takes the parameter's name in snake case.
- If the row type has several tables, `[Target]` and `[Param]` take a `Table` to apply to only one of them, such as `[Target(Table = "AdmitPlayerOutbox")]`.
- Outbox tables must be declared in the module's own project, not in a library project it references.

</TabItem>
<TabItem value="rust" label="Rust">

```rust
use spacetimedb::{table, Timestamp};

#[table(accessor = admit_player_outbox, outbox(game_world::admit_player))]
pub struct AdmitPlayerOutbox {
    #[primary_key]
    #[auto_inc]
    msg_id: u64,
    #[target]
    world: game_world::Identity,
    // Supplies the `name` parameter of admit_player.
    #[param(name = name)]
    player_name: String,
    // Not sent. The on_result reducer can read it.
    requested_at: Timestamp,
}
```

- `outbox(game_world::admit_player)` in `#[table(...)]` declares the outbox and the reducer it calls.
- The message ID column is a `u64` marked `#[primary_key]` and `#[auto_inc]`.
- The target column is a `game_world::Identity` marked `#[target]`.
- A field supplies the parameter with the same name. `#[param(name = name)]` maps a field to a parameter with another name.

</TabItem>
<TabItem value="cpp" label="C++">

```cpp
struct AdmitPlayerOutbox {
    uint64_t msg_id;
    gw::Identity world;
    // Supplies the `name` parameter of admit_player.
    std::string player_name;
    // Not sent. The on_result reducer can read it.
    Timestamp requested_at;
};
SPACETIMEDB_STRUCT(AdmitPlayerOutbox, msg_id, world, player_name, requested_at)
SPACETIMEDB_OUTBOX_TABLE(AdmitPlayerOutbox, admit_player_outbox, Private, gw::reducers::admit_player)
FIELD_PrimaryKeyAutoInc(admit_player_outbox, msg_id)
FIELD_Target(admit_player_outbox, world)
FIELD_Param(admit_player_outbox, player_name, name)
```

- `SPACETIMEDB_OUTBOX_TABLE(...)`, in place of `SPACETIMEDB_TABLE`, declares the outbox and the reducer it calls.
- The message ID column is a `uint64_t` marked with `FIELD_PrimaryKeyAutoInc`.
- The target column is a `gw::Identity` marked with `FIELD_Target`.
- A field supplies the parameter with the same name. `FIELD_Param` maps a field to a parameter with another name.
- Several tables can share a row type. `FIELD_Target` and `FIELD_Param` take a table name, so they apply to only that table.

</TabItem>
</Tabs>

An outbox table can be public, and can have indexes and constraints like any other table. It can't also be a [schedule table](../00300-tables/00500-schedule-tables.md) or an [event table](../00300-tables/00550-event-tables.md).

Outbox rows are insert-only. Module code can insert and read them, but can't update or delete them. SpacetimeDB deletes each row once its call is finished: after the receiving database has run the call, and after the `on_result` reducer, if there is one, has run. Until then, the row shows that the call is pending, so you can list pending calls with SQL:

```bash
spacetime sql lobby "SELECT * FROM admit_player_outbox"
```

### Generated outbox declarations

You can always declare an outbox by manually specifying the table and types. However, the receiver bindings can also declare an outbox for you, with a message ID column, a target column, and a column for each parameter of the reducer:

<Tabs groupId="server-language" queryString>
<TabItem value="typescript" label="TypeScript">

`gw.outbox.admitPlayer()` returns an outbox table with a `msgId` message ID column and a `target` column:

```typescript
const spacetimedb = schema({
  waitingPlayer,
  admitPlayerOutbox: gw.outbox.admitPlayer(),
});

// Inside a reducer:
ctx.db.admitPlayerOutbox.insert({ msgId: 0n, target: world, name });
```

Like `table()`, it takes an optional `name`. Without one, the table is named after its key in `schema()`. It can't declare an outbox for a reducer with a parameter named `msgId` or `target`. For that reducer, use `table()` to manually declare an outbox table, and give the message ID and target columns other names.

</TabItem>
<TabItem value="csharp" label="C#">

Put `[Outbox]` on an empty `partial struct`, in place of `[Table]`, and pass it the reducer from the bindings. It declares the struct as an outbox table with a `MsgId` message ID column, a `Target` column, and a column for each parameter, named in Pascal case:

```csharp
[Outbox(typeof(Gw.Reducers.AdmitPlayer), Accessor = "AdmitPlayerOutbox")]
public partial struct AdmitPlayerOutbox { }

// Inside a reducer:
ctx.Db.AdmitPlayerOutbox.Insert(new AdmitPlayerOutbox { MsgId = 0, Target = world, Name = name });
```

Like `[Table]`, it takes an `Accessor`, and optionally a `Name` and `Public`. It can't declare an outbox for a reducer with a parameter named `msg_id` or `target`. For that reducer, use `[Table]` to manually declare an outbox table, and give the message ID and target columns other names.

</TabItem>
<TabItem value="rust" label="Rust">

`outbox!(game_world::admit_player)` declares an `admit_player_outbox` table, with an `AdmitPlayerOutbox` row type, a `msg_id` message ID column and a `target` column:

```rust
spacetimedb::outbox!(game_world::admit_player);

// Inside a reducer:
ctx.db.admit_player_outbox().insert(AdmitPlayerOutbox { msg_id: 0, target: world, name });
```

For the `admit_player(name: String)` reducer above, this creates `AdmitPlayerOutbox` with `msg_id: u64`, `target: game_world::Identity`, and `name: String`, accessed through `ctx.db.admit_player_outbox()`. Insert `msg_id: 0` to allocate the message ID. Optional `accessor = custom_outbox` and `name = "custom_outbox"` arguments override the accessor and canonical table name. The receiver must be in scope as a module identifier. If its arguments include `msg_id` or `target`, or you need multiple outboxes for the same reducer or extra columns, declare the table manually instead.

Rust receiver bindings now use `mod.rs` as their root. Regenerate older bindings and remove any obsolete `#[path = "remote_bindings/game_world/lib.rs"]` override; the normal `mod remote_bindings;` declaration works with the generated directory structure.

</TabItem>
<TabItem value="cpp" label="C++">

`SPACETIMEDB_OUTBOX_FOR` declares a private outbox table whose row type, `outbox_row`, the bindings generate for each reducer. The row has a `msg_id` message ID column and a `target` column:

```cpp
SPACETIMEDB_OUTBOX_FOR(gw::reducers::admit_player, admit_player_outbox)
using AdmitPlayerOutbox = gw::reducers::admit_player::outbox_row;

// Inside a reducer:
ctx.db[admit_player_outbox].insert(AdmitPlayerOutbox{0, world, name});
```

It takes an optional third argument, the table's name, such as `"admit_player_calls"`. The bindings don't generate a row type for a reducer with a parameter named `msg_id` or `target`, or a parameter whose name is a C++ keyword. For that reducer, use `SPACETIMEDB_OUTBOX_TABLE` to manually declare an outbox table.

</TabItem>
</Tabs>

## Receiving calls

The receiving reducer can be any reducer that clients can call, which excludes [lifecycle reducers](../00200-functions/00300-reducers/00500-lifecycle.md), scheduled reducers, and `on_result` reducers. It runs in its own transaction, like a call from a client, and `ctx.sender` is the sending database's identity. If it fails, its changes roll back, and the error goes back to the sending database.

A receiving reducer is still an ordinary reducer, so clients and any other database can call it too. To accept calls only from databases you trust, keep their identities in a table, and check `ctx.sender` against it. This version of the world's `admit_player` accepts calls only from trusted lobbies:

<Tabs groupId="server-language" queryString>
<TabItem value="typescript" label="TypeScript">

```typescript
const trustedLobby = table({}, { identity: t.identity().primaryKey() });

const spacetimedb = schema({ player, trustedLobby });
export default spacetimedb;

export const admitPlayer = spacetimedb.reducer(
  { name: t.string() },
  (ctx, { name }) => {
    if (!ctx.db.trustedLobby.identity.find(ctx.sender)) {
      throw new SenderError('Only a trusted lobby can admit players');
    }
    ctx.db.player.insert({ name });
  }
);
```

</TabItem>
<TabItem value="csharp" label="C#">

```csharp
[SpacetimeDB.Table(Accessor = "TrustedLobby")]
public partial struct TrustedLobby
{
    [SpacetimeDB.PrimaryKey]
    public Identity Identity;
}

[SpacetimeDB.Reducer]
public static void AdmitPlayer(ReducerContext ctx, string name)
{
    if (ctx.Db.TrustedLobby.Identity.Find(ctx.Sender) is null)
    {
        throw new Exception("Only a trusted lobby can admit players");
    }
    ctx.Db.Player.Insert(new Player { Name = name });
}
```

</TabItem>
<TabItem value="rust" label="Rust">

```rust
#[table(accessor = trusted_lobby)]
pub struct TrustedLobby {
    #[primary_key]
    identity: Identity,
}

#[reducer]
pub fn admit_player(ctx: &ReducerContext, name: String) -> Result<(), String> {
    if ctx.db.trusted_lobby().identity().find(ctx.sender()).is_none() {
        return Err("Only a trusted lobby can admit players".to_string());
    }
    ctx.db.player().insert(Player { name });
    Ok(())
}
```

</TabItem>
<TabItem value="cpp" label="C++">

```cpp
struct TrustedLobby {
    Identity identity;
};
SPACETIMEDB_STRUCT(TrustedLobby, identity)
SPACETIMEDB_TABLE(TrustedLobby, trusted_lobby, Private)
FIELD_PrimaryKey(trusted_lobby, identity)

SPACETIMEDB_REDUCER(admit_player, ReducerContext ctx, std::string name) {
    if (!ctx.db[trusted_lobby_identity].find(ctx.sender())) {
        return Err("Only a trusted lobby can admit players");
    }
    ctx.db[player].insert(Player{name});
    return Ok();
}
```

</TabItem>
</Tabs>

Fill the table the way you'd manage any allow list, for example with a reducer that only an administrator can call. See [Admin and moderator roles](../../00250-how-to/01200-common-app-patterns/00200-admin-roles.md).

:::warning
Spacetime runs the receiving database's [`client_connected`](../00200-functions/00300-reducers/00500-lifecycle.md#client-connected) and [`client_disconnected`](../00200-functions/00300-reducers/00500-lifecycle.md#client-disconnected) reducers around every call from another database, with `ctx.sender` set to the sending database and no JWT. If `client_connected` rejects the sending database, for example because it requires a JWT, the call isn't delivered, and the sending database keeps retrying it until `client_connected` accepts it. Likewise, a `client_connected` reducer that creates a row for each new identity creates one for each sending database.
:::

## Handling results

To learn the result of each call, declare an `on_result` reducer for the outbox. It takes the outbox row and the result of the call:

<Tabs groupId="server-language" queryString>
<TabItem value="typescript" label="TypeScript">

```typescript
export const onAdmitPlayerResult = spacetimedb.reducer(
  { onResult: admitPlayerOutbox },
  { row: admitPlayerOutbox.rowType, result: t.result(t.unit(), t.string()) },
  (ctx, { row, result }) => {
    if ('err' in result) {
      // The call failed, and result.err says why.
    }
  }
);
```

</TabItem>
<TabItem value="csharp" label="C#">

```csharp
[SpacetimeDB.Reducer, SpacetimeDB.OnResult(typeof(AdmitPlayerOutbox))]
public static void OnAdmitPlayerResult(ReducerContext ctx, AdmitPlayerOutbox row, Result<Unit, string> result)
{
    if (result is Result<Unit, string>.ErrR(var error))
    {
        // The call failed, and `error` says why.
    }
}
```

`[OnResult]` takes the outbox table's row type. If the row type has more than one outbox table, also give the table's accessor, as in `[OnResult(typeof(AdmitPlayerOutbox), Table = "AdmitPlayerOutbox")]`. The reducer must take the `ReducerContext`, the row, and a `Result<Unit, string>`, and the compiler reports an error otherwise.

</TabItem>
<TabItem value="rust" label="Rust">

```rust
#[reducer(on_result(admit_player_outbox))]
pub fn on_admit_player_result(ctx: &ReducerContext, row: AdmitPlayerOutbox, result: Result<(), String>) {
    if let Err(error) = result {
        // The call failed, and `error` says why.
    }
}
```

</TabItem>
<TabItem value="cpp" label="C++">

```cpp
SPACETIMEDB_REDUCER_ON_RESULT(admit_player_outbox, on_admit_player_result,
                              ReducerContext ctx, AdmitPlayerOutbox row, OutboxResult result) {
    if (result.is_err()) {
        // The call failed, and result.unwrap_err() says why.
    }
    return Ok();
}
```

</TabItem>
</Tabs>

Spacetime runs the `on_result` reducer in the sending database once for each row, in the same transaction that deletes the row from the outbox, so it never runs twice for one call and never misses one. An outbox can have at most one `on_result` reducer. Without one, the outbox is fire-and-forget: Spacetime deletes each row once its call is finished, and nothing reports how it went.

Clients can't call an `on_result` reducer. Like a scheduled reducer, it's private, so only SpacetimeDB, the database owner, and team collaborators can run it.

The result depends on what happened in the receiving database:

| What happened | Result | Retried |
| --- | --- | --- |
| The receiving reducer succeeded. | Success | No |
| The receiving reducer returned or threw an error. | The error's message | No |
| The receiving reducer panicked or ran out of energy. | An error describing the failure | No |
| The receiving database doesn't have the reducer, or the reducer's parameters don't match the bindings. | An error describing the mismatch | No |
| The receiving database couldn't be reached, or its `client_connected` reducer rejected the call. | None yet | Yes, until one of the outcomes above happens |

Spacetime never retries a call once it has a result. Calls from one outbox to one database run in order, so retrying a call that fails every time would hold up every call behind it. To try again, insert a new row, for example from the `on_result` reducer.

If the `on_result` reducer itself fails, its changes roll back, but SpacetimeDB still deletes the row, and doesn't run the `on_result` reducer for that row again.

## Target identities

A target column's type comes from the receiving module's bindings. Each set of bindings has its own identity type, so the compiler rejects a row that sends one module's reducer to an identity meant for another module. In the database and to clients, the column is an ordinary `Identity`.

The type records which module you mean to call. It doesn't check that the identity belongs to a database running that module. A call to a database that doesn't have a matching reducer fails with an error. A call to an identity of a database which doesn't exist is never delivered, and Spacetime keeps retrying it indefinitely until it is removed from the outbox.

A reducer can take a target as an argument, as `send_to_world` does, or read one from a table column of the same type. To call back the database that called you, look up `ctx.sender` in a table of databases you trust, and use the identity in the row that the lookup returns.

<Tabs groupId="server-language" queryString>
<TabItem value="typescript" label="TypeScript">

The target type is `gw.identity()`. A plain `Identity` can't be a target, but index lookups on a column of the target's type accept one.

</TabItem>
<TabItem value="csharp" label="C#">

The target type is `Gw.Identity`. Convert a plain `Identity` to it explicitly, as in `(Gw.Identity)identity`. A `Gw.Identity` converts back to a plain `Identity` implicitly.

</TabItem>
<TabItem value="rust" label="Rust">

The target type is `game_world::Identity`. Wrap a plain `Identity` to get one: `game_world::Identity(identity)`. An index on a column of this type can't be used for lookups, so iterate over the table and compare instead.

</TabItem>
<TabItem value="cpp" label="C++">

The target type is `game_world::Identity`. Construct one from a plain `Identity` explicitly: `game_world::Identity{identity}`.

</TabItem>
</Tabs>

## Changing a receiving reducer

Receiver bindings capture the receiving reducer's name and parameters when you generate them, and each call carries a hash of that signature. The receiving database checks the hash before running the reducer. After you add, remove, rename, or reorder a parameter, or change its type, calls built from older bindings fail without running, including calls that were already waiting in an outbox. The sending database's `on_result` reducer receives an error like this one:

```text
IDC reducer signature mismatch for admit_player: expected 085a98d187205ddd5cb574208fc8f7aa6728c078ae72865f742a48751056824d, got c9d10b4c604f6cb0f1a51826e6b23b0779772ff375d196fd26b0d5754af9b56a
```

To pick up the change, regenerate the bindings and republish the sending database. If the outbox no longer matches the reducer, you get an error that points to the issue with parameters:

<Tabs groupId="server-language" queryString>
<TabItem value="typescript" label="TypeScript">

The sending module fails when it loads, so publishing it fails:

```text
TypeError: Outbox requires exactly one column for receiver parameter 'level'
```

</TabItem>
<TabItem value="csharp" label="C#">

The sending module fails to compile:

```text
error STDB0046: AdmitPlayerOutbox has no column for parameter `level` of admit_player. Add a column named like it, or mark one with [Param("level")].
```

</TabItem>
<TabItem value="rust" label="Rust">

The sending module fails to compile:

```text
error: outbox has no column matching remote reducer parameter `level`
```

</TabItem>
<TabItem value="cpp" label="C++">

The compiler checks `FIELD_Target`, `FIELD_Param`, and the `on_result` reducer's parameters, and the remaining checks run when the module is published. Publishing fails with an error that names the problem, the parameter, and the outbox table:

```text
ERROR_CONSTRAINT_REGISTRATION_OUTBOX_NO_COLUMN_FOR_PARAM_level_admit_player_outbox
```

</TabItem>
</Tabs>

Adding a column to an outbox table follows the usual [automatic migration](./00500-migrations/00200-automatic-migrations.md) rules, so the new column needs a default value.

To change a reducer without failing calls from databases that haven't regenerated their bindings, add a new reducer beside the old one, and remove the old one once every sending database has moved to the new one. Renaming the function that implements a reducer doesn't affect sending databases, as long as the reducer's name in the database stays the same.

## Current limitations

- The sending and receiving databases must be published to the same server or cluster. A database can't call a database on another server, such as a database on Maincloud from a self-hosted one.
- Receiver bindings are generated from the receiving module's source code, so the sending module's project needs a copy of it. They can't be generated from a published database alone.
- Receiver bindings include only the receiving module's own reducers, not the reducers of its [submodules](./00600-modules.md).
- Outbox rows can't be updated or deleted, so a pending call can't be cancelled.
- A call that can't be delivered, for example because no database has the target identity, stays pending and holds up later calls through the same outbox to the same database.

## Next steps

- See [Receiver dependencies](../../00300-resources/00100-cli-reference/00300-spacetime-json.md#receiver-dependencies) for every way to configure receiver bindings in `spacetime.json`.
- Learn how [transactions](./00100-transactions-atomicity.md) make each reducer's changes, including its outbox rows, all-or-nothing.
- Use a [schedule table](../00300-tables/00500-schedule-tables.md) to call a reducer in the same database at a later time.
