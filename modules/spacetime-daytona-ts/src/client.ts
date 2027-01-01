import type { Identity, Timestamp } from 'spacetimedb';
import {
  SenderError,
  type InferSchema,
  type ReducerCtx,
} from 'spacetimedb/server';
import submodule from './submodule.js';
import { api, type Http } from './api.js';
import type { Sandbox } from './model.js';
import { errors } from './errors.js';
import { createReconciler, errorCode, later, RETENTION } from './reconcile.js';

export type DaytonaTx = ReducerCtx<InferSchema<typeof submodule>>;
export type HostTx = { timestamp: Timestamp; databaseIdentity: Identity };
export type Procedure<Tx> = {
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

const MAX_SANDBOXES = 8;
const MAX_SANDBOX_ROWS = 1000;
const MAX_EXECUTIONS = 100;
function fail(code: string): never {
  throw new SenderError(code);
}
function key(value: string): void {
  if (!value || new TextEncoder().encode(value).length > 128)
    fail(errors.invalidRequestKey);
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
    throw new Error(errors.invalidConfig);
  }
  const db = (tx: Tx) => config.submodule(tx).db;
  const { reconcileSandbox, reconcileExecution, verify } = createReconciler(
    config,
    timeout
  );

  function owned(tx: Tx, owner: string, id: bigint): Sandbox {
    const row = db(tx).sandbox.id.find(id);
    if (!row || row.owner !== owner) fail(errors.sandboxNotFound);
    return row;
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
      fail(errors.invalidCommand);
    const table = db(tx).execution;
    const request = JSON.stringify([String(sandbox.id), input.requestKey]);
    const existing = table.request.find(request);
    if (existing) {
      if (existing.command !== input.command || existing.python !== python)
        fail(errors.requestKeyConflict);
      return existing.id;
    }
    if (sandbox.deleteRequested || sandbox.state.tag !== 'Ready')
      fail(errors.sandboxNotReady);
    let count = 0;
    for (const row of table.sandboxId.filter(sandbox.id)) {
      if (!row.finishedAt) fail(errors.executionPending);
      count++;
    }
    if (count >= MAX_EXECUTIONS) fail(errors.historyFull);
    const row = table.insert({
      id: 0n,
      sandboxId: sandbox.id,
      request,
      command: input.command,
      python,
      cancelRequested: false,
      cancelAcknowledged: false,
      remoteId: undefined,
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
      if (table.count() >= MAX_SANDBOX_ROWS) fail(errors.historyFull);
      let active = 0;
      let ownerCount = 0;
      for (const row of table.iter()) {
        if (row.state.tag === 'Deleted') continue;
        active++;
        if (row.owner === input.owner) ownerCount++;
      }
      if (active >= MAX_SANDBOXES || ownerCount >= maxOwned)
        fail(errors.sandboxLimit);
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
      if (!row) fail(errors.executionNotFound);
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
    getExecutionOutput(
      ctx: Procedure<Tx>,
      apiKey: string,
      input: { owner: string; executionId: bigint }
    ): { output: string; truncated: boolean } {
      const { execution, sandbox } = ctx.withTx(tx => {
        const execution = db(tx).execution.id.find(input.executionId);
        if (!execution) fail(errors.executionNotFound);
        const sandbox = owned(tx, input.owner, execution.sandboxId);
        if (!execution.finishedAt || !execution.remoteId)
          fail(errors.outputNotReady);
        if (
          !sandbox.remoteId ||
          sandbox.deleteRequested ||
          sandbox.state.tag === 'Deleted'
        )
          fail(errors.sandboxNotReady);
        return { execution, sandbox };
      });
      try {
        const service = api(ctx.http, apiKey, config.toolboxOrigins);
        const remote = service.sandbox(sandbox.remoteId!);
        verify(ctx, sandbox, remote);
        return service.output(service.toolbox(remote), execution.remoteId!);
      } catch (error) {
        throw new SenderError(errorCode(error));
      }
    },
    reconcile(ctx: Procedure<Tx>, apiKey: string): void {
      if (!ctx.sender.equals(ctx.databaseIdentity)) fail(errors.schedulerOnly);
      const service = api(ctx.http, apiKey, config.toolboxOrigins);
      reconcileSandbox(ctx, service);
      reconcileExecution(ctx, service);
    },
  };
}
