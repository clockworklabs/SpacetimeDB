import { Timestamp, type Identity } from 'spacetimedb';
import { Range } from 'spacetimedb/server';
import { api, ProviderError, type RemoteSandbox } from './api.js';
import { errors } from './errors.js';
import type { DaytonaConfig, HostTx, Procedure } from './client.js';
import type { Execution, Sandbox } from './model.js';

type Service = ReturnType<typeof api>;
type Command = ReturnType<Service['command']>;

const SECOND = 1_000_000n;
export const RETENTION = 86_400n * SECOND;
export const later = (now: Timestamp, delay: bigint) =>
  new Timestamp(now.microsSinceUnixEpoch + delay);
const due = (now: Timestamp) =>
  new Range<Timestamp>(null, { tag: 'included', value: now });
export function errorCode(error: unknown): string {
  return error instanceof ProviderError
    ? error.message
    : errors.operationFailed;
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

function remoteState(state: string): Sandbox['state'] {
  switch (state) {
    case 'running':
      return { tag: 'Ready' };
    case 'pending':
    case 'starting':
    case 'creating':
    case 'queued':
      return { tag: 'Creating' };
    default:
      return { tag: 'Unavailable' };
  }
}

function commandState(command: Command, stopped: boolean): Execution['state'] {
  if (!command.terminal) return { tag: 'Running' };
  if (command.reason === 'signaled' && command.signal === 'SIGKILL' && stopped)
    return { tag: 'Cancelled' };
  if (
    command.exitCode !== 0 ||
    command.reason === 'timed_out' ||
    command.reason === 'signaled'
  )
    return { tag: 'Failed' };
  return { tag: 'Succeeded' };
}

export function createReconciler<Tx extends HostTx>(
  config: DaytonaConfig<Tx>,
  timeout: number
) {
  const db = (tx: Tx) => config.submodule(tx).db;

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
        throw new ProviderError(errors.ownershipMismatch);
    }
    if (row.remoteId !== undefined && row.remoteId !== remote.id)
      throw new ProviderError(errors.ownershipMismatch);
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

  function claimSandbox(tx: Tx) {
    const table = db(tx).sandbox;
    let row: Sandbox | undefined;
    let removed = 0;
    for (const candidate of table.checkAt.filter(due(tx.timestamp))) {
      if (candidate.state.tag === 'Deleted') {
        if (removed++ >= 8) break;
        for (const execution of db(tx).execution.sandboxId.filter(candidate.id))
          db(tx).execution.id.delete(execution.id);
        table.id.delete(candidate.id);
      } else {
        row = candidate;
        break;
      }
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
  }

  function markDeleted(ctx: Procedure<Tx>, claimed: Sandbox, error?: string) {
    updateSandbox(
      ctx,
      claimed,
      { state: { tag: 'Deleted' }, expiresAt: undefined, error },
      RETENTION
    );
  }

  function createRemote(
    ctx: Procedure<Tx>,
    service: Service,
    claimed: Sandbox
  ): void {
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
      markDeleted(ctx, claimed, errorCode(error));
      return;
    }
    updateSandbox(ctx, claimed, { remoteId, state: { tag: 'Creating' } }, 0n);
  }

  function syncRemote(
    ctx: Procedure<Tx>,
    service: Service,
    claimed: Sandbox & { expired: boolean }
  ): void {
    let remote: RemoteSandbox;
    try {
      remote = claimed.remoteId
        ? service.sandbox(claimed.remoteId)
        : service.find(labels(ctx, claimed));
    } catch (error) {
      if (!missing(error) || (!claimed.remoteId && !claimed.expired))
        throw error;
      markDeleted(
        ctx,
        claimed,
        claimed.remoteId ? undefined : errorCode(error)
      );
      return;
    }
    verify(ctx, claimed, remote);
    if (remote.state === 'destroyed' || remote.state === 'deleted') {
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
        state: remoteState(remote.state),
        error: undefined,
      },
      remote.state === 'running' ? 30n * SECOND : 3n * SECOND
    );
  }

  function reconcileSandbox(ctx: Procedure<Tx>, service: Service): void {
    const claimed = ctx.withTx(claimSandbox);
    if (!claimed) return;
    try {
      if (claimed.state.tag !== 'Queued') syncRemote(ctx, service, claimed);
      else if (claimed.deleteRequested) markDeleted(ctx, claimed);
      else createRemote(ctx, service, claimed);
    } catch (error) {
      updateSandbox(
        ctx,
        claimed,
        { state: { tag: 'Unknown' }, error: errorCode(error) },
        30n * SECOND
      );
    }
  }

  function claimExecution(tx: Tx) {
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
  }

  /** Only the worker which commits this transition may submit the command. */
  function markSubmitting(tx: Tx, row: Execution): boolean {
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
    db(tx).execution.id.update({ ...current, state: { tag: 'Submitting' } });
    return true;
  }

  function submitCommand(
    ctx: Procedure<Tx>,
    service: Service,
    base: string,
    tag: string,
    row: Execution
  ): Command | undefined {
    if (!ctx.withTx(tx => markSubmitting(tx, row))) {
      updateExecution(ctx, row, {});
      return undefined;
    }
    try {
      return service.submit(base, tag, row.command, row.python, timeout * 1000);
    } catch (error) {
      if (!rejected(error)) throw error;
      updateExecution(
        ctx,
        row,
        { state: { tag: 'Failed' }, error: errorCode(error) },
        true
      );
      return undefined;
    }
  }

  /** Returns undefined if the claim is no longer current. */
  function stopCommand(
    ctx: Procedure<Tx>,
    service: Service,
    base: string,
    tag: string,
    row: Execution,
    commandId: string
  ): { command: Command; stopped: boolean } | undefined {
    const { checkAt } = row;
    // Check the claim again before sending Stop.
    if (!updateExecution(ctx, row, { remoteId: commandId, checkAt }))
      return undefined;
    // A repeat Stop can return an empty list after Daytona accepted the first one.
    const stopped =
      service.cancel(base, tag, commandId) || row.cancelAcknowledged;
    if (
      stopped &&
      !row.cancelAcknowledged &&
      !updateExecution(ctx, row, { cancelAcknowledged: true, checkAt })
    )
      return undefined;
    return { command: service.command(base, tag, commandId), stopped };
  }

  function syncCommand(
    ctx: Procedure<Tx>,
    service: Service,
    sandbox: Sandbox,
    remoteId: string,
    row: Execution
  ): void {
    const remote = service.sandbox(remoteId);
    verify(ctx, sandbox, remote);
    if (remote.state !== 'running') {
      updateExecution(ctx, row, { error: errors.sandboxNotReady });
      return;
    }
    const base = service.toolbox(remote);
    const tag = `stdb-${row.id}`;
    let command =
      row.state.tag === 'Queued'
        ? submitCommand(ctx, service, base, tag, row)
        : service.command(base, tag, row.remoteId);
    if (!command) return;
    let stopped = row.cancelAcknowledged;
    if (row.cancelRequested && !command.terminal) {
      const result = stopCommand(ctx, service, base, tag, row, command.id);
      if (!result) return;
      ({ command, stopped } = result);
    }
    updateExecution(
      ctx,
      row,
      {
        remoteId: command.id,
        exitCode: command.exitCode,
        error:
          command.reason === 'timed_out' ? errors.commandTimeout : undefined,
        state: commandState(command, stopped),
      },
      command.terminal
    );
  }

  function recordError(tx: Tx, row: Execution, error: string): void {
    const current = db(tx).execution.id.find(row.id);
    if (current?.claim !== row.claim) return;
    db(tx).execution.id.update({
      ...current,
      state:
        current.state.tag === 'Submitting' ? { tag: 'Unknown' } : current.state,
      error,
      checkAt: later(
        tx.timestamp,
        current.cancelRequested ? 3n * SECOND : 30n * SECOND
      ),
    });
  }

  function reconcileExecution(ctx: Procedure<Tx>, service: Service): void {
    const work = ctx.withTx(claimExecution);
    if (!work) return;
    const { row, sandbox } = work;
    if (!sandbox || sandbox.state.tag === 'Deleted') {
      updateExecution(
        ctx,
        row,
        { state: { tag: 'Unknown' }, error: errors.sandboxDeleted },
        true
      );
      return;
    }
    if (sandbox.deleteRequested || !sandbox.remoteId) {
      updateExecution(ctx, row, {});
      return;
    }
    try {
      syncCommand(ctx, service, sandbox, sandbox.remoteId, row);
    } catch (error) {
      ctx.withTx(tx => recordError(tx, row, errorCode(error)));
    }
  }

  return { reconcileSandbox, reconcileExecution, verify };
}
