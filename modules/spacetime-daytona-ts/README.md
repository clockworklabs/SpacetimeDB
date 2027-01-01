# @spacetimedb/daytona

Let users run commands in temporary Daytona sandboxes from your SpacetimeDB
application. Daytona provides the Linux machine, and SpacetimeDB keeps track of
who owns each sandbox, which commands ran, and whether they succeeded.

Each request is saved in the database first, and a scheduled procedure sends it
to Daytona. If the server restarts or a request to Daytona fails, the submodule
checks the result with Daytona before it takes further action. Your app decides
who can create sandboxes and run commands.

## Install

Run this in your SpacetimeDB TypeScript module directory:

```bash
npm install @spacetimedb/daytona
```

Requires SpacetimeDB SDK, CLI, and server 2.12 or later.

You also need a Daytona API key that can manage sandboxes and run commands in
them. Creating a sandbox uses paid Daytona credits.

## Integrate into an application

This module lets each allowed user create a sandbox, run commands in it, read
the output, and delete it:

```ts
import { ScheduleAt } from 'spacetimedb';
import {
  schema,
  SenderError,
  t,
  table,
  type InferSchema,
  type TransactionCtx,
} from 'spacetimedb/server';
import * as daytona from '@spacetimedb/daytona/submodule';
import {
  client,
  daytonaTick,
  sandboxState,
  executionState,
} from '@spacetimedb/daytona';

// Identities allowed to run code. Each run spends Daytona credits.
const allowed = table(
  { name: 'allowed' },
  { identity: t.identity().primaryKey() }
);

const spacetimedb = schema(
  { daytona, daytonaTick, allowed },
  {
    env: { DAYTONA_API_KEY: t.string() },
  }
);
export default spacetimedb;

type Tx = TransactionCtx<InferSchema<typeof spacetimedb>>;

const sandboxes = client({
  submodule: (tx: Tx) => tx.as.daytona,
  namespace: 'daytona',
  image: 'daytona-base',
  ttlMinutes: 10,
});

// Each allowed SpacetimeDB identity owns its own sandboxes.
const owner = (tx: Tx) => {
  if (!tx.db.allowed.identity.find(tx.sender))
    throw new SenderError('not_allowed');
  return tx.sender.toHexString();
};

export const init = spacetimedb.init(tx => {
  tx.db.allowed.insert({ identity: tx.sender });
  tx.db.daytonaTick.insert({
    scheduledId: 0n,
    scheduledAt: ScheduleAt.interval(3_000_000n), // every 3 seconds
  });
});

export const maintain = spacetimedb.procedure(
  { onSchedule: daytonaTick },
  { tick: daytonaTick.rowType },
  t.unit(),
  ctx => {
    sandboxes.reconcile(ctx, ctx.env.DAYTONA_API_KEY);
    return {};
  }
);

export const createSandbox = spacetimedb.procedure(
  { requestKey: t.string() },
  t.u64(),
  (ctx, args) =>
    ctx.withTx(tx => sandboxes.createSandbox(tx, { owner: owner(tx), ...args }))
);
export const runCommand = spacetimedb.procedure(
  { sandboxId: t.u64(), requestKey: t.string(), command: t.string() },
  t.u64(),
  (ctx, args) =>
    ctx.withTx(tx => sandboxes.runCommand(tx, { owner: owner(tx), ...args }))
);
export const cancelExecution = spacetimedb.reducer(
  { executionId: t.u64() },
  (ctx, args) => sandboxes.cancelExecution(ctx, { owner: owner(ctx), ...args })
);
export const deleteSandbox = spacetimedb.reducer(
  { sandboxId: t.u64() },
  (ctx, args) => {
    sandboxes.deleteSandbox(ctx, { owner: owner(ctx), ...args });
  }
);
export const getExecutionOutput = spacetimedb.procedure(
  { executionId: t.u64() },
  t.object('ExecutionOutput', { output: t.string(), truncated: t.bool() }),
  (ctx, { executionId }) =>
    sandboxes.getExecutionOutput(ctx, ctx.env.DAYTONA_API_KEY, {
      owner: ctx.withTx(owner),
      executionId,
    })
);
const sandboxStatus = t.object('SandboxStatus', {
  id: t.u64(),
  state: sandboxState,
  error: t.string().optional(),
});
const runStatus = t.object('RunStatus', {
  id: t.u64(),
  sandboxId: t.u64(),
  state: executionState,
  error: t.string().optional(),
  hasOutput: t.bool(),
});
export const mySandboxes = spacetimedb.view(
  { public: true },
  t.array(sandboxStatus),
  ctx =>
    [...ctx.db.daytona.sandbox.owner.filter(ctx.sender.toHexString())].map(
      ({ id, state, error }) => ({ id, state, error })
    )
);
export const myExecutions = spacetimedb.view(
  { public: true },
  t.array(runStatus),
  ctx => {
    const rows = [];
    for (const sandbox of ctx.db.daytona.sandbox.owner.filter(
      ctx.sender.toHexString()
    )) {
      if (sandbox.state.tag === 'Deleted') continue;
      for (const run of ctx.db.daytona.execution.sandboxId.filter(sandbox.id)) {
        const { id, sandboxId, state, error, finishedAt, remoteId } = run;
        rows.push({
          id,
          sandboxId,
          state,
          error,
          hasOutput: !!finishedAt && !!remoteId,
        });
      }
    }
    return rows;
  }
);
```

Publish with the API key in your shell. It is stored privately in the database:

```bash
DAYTONA_API_KEY='...' spacetime publish my-app
```

To replace the key later, set the new value and run
`spacetime publish my-app --env-only`. Use a key from the same Daytona
organization, or the submodule can't find the sandboxes it already created.

`init` only runs when a database is first created. To add the submodule to an
existing database, run the two inserts inside `init` once, from a reducer only
your admins can call.

Subscribe to `mySandboxes` and `myExecutions` in the browser.

1. Call `createSandbox` and wait for that sandbox to become `Ready`.
2. Call `runCommand` and follow its execution ID in `myExecutions`.
3. When `hasOutput` is true, call `getExecutionOutput` with that ID.
4. Call `deleteSandbox` to remove the sandbox and its files.

Use a new request key for each new operation. If the client loses a reply,
retry with the same key and arguments. The [playground](./example) shows
how to run Python and stop a command.

Anyone who can call `createSandbox` and `runCommand` can run any code in a
sandbox and spend your Daytona credits, so `owner` only accepts identities in
the `allowed` table. `init` adds the identity that publishes the database.
Add others from a reducer that only allowed identities can call, as the
[example](https://github.com/clockworklabs/SpacetimeDB/tree/master/modules/spacetime-daytona-ts/example/spacetimedb/src/index.ts)
does with `grantAccess`. Anyone you allow can then allow others.

Always set the owner on the server, and keep the API key out of anything a
client can read.

## API

`client(options)` takes:

- `submodule`: returns the mounted submodule from a transaction.
- `namespace`: a short name for this installation, made of lowercase letters,
  digits, and `-`, starting with a letter, at most 16 characters. Use a
  different one for each installation in the same database. Wait for existing
  sandboxes to expire before changing the namespace. The submodule checks
  the namespace on each sandbox to verify ownership.
- `image`: name or ID of a Daytona v2 Linux image. The sandbox blocks outbound
  connections, so the image must include every tool your commands need.
- `commandTimeoutSeconds`: time allowed per command, 1 to 3,600 seconds.
  The default is 60 seconds.
- `ttlMinutes`: how long a sandbox lives, 1 to 60. Daytona deletes it after
  that, including during server outages.
- `maxSandboxesPerOwner`: 1 to 8 (default 2). A sandbox counts until it is `Deleted`.
- `toolboxOrigins`: the HTTPS origins allowed to receive the API key when
  running commands. By default the client accepts regional Daytona proxies under
  `daytona.app`. Check a new origin with Daytona before you add it, and keep
  client input out of this list.

An invalid namespace, an empty image name, or an out-of-range limit causes
`daytona.invalid_config` at module load. Before sending a command, the worker
checks the sandbox's toolbox origin. If the origin is outside the allowed list,
the command stays `Queued` with `daytona.untrusted_toolbox` in `error`.

It returns:

- `createSandbox(tx, { owner, requestKey })` records a new sandbox and returns
  its ID. Calling it again with the same request key returns the same sandbox.
- `runCommand(tx, { owner, sandboxId, requestKey, command })` records a command
  and returns its ID. The sandbox must be `Ready` with no command still
  running. Calling it again with the same request key and command returns the
  same command.
- `runPython(tx, { owner, sandboxId, requestKey, code })` runs Python source
  with `python3 -c` and returns the command ID. The image needs `python3`.
- `cancelExecution(tx, { owner, executionId })` stops a queued or running
  command. The sandbox and its files stay available. If Daytona reports a
  `SIGKILL` and the Stop response was lost, the command shows `Failed` because
  the cause is uncertain.
- `getExecutionOutput(ctx, apiKey, { owner, executionId })` returns
  `{ output, truncated }` for a finished command, read from Daytona. Output is
  limited to 16,384 characters and is not stored in SpacetimeDB, so it is gone
  once the sandbox is deleted.
- `deleteSandbox(tx, { owner, sandboxId })` stops new commands at once.
  `reconcile` deletes the sandbox in Daytona.
- `reconcile(ctx, apiKey)` sends queued requests to Daytona and checks on ones
  that were interrupted. Each call handles at most one sandbox and one command,
  so run it on a schedule.

A sandbox's `state` is `Queued`, `Creating`, `Ready`, `Unavailable`, `Unknown`,
`Deleting`, or `Deleted`. A command's `state` is `Queued`, `Submitting`,
`Running`, `Succeeded`, `Failed`, `Cancelled`, or `Unknown`. `Succeeded` means exit code 0.
Both keep the latest error code in `error`.

`Unknown` means Daytona may have done the work but the submodule could not
confirm it. The submodule does not repeat the request. Check the sandbox in
Daytona, or delete it. An `Unknown` command blocks new commands in its sandbox,
and an `Unknown` sandbox still counts toward its owner's limit.

If Daytona rejects creation, the row becomes `Deleted` with an error. Use a
new request key to try again. If the response is lost, the submodule looks
up the sandbox by name. It releases the slot when Daytona reports the
sandbox missing at least one minute after its expected expiry.

Each command starts a separate process in the same file system.
Commands and Python source can contain up to 4 KiB. Request keys can contain
up to 128 bytes. Keep untrusted input out of shell commands.

Each installation allows eight active sandboxes and 100 commands per sandbox.
It keeps up to 1,000 sandbox rows, including deleted sandboxes. Cleanup removes
finished commands and deleted sandboxes after 24 hours. After cleanup, a
reused request key creates a new sandbox or command.

Errors reach the caller as `daytona.*` codes from the exported `errors` object:
`invalid_request_key`, `invalid_command`, `request_key_conflict`,
`sandbox_limit`, `history_full`, `sandbox_not_found`, `sandbox_not_ready`,
`execution_pending`, `execution_not_found`, `output_not_ready`, and
`scheduler_only`. A failed
Daytona request reports `daytona.http_<status>`, such as `daytona.http_401` for
a bad key, or `daytona.transport`, `daytona.invalid_response`,
`daytona.untrusted_toolbox`, or `daytona.ownership_mismatch`.

Deleting a sandbox removes its files but cannot undo what a command already did
outside it. Delete sandboxes in Daytona before deleting the database. After
restoring a database backup, check the matching sandboxes in Daytona before
starting the schedule again.

Package entrypoints:

- `@spacetimedb/daytona/submodule` supplies the submodule's tables.
- `@spacetimedb/daytona` exports `client`, `errors`, `daytonaTick`, `sandbox`,
  `execution`, `sandboxState`, `executionState`, and their types.

## Testing

From `modules/spacetime-daytona-ts`:

```bash
pnpm test
pnpm test:local
```

`test:local` needs the SpacetimeDB CLI on `PATH`, or `SPACETIME_BIN` set to it,
and uses a simulated provider. It checks recovery after a restart, rejected
commands, cancellation, and cleanup.

## License

Apache-2.0. See the [license](https://github.com/clockworklabs/SpacetimeDB/blob/master/licenses/apache2.txt).
