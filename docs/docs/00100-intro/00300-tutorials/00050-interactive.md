---
title: Interactive Tutorial
slug: /tutorials/interactive
id: interactive
hide_table_of_contents: true
---

import { OpenPlayground, EditorCode, Run } from '@site/src/components/Playground';

<OpenPlayground />

In this tutorial, we'll learn the three ideas that every SpacetimeDB app is built on: tables, which store your data; reducers, functions that run inside the database to change it; and subscriptions, which keep clients up to date as the data changes.

The playground on the right runs a real SpacetimeDB server in this tab. Press **Start SpacetimeDB**, then follow along: **Run in terminal** types a command for you, and **Load into editor** replaces the module with the code below it. You can open the playground from any docs page with its **Playground** button.

:::note
The CLI's default server here is the one in this tab, so the commands don't need `--server`. You can ignore the `UNSTABLE` warnings that `call`, `sql` and `subscribe` print.
:::

## Tables

A SpacetimeDB database stores its data in tables. You define them in a module, the code that you publish to create a database. The editor starts with this module:

<EditorCode>

```typescript
import { schema, table, t } from 'spacetimedb/server';

const person = table(
  { name: 'person', public: true },
  {
    name: t.string(),
  }
);

const spacetimedb = schema({ person });
export default spacetimedb;

export const add = spacetimedb.reducer({ name: t.string() }, (ctx, { name }) => {
  ctx.db.person.insert({ name });
});
```

</EditorCode>

[`table`](../../00200-core-concepts/00300-tables.md#defining-tables) declares a table named `person`, with one column, `name`, that holds a string. `public: true` lets clients read its rows; [tables are private by default](../../00200-core-concepts/00300-tables/00400-access-permissions.md). `schema` collects the module's tables, and exporting it as the default makes them part of the module. We'll come back to `add` in the next section.

Publish the module to create a database named `playground`. Press **Publish** in the playground, or run:

<Run>

```bash
spacetime publish playground
```

</Run>

The CLI builds the module, uploads it to the server, and creates the database:

```
Created new database with name: playground, identity: c200…
```

The `person` table exists, but it has no rows yet. Query it with SQL:

<Run>

```bash
spacetime sql playground "SELECT * FROM person"
```

</Run>

## Reducers

Clients don't write to tables directly. Instead, they call [reducers](../../00200-core-concepts/00200-functions/00300-reducers/00300-reducers.md), functions in the module that run inside the database. `add` is a reducer: it takes a `name` argument and inserts a row into `person` through `ctx.db`. Call it twice:

<Run>

```bash
spacetime call playground add Ada
```

</Run>

<Run>

```bash
spacetime call playground add Grace
```

</Run>

Then query the table again:

<Run>

```bash
spacetime sql playground "SELECT * FROM person"
```

</Run>

```
 name
---------
 "Ada"
 "Grace"
```

### Reducers are transactions

Each reducer call runs as a transaction: the database keeps all of its changes, or none of them. If a reducer throws an error, the database discards everything it changed.

To see this, change `add` so that it inserts the row first, and only then rejects empty names. Write the new version of the module:

<EditorCode>

```typescript
import { schema, table, t, SenderError } from 'spacetimedb/server';

const person = table(
  { name: 'person', public: true },
  {
    name: t.string(),
  }
);

const spacetimedb = schema({ person });
export default spacetimedb;

export const add = spacetimedb.reducer({ name: t.string() }, (ctx, { name }) => {
  ctx.db.person.insert({ name });
  if (name === '') {
    throw new SenderError('Names must not be empty');
  }
  console.info(`${ctx.sender} added ${name}`);
});
```

</EditorCode>

Press **Publish** to update the database. Then call `add` with an empty name:

<Run>

```bash
spacetime call playground add ""
```

</Run>

The call fails with the reducer's error message:

```
Error: Response text: Names must not be empty
```

[`SenderError`](../../00200-core-concepts/00200-functions/00300-reducers/00600-error-handling.md) tells SpacetimeDB that the caller made a mistake, and sends the message back to them. `add` had already inserted a row with the empty name when it threw, but query the table and you'll find only Ada and Grace:

<Run>

```bash
spacetime sql playground "SELECT * FROM person"
```

</Run>

### Who called the reducer

`ctx.sender` is the [identity](../../00200-core-concepts/00200-functions/00300-reducers/00400-reducer-context.md) of whoever called the reducer, so a module can decide what each caller is allowed to do. The new `add` logs it with `console.info`. Call `add` again, then read the database's logs:

<Run>

```bash
spacetime call playground add Linus
```

</Run>

<Run>

```bash
spacetime logs playground
```

</Run>

The logs show the failed call from before, then the identity that added Linus:

```
ERROR: add: Names must not be empty
 INFO: add spacetimedb_module:…: c200… added Linus
```

The CLI logged in to the server when the playground started, so that identity is the CLI's.

## Changing a table

Modules change as an app grows. When you publish a new version, SpacetimeDB [migrates the database](../../00200-core-concepts/00100-databases/00500-migrations/00200-automatic-migrations.md) to it and keeps the existing rows. Add an `age` column to `person`:

<EditorCode>

```typescript
import { schema, table, t, SenderError } from 'spacetimedb/server';

const person = table(
  { name: 'person', public: true },
  {
    name: t.string(),
    age: t.u32().default(0),
  }
);

const spacetimedb = schema({ person });
export default spacetimedb;

export const add = spacetimedb.reducer({ name: t.string() }, (ctx, { name }) => {
  ctx.db.person.insert({ name, age: 0 });
  if (name === '') {
    throw new SenderError('Names must not be empty');
  }
  console.info(`${ctx.sender} added ${name}`);
});
```

</EditorCode>

The rows already in the table have no age, so the new column needs a [default value](../../00200-core-concepts/00300-tables/00250-default-values.md): `.default(0)`. `add` now sets `age` for the rows it inserts.

Press **Publish**. This time, the CLI shows a migration plan and asks before it continues:

```
▸ Created column in table person
    + age: U32 (default: U32(
    0,
))
!!! Warning: All clients will be disconnected due to breaking schema changes

The above changes will BREAK existing clients. Do you want to proceed? [y/N]
```

Clients that were built for the old version of the table don't know about the new column, so they'll need to reconnect. Nothing is connected to this database yet, so type `y` in terminal 1 and press Enter. Then query the table:

<Run>

```bash
spacetime sql playground "SELECT * FROM person"
```

</Run>

Every existing row now has an `age` of `0`.

## Subscriptions

`spacetime sql` reads the table once. A [subscription](../../00200-core-concepts/00400-subscriptions.md) is a query that stays open: the database sends the rows that match it, then sends an update every time those rows change. This is how clients keep their own copy of the data up to date, without asking for it again.

Subscribe to the `person` table in terminal 2:

<Run terminal={2}>

```bash
spacetime subscribe playground "SELECT * FROM person" --print-initial-update
```

</Run>

The first update holds the rows that are already in the table. `--print-initial-update` prints it; without that option, the CLI prints only the changes that come after. Now add someone in terminal 1, and watch terminal 2:

<Run>

```bash
spacetime call playground add Margaret
```

</Run>

The new row arrives in terminal 2 as soon as the reducer's transaction commits:

```
{"person":{"deletes":[],"inserts":[{"name":"Margaret","age":0}]}}
```

A subscription can also filter rows. This one stops the first subscription with Ctrl-C, then subscribes only to the rows named Barbara:

<Run terminal={2} interrupt>

```bash
spacetime subscribe playground "SELECT * FROM person WHERE name = 'Barbara'"
```

</Run>

Add two people, and only one of them shows up in terminal 2:

<Run>

```bash
spacetime call playground add Alan
```

</Run>

<Run>

```bash
spacetime call playground add Barbara
```

</Run>

The database sends each subscriber only the changes to rows that its query matches, so clients get the data they asked for and nothing else.

## What's next?

You've defined a table, changed its rows with reducers, migrated it to a new schema, and watched changes arrive through a subscription. The database runs in this tab: it keeps running as you move between docs pages, and reloading starts it over.

:::note
In the playground, `spacetime build` doesn't type-check your module, because the playground can't run the TypeScript compiler. The editor underlines type errors instead.
:::

In a real app, the client is your own code, using one of SpacetimeDB's SDKs to call reducers and subscribe to queries. To build one, start with a quickstart, such as the [TypeScript quickstart](../00200-quickstarts/00400-typescript.md) or the [React quickstart](../00200-quickstarts/00100-react.md). To learn more about each idea in this tutorial, read [Tables](../../00200-core-concepts/00300-tables.md), [Reducers](../../00200-core-concepts/00200-functions/00300-reducers/00300-reducers.md) and [Subscriptions](../../00200-core-concepts/00400-subscriptions.md).

