import type { Timestamp } from 'spacetimedb';
import { Range, ScheduleAt, SenderError } from 'spacetimedb/server';
import { errors, failures } from '../errors.js';
import { DEFAULT_STEP_TIMEOUT_SECONDS, ONE_SECOND_MICROS } from '../options.js';
import type {
  Defined,
  JournalEntry,
  TimeIndex,
  WorkflowCtx,
} from '../types.js';
import { decodeResult } from '../values.js';
import type {
  WorkflowBranchRow,
  WorkflowFireRow,
  WorkflowJournalRow,
  WorkflowRunRow,
} from './schema.js';

export const MAX_ROWS = 1000;
export const PARALLEL_PREFIX = 'parallel:';

export function stepKey(run: WorkflowRunRow, index: number): string {
  const key = `${run.id}:${index}`;
  return run.restartCount ? `${key}:r${run.restartCount}` : key;
}

export type Runs = ReturnType<typeof createRuns>;

export function createRuns(defined: ReadonlyMap<string, Defined>) {
  const stepTimeoutMicros = (run: WorkflowRunRow): bigint =>
    BigInt(
      defined.get(run.workflow)?.options.stepTimeoutSeconds ??
        DEFAULT_STEP_TIMEOUT_SECONDS
    ) * ONE_SECOND_MICROS;

  function clearFires(ctx: WorkflowCtx, runId: bigint, branch?: number): void {
    for (const fire of [...ctx.db.workflowFire.runId.filter(runId)]) {
      if (branch === undefined || fire.branch === branch) {
        ctx.db.workflowFire.delete(fire);
      }
    }
  }

  function insertFire(
    ctx: WorkflowCtx,
    run: WorkflowRunRow,
    at: bigint,
    branch?: WorkflowBranchRow
  ): void {
    ctx.db.workflowFire.insert({
      scheduledId: 0n,
      scheduledAt: ScheduleAt.time(at),
      runId: run.id,
      generation: run.generation,
      branch: branch?.branch,
      branchGeneration: branch?.generation ?? 0,
    });
  }

  function replaceGuard(
    ctx: WorkflowCtx,
    run: WorkflowRunRow,
    branch?: WorkflowBranchRow
  ): void {
    clearFires(ctx, run.id, branch?.branch);
    schedule(ctx, run, stepTimeoutMicros(run), branch);
  }

  /** Only a fire dispatched before `replaceGuard` finds both new fires waiting. */
  function wasReplaced(ctx: WorkflowCtx, arg: WorkflowFireRow): boolean {
    const fires = [...ctx.db.workflowFire.runId.filter(arg.runId)];
    return fires.filter(fire => fire.branch === arg.branch).length === 2;
  }

  // The host deletes a fire before calling it. The second fire covers a host
  // that stops in between.
  function schedule(
    ctx: WorkflowCtx,
    run: WorkflowRunRow,
    delayMicros: bigint,
    branch?: WorkflowBranchRow
  ): void {
    const at = ctx.timestamp.microsSinceUnixEpoch + delayMicros;
    insertFire(ctx, run, at, branch);
    insertFire(ctx, run, at + stepTimeoutMicros(run), branch);
  }

  function oldestRow<Row>(index: TimeIndex<Row>, now: Timestamp) {
    // Index scans return this transaction's inserts before older rows.
    const earlier = new Range(undefined, { tag: 'excluded', value: now });
    return (
      index.filter(earlier).next().value ??
      index.filter(new Range<Timestamp>()).next().value
    );
  }

  function recordAttempt(
    ctx: WorkflowCtx,
    run: WorkflowRunRow,
    step: string,
    tag: 'Ok' | 'Failed' | 'GaveUp',
    error?: string
  ): void {
    const history = ctx.db.workflowHistory;
    if (history.count() >= MAX_ROWS) {
      const oldest = oldestRow(history.ranAt, ctx.timestamp);
      if (oldest) history.delete(oldest);
    }
    history.insert({
      id: 0n,
      runId: run.id,
      step,
      attempt: run.attempt,
      status: { tag },
      error,
      ranAt: ctx.timestamp,
    });
  }

  function requireInternal(ctx: WorkflowCtx): void {
    if (!ctx.senderAuth.isInternal) throw new SenderError(errors.notAuthorized);
  }

  function retire(ctx: WorkflowCtx, runId: bigint): void {
    const finished = ctx.db.workflowFinished;
    if (finished.count() >= MAX_ROWS) {
      const oldest = oldestRow(finished.finishedAt, ctx.timestamp);
      if (oldest) {
        finished.delete(oldest);
        ctx.db.workflowRun.id.delete(oldest.runId);
        deleteJournal(ctx, oldest.runId, 0);
      }
    }
    finished.insert({ runId, finishedAt: ctx.timestamp });
  }

  function journalOf(ctx: WorkflowCtx, runId: bigint): WorkflowJournalRow[] {
    return [...ctx.db.workflowJournal.runId.filter(runId)].sort(
      (a, b) => a.index - b.index
    );
  }

  function deleteJournal(ctx: WorkflowCtx, runId: bigint, index: number): void {
    for (const entry of [...ctx.db.workflowJournal.runId.filter(runId)]) {
      if (entry.index >= index) ctx.db.workflowJournal.delete(entry);
    }
  }

  function needsCompletion(run: WorkflowRunRow): boolean {
    return (
      run.requiresCompletion ||
      defined.get(run.workflow)?.onComplete !== undefined
    );
  }

  function finish(
    ctx: WorkflowCtx,
    run: WorkflowRunRow,
    tag: 'Completed' | 'Failed' | 'Cancelled',
    error: string | undefined,
    result?: string
  ): void {
    clearFires(ctx, run.id);
    // Failed and cancelled runs keep their steps until pruned, for `restart`.
    if (tag === 'Completed') deleteJournal(ctx, run.id, 0);
    for (const branch of [...ctx.db.workflowBranch.runId.filter(run.id)]) {
      ctx.db.workflowBranch.delete(branch);
    }
    const completing = needsCompletion(run);
    const ended = ctx.db.workflowRun.id.update({
      ...run,
      status: { tag },
      generation: run.generation + 1n,
      attempt: completing ? 0 : run.attempt,
      inFlight: false,
      waitingFor: undefined,
      error,
      result,
      completing,
      updatedAt: ctx.timestamp,
    });
    if (completing) schedule(ctx, ended, 0n);
    else retire(ctx, run.id);
  }

  function appendJournal(
    ctx: WorkflowCtx,
    run: WorkflowRunRow,
    name: string,
    entry: JournalEntry
  ): void {
    ctx.db.workflowJournal.insert({
      id: 0n,
      runId: run.id,
      index: run.stepCount,
      name,
      kind: entry.kind,
      inputs: entry.inputs,
      result: entry.result,
      error: entry.error,
    });
  }

  function commitStep(
    ctx: WorkflowCtx,
    run: WorkflowRunRow,
    name: string,
    entry: JournalEntry
  ): void {
    appendJournal(ctx, run, name, entry);
    const updated = ctx.db.workflowRun.id.update({
      ...run,
      attempt: run.completing ? run.attempt : 0,
      inFlight: false,
      pendingStep: undefined,
      stepCount: run.stepCount + 1,
      lastStep: name,
      updatedAt: ctx.timestamp,
    });
    if (updated.status.tag === 'Running') replaceGuard(ctx, updated);
  }

  /** Save a step, then rerun the function after `delayMicros`. */
  function advance(
    ctx: WorkflowCtx,
    run: WorkflowRunRow,
    name: string,
    entry: JournalEntry,
    delayMicros: bigint
  ): void {
    appendJournal(ctx, run, name, entry);
    pause(
      ctx,
      run,
      {
        attempt: 0,
        pendingStep: undefined,
        stepCount: run.stepCount + 1,
        lastStep: name,
      },
      delayMicros
    );
  }

  /** Wait with nothing scheduled. */
  function wait(
    ctx: WorkflowCtx,
    run: WorkflowRunRow,
    waitingFor: string,
    pendingStep = waitingFor
  ): WorkflowRunRow {
    clearFires(ctx, run.id);
    return ctx.db.workflowRun.id.update({
      ...run,
      status: { tag: 'Waiting' },
      generation: run.generation + 1n,
      attempt: 0,
      inFlight: false,
      waitingFor,
      pendingStep,
      updatedAt: ctx.timestamp,
    });
  }

  /** Rerun the function after `delayMicros`. */
  function pause(
    ctx: WorkflowCtx,
    run: WorkflowRunRow,
    changes: Partial<WorkflowRunRow>,
    delayMicros: bigint
  ): void {
    clearFires(ctx, run.id);
    const moved = ctx.db.workflowRun.id.update({
      ...run,
      ...changes,
      status: { tag: 'Running' },
      generation: run.generation + 1n,
      inFlight: false,
      waitingFor: undefined,
      updatedAt: ctx.timestamp,
    });
    schedule(ctx, moved, delayMicros);
  }

  function claim(ctx: WorkflowCtx, arg: WorkflowFireRow) {
    requireInternal(ctx);
    const run = ctx.db.workflowRun.id.find(arg.runId);
    if (run?.status.tag !== 'Running' || run.generation !== arg.generation) {
      return undefined;
    }
    if (wasReplaced(ctx, arg)) return undefined;
    if (!defined.has(run.workflow)) {
      finish(ctx, run, 'Failed', `${failures.unknownWorkflow}:${run.workflow}`);
      return undefined;
    }
    const claimed = ctx.db.workflowRun.id.update({
      ...run,
      requiresCompletion: needsCompletion(run),
      generation: run.generation + 1n,
      updatedAt: ctx.timestamp,
    });
    replaceGuard(ctx, claimed);
    return {
      run: claimed,
      journal: journalOf(ctx, run.id),
    };
  }

  function cancel(ctx: WorkflowCtx, runId: bigint): boolean {
    const run = ctx.db.workflowRun.id.find(runId);
    if (run?.status.tag !== 'Running' && run?.status.tag !== 'Waiting') {
      return false;
    }
    finish(ctx, run, 'Cancelled', run.error);
    return true;
  }

  function restart(
    ctx: WorkflowCtx,
    runId: bigint,
    from?: number | string
  ): boolean {
    const run = ctx.db.workflowRun.id.find(runId);
    if (
      (run?.status.tag !== 'Failed' && run?.status.tag !== 'Cancelled') ||
      run.completing
    ) {
      return false;
    }
    // The branches and their inputs were discarded when the run ended.
    if (from === undefined && run.pendingStep?.startsWith(PARALLEL_PREFIX))
      throw new SenderError(errors.restartFromRequired);
    const journal = journalOf(ctx, runId);
    const last = journal.at(-1);
    const retryLast = !run.pendingStep && last?.error !== undefined;
    const index =
      from === undefined
        ? retryLast
          ? last.index
          : journal.length
        : typeof from === 'number'
          ? from
          : journal.findIndex(entry => entry.name === from);
    if (!Number.isInteger(index) || index < 0 || index > journal.length) {
      throw new SenderError(errors.unknownStep);
    }
    const pendingStep = retryLast
      ? `${last.kind}:${last.name}`
      : run.pendingStep;
    deleteJournal(ctx, runId, index);
    ctx.db.workflowFinished.runId.delete(runId);
    clearFires(ctx, runId);
    const restarted = ctx.db.workflowRun.id.update({
      ...run,
      status: { tag: 'Running' },
      generation: run.generation + 1n,
      attempt: 0,
      inFlight: false,
      requiresCompletion: needsCompletion(run),
      pendingStep: from === undefined ? pendingStep : undefined,
      pendingEvents: from === undefined ? run.pendingEvents : [],
      restartCount:
        from === undefined ? run.restartCount : run.restartCount + 1n,
      stepCount: index,
      lastStep: journal[index - 1]?.name,
      waitingFor: undefined,
      error: undefined,
      result: undefined,
      updatedAt: ctx.timestamp,
    });
    const previous = journal[index - 1];
    const wakeAt =
      previous?.kind === 'sleep' ? decodeResult(previous.result) : undefined;
    const now = ctx.timestamp.microsSinceUnixEpoch;
    schedule(
      ctx,
      restarted,
      typeof wakeAt === 'bigint' && wakeAt > now ? wakeAt - now : 0n
    );
    return true;
  }

  return {
    clearFires,
    replaceGuard,
    wasReplaced,
    schedule,
    recordAttempt,
    requireInternal,
    retire,
    journalOf,
    finish,
    commitStep,
    advance,
    wait,
    pause,
    claim,
    cancel,
    restart,
  };
}
