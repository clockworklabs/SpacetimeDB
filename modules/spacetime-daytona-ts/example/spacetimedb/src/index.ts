import {
  schema,
  table,
  t,
  ScheduleAt,
  SenderError,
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

const operator = table(
  { name: 'operator' },
  { identity: t.identity().primaryKey() }
);
const spacetimedb = schema(
  { daytona, daytonaTick, operator },
  {
    env: { DAYTONA_API_KEY: t.string() },
  }
);
export default spacetimedb;

const daytonaClient = client({
  submodule: (tx: TransactionCtx<InferSchema<typeof spacetimedb>>) =>
    tx.as.daytona,
  namespace: 'daytona',
  image: 'daytona-base',
  ttlMinutes: 10,
  maxSandboxesPerOwner: 1,
});

export const init = spacetimedb.init(ctx => {
  ctx.db.operator.insert({ identity: ctx.sender });
  ctx.db.daytonaTick.insert({
    scheduledId: 0n,
    scheduledAt: ScheduleAt.interval(3_000_000n),
  });
});

export const grantAccess = spacetimedb.reducer(
  { identity: t.identity() },
  (ctx, { identity }) => {
    if (!ctx.db.operator.identity.find(ctx.sender))
      throw new SenderError('daytona.operator_only');
    if (!ctx.db.operator.identity.find(identity))
      ctx.db.operator.insert({ identity });
  }
);

function owner(ctx: TransactionCtx<InferSchema<typeof spacetimedb>>): string {
  if (!ctx.db.operator.identity.find(ctx.sender))
    throw new SenderError('daytona.operator_only');
  return ctx.sender.toHexString();
}

export const createSandbox = spacetimedb.procedure(
  { requestKey: t.string() },
  t.u64(),
  (ctx, args) =>
    ctx.withTx(tx =>
      daytonaClient.createSandbox(tx, { owner: owner(tx), ...args })
    )
);
export const runPython = spacetimedb.procedure(
  { sandboxId: t.u64(), requestKey: t.string(), code: t.string() },
  t.u64(),
  (ctx, args) =>
    ctx.withTx(tx => daytonaClient.runPython(tx, { owner: owner(tx), ...args }))
);
export const cancelExecution = spacetimedb.reducer(
  { executionId: t.u64() },
  (ctx, args) =>
    daytonaClient.cancelExecution(ctx, { owner: owner(ctx), ...args })
);
export const deleteSandbox = spacetimedb.reducer(
  { sandboxId: t.u64() },
  (ctx, args) => {
    daytonaClient.deleteSandbox(ctx, { owner: owner(ctx), ...args });
  }
);
export const getExecutionOutput = spacetimedb.procedure(
  { executionId: t.u64() },
  t.object('ExecutionOutput', { output: t.string(), truncated: t.bool() }),
  (ctx, { executionId }) =>
    daytonaClient.getExecutionOutput(ctx, ctx.env.DAYTONA_API_KEY, {
      owner: ctx.withTx(owner),
      executionId,
    })
);
export const reconcileDaytona = spacetimedb.procedure(
  { onSchedule: daytonaTick },
  { tick: daytonaTick.rowType },
  t.unit(),
  ctx => {
    daytonaClient.reconcile(ctx, ctx.env.DAYTONA_API_KEY);
    return {};
  }
);

export const canManage = spacetimedb.view(
  { public: true },
  t.array(operator.rowType),
  ctx => {
    const row = ctx.db.operator.identity.find(ctx.sender);
    return row ? [row] : [];
  }
);
const sandboxStatus = t.object('SandboxStatus', {
  id: t.u64(),
  state: sandboxState,
  expiresAt: t.timestamp().optional(),
  error: t.string().optional(),
  deleteRequested: t.bool(),
});
const runStatus = t.object('RunStatus', {
  id: t.u64(),
  sandboxId: t.u64(),
  requestKey: t.string(),
  state: executionState,
  exitCode: t.i32().optional(),
  error: t.string().optional(),
  finished: t.bool(),
  hasOutput: t.bool(),
  cancelRequested: t.bool(),
});
export const mySandboxes = spacetimedb.view(
  { public: true },
  t.array(sandboxStatus),
  ctx =>
    [...ctx.db.daytona.sandbox.owner.filter(ctx.sender.toHexString())].map(
      ({ id, state, expiresAt, error, deleteRequested }) => ({
        id,
        state,
        expiresAt,
        error,
        deleteRequested,
      })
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
      for (const {
        id,
        sandboxId,
        request,
        state,
        exitCode,
        error,
        finishedAt,
        remoteId,
        cancelRequested,
      } of ctx.db.daytona.execution.sandboxId.filter(sandbox.id)) {
        rows.push({
          id,
          sandboxId,
          requestKey: JSON.parse(request)[1],
          state,
          exitCode,
          error,
          finished: !!finishedAt,
          hasOutput: !!finishedAt && !!remoteId,
          cancelRequested,
        });
      }
    }
    return rows;
  }
);
