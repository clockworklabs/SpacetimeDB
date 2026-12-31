import { Timestamp, type Identity } from 'spacetimedb';
import {
  Range,
  SenderError,
  type InferSchema,
  type ReducerCtx,
} from 'spacetimedb/server';
import submodule from './submodule.js';
import { api, ProviderError, type Http, type RemoteSandbox } from './api.js';
import type { Sandbox, Execution } from './model.js';

export type DaytonaTx = ReducerCtx<InferSchema<typeof submodule>>;
type HostTx = { timestamp: Timestamp; databaseIdentity: Identity };
type Procedure<Tx> = {
  sender: Identity;
  databaseIdentity: Identity;
  http: Http;
  withTx<T>(body: (tx: Tx) => T): T;
};

export interface DaytonaConfig<Tx> {
  submodule(tx: Tx): DaytonaTx;
  /** Distinguishes installations within the same database. */
  namespace: string;
  image: string;
  ttlMinutes: number;
  commandTimeoutSeconds?: number;
  maxSandboxesPerOwner?: number;
  /** HTTPS origins approved to receive the Daytona credential. */
  toolboxOrigins?: string[];
}

const SECOND = 1_000_000n;
const RETENTION = 86_400n * SECOND;
const MAX_SANDBOXES = 8;
const MAX_SANDBOX_ROWS = 1000;
const MAX_EXECUTIONS = 100;
const later = (now: Timestamp, delay: bigint) =>
  new Timestamp(now.microsSinceUnixEpoch + delay);
const due = (now: Timestamp) =>
  new Range<Timestamp>(null, { tag: 'included', value: now });
function fail(code: string): never {
  throw new SenderError(`daytona.${code}`);
}
function key(value: string): void {
  if (!value || new TextEncoder().encode(value).length > 128)
    fail('invalid_request_key');
}
function errorCode(error: unknown): string {
  return error instanceof ProviderError
    ? error.message
    : 'daytona.operation_failed';
}
function rejected(error: unknown): boolean {
  return (
    error instanceof ProviderError &&
    error.status !== undefined &&
    [400, 401, 403, 404, 422, 429].includes(error.status)
  );
}
function missing(error: unknown): boolean {
  return error instanceof ProviderError && error.status === 404;
}

/** Host reducers authorize callers and supply the owner key. */
export function client<Tx extends HostTx>(config: DaytonaConfig<Tx>) {
  const timeout = config.commandTimeoutSeconds ?? 60;
  const maxOwned = config.maxSandboxesPerOwner ?? 2;
  if (
    !/^[a-z][a-z0-9-]{0,15}$/.test(config.namespace) ||
    !config.image.trim() ||
    !Number.isInteger(timeout) ||
    timeout < 1 ||
    timeout > 3600 ||
    !Number.isInteger(config.ttlMinutes) ||
    config.ttlMinutes < 1 ||
    config.ttlMinutes > 60 ||
    !Number.isInteger(maxOwned) ||
    maxOwned < 1 ||
    maxOwned > MAX_SANDBOXES
  ) {
    throw new Error('daytona.invalid_config');
  }
  const db = (tx: Tx) => config.submodule(tx).db;
  function owned(tx: Tx, owner: string, id: bigint): Sandbox {
    const row = db(tx).sandbox.id.find(id);
    if (!row || row.owner !== owner) fail('sandbox_not_found');
    return row;
  }

  function labels(ctx: { databaseIdentity: Identity }, row: Sandbox) {
    return {
      database: ctx.databaseIdentity.toHexString(),
      installation: config.namespace,
      request: row.remoteName,
    };
  }

  function verify(
    ctx: { databaseIdentity: Identity },
    row: Sandbox,
    remote: RemoteSandbox
  ): void {
    for (const [key, value] of Object.entries(labels(ctx, row))) {
      if (remote.labels[key] !== value)
        throw new ProviderError('ownership_mismatch');
    }
    if (row.remoteId !== undefined && row.remoteId !== remote.id)
      throw new ProviderError('ownership_mismatch');
  }

  function updateSandbox(
    ctx: Procedure<Tx>,
    claimed: Sandbox,
    patch: Partial<Sandbox>,
    delay = 10n * SECOND
  ) {
    ctx.withTx(tx => {
      const row = db(tx).sandbox.id.find(claimed.id);
      if (row?.claim !== claimed.claim) return;
      db(tx).sandbox.id.update({
        ...row,
        ...patch,
        checkAt: later(tx.timestamp, delay),
      });
    });
  }
  function updateExecution(
    ctx: Procedure<Tx>,
    claimed: Execution,
    patch: Partial<Execution>,
    finished = false
  ) {
    return ctx.withTx(tx => {
      const row = db(tx).execution.id.find(claimed.id);
      if (row?.claim !== claimed.claim) return false;
      db(tx).execution.id.update({
        ...row,
        ...patch,
        finishedAt: finished ? tx.timestamp : row.finishedAt,
        checkAt:
          patch.checkAt ??
          later(tx.timestamp, finished ? RETENTION : 3n * SECOND),
      });
      return true;
    });
  }

  function reconcileSandbox(
    ctx: Procedure<Tx>,
    service: ReturnType<typeof api>
  ): void {
    const claimed = ctx.withTx(tx => {
      const table = db(tx).sandbox;
      let row: Sandbox | undefined;
      let removed = 0;
      for (const candidate of table.checkAt.filter(due(tx.timestamp))) {
        if (candidate.state.tag === 'Deleted') {
          if (removed++ >= 8) break;
          for (const execution of db(tx).execution.sandboxId.filter(
            candidate.id
          ))
            db(tx).execution.id.delete(execution.id);
          table.id.delete(candidate.id);
        } else if (
          candidate.deleteRequested ||
          candidate.state.tag === 'Queued'
        ) {
          row = candidate;
          break;
        } else row ??= candidate;
      }
      if (!row) return undefined;
      const claimed = {
        ...row,
        claim: row.claim + 1n,
      };
      table.id.update({
        ...claimed,
        checkAt: later(tx.timestamp, 60n * SECOND),
        state: row.state.tag === 'Queued' ? { tag: 'Creating' } : row.state,
        // Bound name lookups if the create response is lost.
        expiresAt:
          row.state.tag === 'Queued'
            ? later(tx.timestamp, BigInt(row.ttlMinutes) * 60n * SECOND)
            : row.expiresAt,
      });
      return {
        ...claimed,
        expired:
          row.expiresAt !== undefined &&
          tx.timestamp.microsSinceUnixEpoch >=
            row.expiresAt.microsSinceUnixEpoch + 60n * SECOND,
      };
    });
    if (!claimed) return;
    try {
      if (claimed.state.tag === 'Queued' && claimed.deleteRequested) {
        updateSandbox(
          ctx,
          claimed,
          { state: { tag: 'Deleted' }, expiresAt: undefined, error: undefined },
          RETENTION
        );
        return;
      }
      let remote: RemoteSandbox;
      if (claimed.state.tag === 'Queued') {
        let remoteId: string;
        try {
          remoteId = service.create(
            claimed.remoteName,
            labels(ctx, claimed),
            claimed.image,
            claimed.ttlMinutes
          );
        } catch (error) {
          if (!rejected(error)) throw error;
          updateSandbox(
            ctx,
            claimed,
            {
              state: { tag: 'Deleted' },
              error: errorCode(error),
              expiresAt: undefined,
            },
            RETENTION
          );
          return;
        }
        updateSandbox(
          ctx,
          claimed,
          { remoteId, state: { tag: 'Creating' } },
          0n
        );
        return;
      }
      try {
        remote = claimed.remoteId
          ? service.sandbox(claimed.remoteId)
          : service.find(labels(ctx, claimed));
      } catch (error) {
        if (!missing(error) || (!claimed.remoteId && !claimed.expired))
          throw error;
        updateSandbox(
          ctx,
          claimed,
          {
            state: { tag: 'Deleted' },
            expiresAt: undefined,
            error: claimed.remoteId ? undefined : errorCode(error),
          },
          RETENTION
        );
        return;
      }
      verify(ctx, claimed, remote);
      const terminal =
        remote.state === 'destroyed' || remote.state === 'deleted';
      if (terminal) {
        updateSandbox(
          ctx,
          claimed,
          { remoteId: remote.id, state: { tag: 'Deleted' }, error: undefined },
          RETENTION
        );
        return;
      }
      if (claimed.deleteRequested) {
        service.delete(remote.id);
        updateSandbox(ctx, claimed, {
          remoteId: remote.id,
          state: { tag: 'Deleting' },
          error: undefined,
        });
        return;
      }
      const expiry =
        remote.expiresAt === undefined ? NaN : Date.parse(remote.expiresAt);
      updateSandbox(
        ctx,
        claimed,
        {
          remoteId: remote.id,
          expiresAt: Number.isFinite(expiry)
            ? new Timestamp(BigInt(expiry) * 1000n)
            : undefined,
          state: {
            tag:
              remote.state === 'running'
                ? 'Ready'
                : remote.state === 'pending' ||
                    remote.state === 'starting' ||
                    remote.state === 'creating' ||
                    remote.state === 'queued'
                  ? 'Creating'
                  : 'Unavailable',
          },
          error: undefined,
        },
        remote.state === 'running' ? 30n * SECOND : 3n * SECOND
      );
    } catch (error) {
      updateSandbox(
        ctx,
        claimed,
        { state: { tag: 'Unknown' }, error: errorCode(error) },
        30n * SECOND
      );
    }
  }

  function reconcileExecution(
    ctx: Procedure<Tx>,
    service: ReturnType<typeof api>
  ): void {
    const work = ctx.withTx(tx => {
      const table = db(tx).execution;
      let row: Execution | undefined;
      let removed = 0;
      for (const candidate of table.checkAt.filter(due(tx.timestamp))) {
        if (!candidate.finishedAt) {
          row = candidate;
          break;
        }
        table.id.delete(candidate.id);
        if (++removed >= 100) break;
      }
      if (!row) return undefined;
      const sandbox = db(tx).sandbox.id.find(row.sandboxId);
      const claimed = {
        ...row,
        claim: row.claim + 1n,
        checkAt: later(tx.timestamp, 60n * SECOND),
      };
      table.id.update(claimed);
      return { row: claimed, sandbox };
    });
    if (!work) return;
    const { row, sandbox } = work;
    if (!sandbox || sandbox.state.tag === 'Deleted') {
      updateExecution(
        ctx,
        row,
        { state: { tag: 'Unknown' }, error: 'daytona.sandbox_deleted' },
        true
      );
      return;
    }
    if (sandbox.deleteRequested || !sandbox.remoteId) {
      updateExecution(ctx, row, {});
      return;
    }
    try {
      const remote = service.sandbox(sandbox.remoteId);
      verify(ctx, sandbox, remote);
      if (remote.state !== 'running') {
        updateExecution(ctx, row, { error: 'daytona.sandbox_not_ready' });
        return;
      }
      const base = service.toolbox(remote);
      const tag = `stdb-${row.id}`;
      let command;
      if (row.state.tag === 'Queued') {
        // Only the worker which commits this transition may submit the command.
        const submit = ctx.withTx(tx => {
          const current = db(tx).execution.id.find(row.id);
          const parent = db(tx).sandbox.id.find(row.sandboxId);
          if (
            current?.claim !== row.claim ||
            current.state.tag !== 'Queued' ||
            !parent ||
            parent.deleteRequested ||
            parent.state.tag !== 'Ready'
          )
            return false;
          db(tx).execution.id.update({
            ...current,
            state: { tag: 'Submitting' },
          });
          return true;
        });
        if (!submit) {
          updateExecution(ctx, row, {});
          return;
        }
        try {
          command = service.submit(
            base,
            tag,
            row.command,
            row.python,
            timeout * 1000
          );
        } catch (error) {
          if (!rejected(error)) throw error;
          updateExecution(
            ctx,
            row,
            { state: { tag: 'Failed' }, error: errorCode(error) },
            true
          );
          return;
        }
      } else {
        command = service.command(base, tag, row.commandId);
      }
      let stopped = row.cancelAcknowledged;
      if (row.cancelRequested && !command.terminal) {
        // Check the claim again before sending Stop.
        if (
          !updateExecution(ctx, row, {
            commandId: command.id,
            checkAt: row.checkAt,
          })
        )
          return;
        // A repeat Stop can return an empty list after Daytona accepted the first one.
        stopped =
          service.cancel(base, tag, command.id) || row.cancelAcknowledged;
        if (
          stopped &&
          !row.cancelAcknowledged &&
          !updateExecution(ctx, row, {
            cancelAcknowledged: true,
            checkAt: row.checkAt,
          })
        )
          return;
        command = service.command(base, tag, command.id);
      }
      let state: Execution['state'];
      if (!command.terminal) state = { tag: 'Running' };
      else if (
        command.reason === 'signaled' &&
        command.signal === 'SIGKILL' &&
        stopped
      )
        state = { tag: 'Cancelled' };
      else if (
        command.exitCode !== 0 ||
        command.reason === 'timed_out' ||
        command.reason === 'signaled'
      )
        state = { tag: 'Failed' };
      else state = { tag: 'Succeeded' };
      updateExecution(
        ctx,
        row,
        {
          commandId: command.id,
          exitCode: command.exitCode,
          error:
            command.reason === 'timed_out'
              ? 'daytona.command_timeout'
              : undefined,
          state,
        },
        command.terminal
      );
    } catch (error) {
      ctx.withTx(tx => {
        const current = db(tx).execution.id.find(row.id);
        if (current?.claim !== row.claim) return;
        db(tx).execution.id.update({
          ...current,
          state:
            current.state.tag === 'Submitting'
              ? { tag: 'Unknown' }
              : current.state,
          error: errorCode(error),
          checkAt: later(
            tx.timestamp,
            current.cancelRequested ? 3n * SECOND : 30n * SECOND
          ),
        });
      });
    }
  }

  type CommandRequest = {
    owner: string;
    sandboxId: bigint;
    requestKey: string;
  };
  function enqueue(
    tx: Tx,
    input: CommandRequest & { command: string },
    python: boolean
  ): bigint {
    const sandbox = owned(tx, input.owner, input.sandboxId);
    key(input.requestKey);
    if (
      !input.command.trim() ||
      input.command.includes('\0') ||
      new TextEncoder().encode(input.command).length > 4096
    )
      fail('invalid_command');
    const table = db(tx).execution;
    const request = JSON.stringify([String(sandbox.id), input.requestKey]);
    const existing = table.request.find(request);
    if (existing) {
      if (existing.command !== input.command || existing.python !== python)
        fail('request_key_conflict');
      return existing.id;
    }
    if (sandbox.deleteRequested || sandbox.state.tag !== 'Ready')
      fail('sandbox_not_ready');
    let count = 0;
    for (const row of table.sandboxId.filter(sandbox.id)) {
      if (!row.finishedAt) fail('command_pending');
      count++;
    }
    if (count >= MAX_EXECUTIONS) fail('history_full');
    const row = table.insert({
      id: 0n,
      sandboxId: sandbox.id,
      request,
      command: input.command,
      python,
      cancelRequested: false,
      cancelAcknowledged: false,
      commandId: undefined,
      state: { tag: 'Queued' },
      exitCode: undefined,
      claim: 0n,
      checkAt: tx.timestamp,
      error: undefined,
      finishedAt: undefined,
    });
    return row.id;
  }

  return {
    createSandbox(
      tx: Tx,
      input: { owner: string; requestKey: string }
    ): bigint {
      key(input.owner);
      key(input.requestKey);
      const table = db(tx).sandbox;
      const request = JSON.stringify([input.owner, input.requestKey]);
      const existing = table.request.find(request);
      if (existing) return existing.id;
      if (table.count() >= MAX_SANDBOX_ROWS) fail('history_full');
      let active = 0;
      let ownerCount = 0;
      for (const row of table.iter()) {
        if (row.state.tag === 'Deleted') continue;
        active++;
        if (row.owner === input.owner) ownerCount++;
      }
      if (active >= MAX_SANDBOXES || ownerCount >= maxOwned)
        fail('sandbox_limit');
      const row = table.insert({
        id: 0n,
        owner: input.owner,
        request,
        remoteName: '',
        image: config.image,
        ttlMinutes: config.ttlMinutes,
        remoteId: undefined,
        state: { tag: 'Queued' },
        deleteRequested: false,
        expiresAt: undefined,
        claim: 0n,
        checkAt: tx.timestamp,
        error: undefined,
        createdAt: tx.timestamp,
      });
      table.id.update({
        ...row,
        remoteName: `stdb-${tx.databaseIdentity.toHexString().slice(0, 12)}-${config.namespace}-${tx.timestamp.microsSinceUnixEpoch.toString(36)}-${row.id.toString(36)}`,
      });
      return row.id;
    },
    runCommand(tx: Tx, input: CommandRequest & { command: string }): bigint {
      return enqueue(tx, input, false);
    },
    runPython(tx: Tx, input: CommandRequest & { code: string }): bigint {
      return enqueue(tx, { ...input, command: input.code }, true);
    },
    cancelExecution(
      tx: Tx,
      input: { owner: string; executionId: bigint }
    ): void {
      const table = db(tx).execution;
      const row = table.id.find(input.executionId);
      if (!row) fail('execution_not_found');
      owned(tx, input.owner, row.sandboxId);
      if (row.finishedAt || row.cancelRequested) return;
      if (row.state.tag === 'Queued') {
        table.id.update({
          ...row,
          state: { tag: 'Cancelled' },
          claim: row.claim + 1n,
          finishedAt: tx.timestamp,
          checkAt: later(tx.timestamp, RETENTION),
          error: undefined,
        });
      } else {
        table.id.update({
          ...row,
          cancelRequested: true,
          checkAt: row.state.tag === 'Submitting' ? row.checkAt : tx.timestamp,
        });
      }
    },
    deleteSandbox(tx: Tx, input: { owner: string; sandboxId: bigint }): void {
      const row = owned(tx, input.owner, input.sandboxId);
      if (row.state.tag === 'Deleted' || row.deleteRequested) return;
      db(tx).sandbox.id.update({
        ...row,
        deleteRequested: true,
        claim: row.claim + 1n,
        checkAt: tx.timestamp,
      });
    },
    getCommandOutput(
      ctx: Procedure<Tx>,
      apiKey: string,
      input: { owner: string; executionId: bigint }
    ): { output: string; truncated: boolean } {
      const { execution, sandbox } = ctx.withTx(tx => {
        const execution = db(tx).execution.id.find(input.executionId);
        if (!execution) fail('execution_not_found');
        const sandbox = owned(tx, input.owner, execution.sandboxId);
        if (!execution.finishedAt || !execution.commandId)
          fail('output_not_ready');
        if (
          !sandbox.remoteId ||
          sandbox.deleteRequested ||
          sandbox.state.tag === 'Deleted'
        )
          fail('sandbox_not_ready');
        return { execution, sandbox };
      });
      try {
        const service = api(ctx.http, apiKey, config.toolboxOrigins);
        const remote = service.sandbox(sandbox.remoteId!);
        verify(ctx, sandbox, remote);
        return service.output(service.toolbox(remote), execution.commandId!);
      } catch (error) {
        throw new SenderError(errorCode(error));
      }
    },
    reconcile(ctx: Procedure<Tx>, apiKey: string): void {
      if (!ctx.sender.equals(ctx.databaseIdentity)) fail('scheduler_only');
      const service = api(ctx.http, apiKey, config.toolboxOrigins);
      reconcileSandbox(ctx, service);
      reconcileExecution(ctx, service);
    },
  };
}
