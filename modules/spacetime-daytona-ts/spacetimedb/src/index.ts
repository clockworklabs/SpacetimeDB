import {
  schema,
  t,
  table,
  type InferSchema,
  type ProcedureCtx,
  type TransactionCtx,
} from 'spacetimedb/server';
import * as daytona from '@spacetimedb/daytona/submodule';
import { Timestamp } from 'spacetimedb';
import { client } from '@spacetimedb/daytona';

const remote = table(
  { public: true },
  {
    id: t.u32().primaryKey(),
    creates: t.u32(),
    submits: t.u32(),
    removed: t.bool(),
    mode: t.string(),
    data: t.string(),
  }
);
const db = schema({ daytona, remote });
export default db;
type Schema = InferSchema<typeof db>;
const sandbox = client({
  submodule: (tx: TransactionCtx<Schema>) => tx.as.daytona,
  namespace: 'test',
  image: 'daytona-base',
  ttlMinutes: 10,
  maxSandboxesPerOwner: 1,
});
type Command = {
  id: string;
  tag: string;
  state: string;
  exitCode?: number;
  reason?: string;
  signal?: string;
};
type State = {
  labels: Record<string, string>;
  commands: Command[];
};
export const init = db.init(ctx => {
  ctx.db.remote.insert({
    id: 0,
    creates: 0,
    submits: 0,
    removed: false,
    mode: 'normal',
    data: JSON.stringify({ labels: {}, commands: [] }),
  });
});
export const create = db.reducer(
  { requestKey: t.string() },
  (ctx, { requestKey }) => {
    sandbox.createSandbox(ctx, { owner: ctx.sender.toHexString(), requestKey });
  }
);
export const run = db.reducer(
  { requestKey: t.string(), command: t.string() },
  (ctx, args) => {
    sandbox.runCommand(ctx, {
      owner: ctx.sender.toHexString(),
      sandboxId: [...ctx.as.daytona.db.sandbox.iter()].find(
        row => row.state.tag !== 'Deleted'
      )!.id,
      ...args,
    });
  }
);
export const python = db.reducer({ code: t.string() }, (ctx, { code }) => {
  sandbox.runPython(ctx, {
    owner: ctx.sender.toHexString(),
    sandboxId: 1n,
    requestKey: 'python',
    code,
  });
});
export const cancel = db.reducer(ctx => {
  const latest = [...ctx.as.daytona.db.execution.iter()].find(
    r => !r.finishedAt
  )!;
  sandbox.cancelExecution(ctx, {
    owner: ctx.sender.toHexString(),
    executionId: latest.id,
  });
});
export const otherOwner = db.reducer(ctx => {
  sandbox.deleteSandbox(ctx, { owner: 'another-owner', sandboxId: 1n });
});
export const createAndDeleteAsOther = db.reducer(ctx => {
  const owner = 'another-owner';
  const sandboxId = sandbox.createSandbox(ctx, { owner, requestKey: 'other' });
  sandbox.deleteSandbox(ctx, { owner, sandboxId });
});
export const remove = db.reducer(ctx => {
  sandbox.deleteSandbox(ctx, {
    owner: ctx.sender.toHexString(),
    sandboxId: [...ctx.as.daytona.db.sandbox.iter()].find(
      row => row.state.tag !== 'Deleted'
    )!.id,
  });
});
export const mode = db.reducer({ mode: t.string() }, (ctx, args) => {
  const row = ctx.db.remote.id.find(0)!;
  ctx.db.remote.id.update({ ...row, mode: args.mode });
});

type Http = Parameters<typeof sandbox.reconcile>[0]['http'];

function provider(ctx: ProcedureCtx<Schema>): Http {
  return {
    fetch(url, options) {
      const outcome = ctx.withTx(tx => {
        const row = tx.db.remote.id.find(0)!;
        const state = JSON.parse(row.data) as State;
        const path = url.replace(/^https:\/\/[^/]+/, '');
        const body = JSON.parse(options?.body ?? '{}') as Record<
          string,
          string
        >;
        const result = (
          data: object | string,
          status = 200,
          lost = false,
          hold = false
        ) => {
          tx.db.remote.id.update({ ...row, data: JSON.stringify(state) });
          return { data, status, lost, hold };
        };
        if (path === '/sandboxes' && options?.method === 'POST') {
          if (row.mode === 'rejected') return result({}, 422);
          if (row.mode === 'lost_request') return result({}, 200, true);
          const input = JSON.parse(options.body!) as {
            labels: Record<string, string>;
          };
          state.labels = input.labels;
          row.creates++;
          row.removed = false;
          if (row.mode === 'late_delete') {
            const parent = [...tx.as.daytona.db.sandbox.iter()].find(
              parent => parent.state.tag !== 'Deleted'
            )!;
            sandbox.deleteSandbox(tx, {
              owner: parent.owner,
              sandboxId: parent.id,
            });
          }
        } else if (
          path.startsWith('/sandboxes/') &&
          options?.method === 'DELETE'
        ) {
          row.removed = true;
          return result({}, 200, row.mode === 'lost_delete');
        }
        if (path.startsWith('/sandboxes/search?labels='))
          return result({
            sandboxes: row.removed
              ? []
              : [{ id: 'remote-1', name: state.labels.request }],
          });
        if (path.startsWith('/sandboxes')) {
          if (row.mode === 'brief_outage') {
            row.mode = 'normal';
            return result({}, 503);
          }
          if (row.removed) return result({}, 404);
          return result(
            {
              id: 'remote-1',
              status: 'running',
              labels: state.labels,
              toolbox_proxy_url:
                'https://proxy.ric-1.us-east.daytona.app/toolbox',
              lifecycle_policy: { timeout_at: '2030-01-01T00:00:00Z' },
            },
            200,
            row.mode === 'lost_create' && options?.method === 'POST'
          );
        }
        if (path.endsWith('/processes')) {
          if (row.mode === 'before_send') return result({}, 200, true);
          if (row.mode === 'submit_rejected') return result({}, 400);
          row.submits++;
          const running = body.shellCommand === 'sleep 30';
          const process: Command = {
            id: 'command-' + row.submits,
            tag: body.tag,
            state: running ? 'running' : 'terminal',
            exitCode: running
              ? undefined
              : Number(/exit (\d+)/.exec(body.shellCommand)?.[1] ?? 0),
          };
          state.commands.push(process);
          return result(
            process,
            200,
            row.mode === 'lost_reply',
            row.mode === 'hold_reply'
          );
        }
        if (path.endsWith('/processes:kill')) {
          const process = state.commands.find(c => c.tag === body.tag)!;
          if (row.mode === 'delayed_stop' || row.mode === 'missed_stop') {
            const missed = row.mode === 'missed_stop';
            row.mode = 'killed_first';
            if (missed) return result({}, 200, true);
            return result({ processIds: [process.id] });
          }
          process.state = 'terminal';
          if (row.mode === 'finished_first') {
            process.exitCode = 0;
            return result({ processIds: [] });
          }
          process.reason = row.mode === 'timeout' ? 'timed_out' : 'signaled';
          process.signal = 'SIGKILL';
          if (row.mode === 'killed_first') return result({ processIds: [] });
          return result(
            { processIds: [process.id] },
            200,
            row.mode === 'lost_stop'
          );
        }
        if (path.includes('/logs?')) {
          if (row.mode === 'logs_unavailable') return result({}, 503);
          return result({
            frames: [{ data: 'Total: 25\n' }],
            eof: true,
            truncatedHead: false,
          });
        }
        if (path.includes('?tag='))
          return result({
            items: state.commands.filter(c => c.tag === path.split('?tag=')[1]),
          });
        return result(
          state.commands.find(c => c.id === path.split('/').at(-1)) ?? {}
        );
      });
      // Hold the command until the test releases it or stops the host.
      if (outcome.hold) {
        while (
          ctx.withTx(tx => tx.db.remote.id.find(0)!.mode === 'hold_reply')
        ) {
          // The test controls the release through the mode reducer.
        }
      }
      if (outcome.lost) throw new Error('simulated lost response');
      return {
        status: outcome.status,
        json: () => outcome.data,
      };
    },
  };
}

export const reconcile = db.procedure(t.unit(), ctx => {
  sandbox.reconcile(ctx, 'fixture');
  return {};
});

export const output = db.procedure(
  { executionId: t.u64(), otherOwner: t.bool() },
  t.object('CommandOutput', { output: t.string(), truncated: t.bool() }),
  (ctx, { executionId, otherOwner }) =>
    sandbox.getCommandOutput(
      {
        sender: ctx.sender,
        databaseIdentity: ctx.databaseIdentity,
        withTx: body => ctx.withTx(body),
        http: provider(ctx),
      },
      'fixture',
      {
        owner: otherOwner ? 'another-owner' : ctx.sender.toHexString(),
        executionId,
      }
    )
);

// Only this test module advances due times and substitutes the remote service.
export const poll = db.procedure(t.unit(), ctx => {
  ctx.withTx(tx => {
    const table = tx.as.daytona.db.sandbox;
    const mode = tx.db.remote.id.find(0)!.mode;
    for (const row of table.iter()) {
      if (row.state.tag !== 'Deleted' || mode === 'expire_history') {
        table.id.update({
          ...row,
          checkAt:
            row.checkAt.microsSinceUnixEpoch < tx.timestamp.microsSinceUnixEpoch
              ? row.checkAt
              : tx.timestamp,
          expiresAt: mode === 'expired' ? new Timestamp(0n) : row.expiresAt,
        });
      }
    }
    for (const row of tx.as.daytona.db.execution.iter()) {
      if (!row.finishedAt)
        tx.as.daytona.db.execution.id.update({ ...row, checkAt: tx.timestamp });
    }
  });
  sandbox.reconcile(
    {
      sender: ctx.databaseIdentity,
      databaseIdentity: ctx.databaseIdentity,
      withTx: body => ctx.withTx(body),
      http: provider(ctx),
    },
    'fixture'
  );
  return {};
});
