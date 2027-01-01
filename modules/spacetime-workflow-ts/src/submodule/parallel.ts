import { SenderError } from 'spacetimedb/server';
import {
  errorText,
  failures,
  WorkflowStepError,
  WorkflowSuspended,
} from '../errors.js';
import { retryDelayMicros, stepRetry } from '../options.js';
import type {
  Defined,
  StepKind,
  WorkflowCtx,
  WorkflowEvent,
  WorkflowProcedureCtx,
  WorkflowRetry,
  WorkflowSettled,
  WorkflowStepInfo,
  WorkflowStepOptions,
  WorkflowSteps,
} from '../types.js';
import { decodeResult, encodeResult, eventValue } from '../values.js';
import { PARALLEL_PREFIX, stepKey, type Runs } from './runs.js';
import type {
  WorkflowBranchRow,
  WorkflowFireRow,
  WorkflowRunRow,
} from './schema.js';

export function createParallel(
  defined: ReadonlyMap<string, Defined>,
  requireEvent: (event: WorkflowEvent<unknown>) => void,
  runs: Runs
) {
  const {
    advance,
    clearFires,
    finish,
    journalOf,
    recordAttempt,
    replaceGuard,
    requireInternal,
    schedule,
    wait,
    wasReplaced,
  } = runs;

  function waitingOnBranches(
    ctx: WorkflowCtx,
    runId: bigint,
    generation: bigint
  ): WorkflowRunRow | undefined {
    const run = ctx.db.workflowRun.id.find(runId);
    return run?.status.tag === 'Waiting' &&
      run.generation === generation &&
      run.waitingFor?.startsWith(PARALLEL_PREFIX)
      ? run
      : undefined;
  }

  /** The last item to finish wakes the run. */
  function settleBranch(
    ctx: WorkflowCtx,
    runId: bigint,
    generation: bigint,
    claimed: WorkflowBranchRow,
    outcome: { result?: string; error?: string }
  ): void {
    const run = waitingOnBranches(ctx, runId, generation);
    if (!run) return;
    const rows = [...ctx.db.workflowBranch.runId.filter(runId)];
    const { branch } = claimed;
    const row = rows.find(b => b.id === claimed.id);
    if (!row || row.done || row.generation !== claimed.generation) return;
    clearFires(ctx, runId, branch);
    const label = `${run.waitingFor!.slice(PARALLEL_PREFIX.length)} #${branch + 1}`;
    recordAttempt(
      ctx,
      { ...run, attempt: row.attempt },
      label,
      outcome.error === undefined ? 'Ok' : 'GaveUp',
      outcome.error
    );
    const settled = ctx.db.workflowBranch.id.update({
      ...row,
      inFlight: false,
      done: true,
      ...outcome,
    });
    const all = rows.map(b => (b.branch === branch ? settled : b));
    if (!all.every(b => b.done)) return;

    const results = all
      .sort((a, b) => a.branch - b.branch)
      .map(b =>
        b.error !== undefined
          ? { ok: false, error: b.error }
          : { ok: true, value: decodeResult(b.result) }
      );
    let result: string | undefined;
    try {
      result = encodeResult(results);
    } catch (error) {
      finish(ctx, run, 'Failed', errorText(error));
      return;
    }
    for (const b of all) ctx.db.workflowBranch.delete(b);
    advance(
      ctx,
      run,
      run.waitingFor!,
      {
        kind: 'runParallel',
        inputs: all[0].inputs,
        result,
      },
      0n
    );
  }

  function startBranches(
    ctx: WorkflowCtx,
    run: WorkflowRunRow,
    label: string,
    inputs: string | undefined,
    count: number
  ): void {
    const waiting = wait(ctx, run, label);
    for (let branch = 0; branch < count; branch++) {
      const row = ctx.db.workflowBranch.insert({
        id: 0n,
        runId: run.id,
        branch,
        generation: 0,
        attempt: 0,
        inFlight: false,
        done: false,
        // One copy serves every item.
        inputs: branch === 0 ? inputs : undefined,
        result: undefined,
        error: undefined,
      });
      schedule(ctx, waiting, 0n, row);
    }
  }

  function claimBranch(ctx: WorkflowCtx, arg: WorkflowFireRow, branch: number) {
    requireInternal(ctx);
    const run = waitingOnBranches(ctx, arg.runId, arg.generation);
    if (!run) return undefined;
    const branches = [...ctx.db.workflowBranch.runId.filter(run.id)];
    const row = branches.find(b => b.branch === branch);
    if (!row || row.done || row.generation !== arg.branchGeneration)
      return undefined;
    if (wasReplaced(ctx, arg)) return undefined;
    if (!defined.has(run.workflow)) {
      finish(ctx, run, 'Failed', `${failures.unknownWorkflow}:${run.workflow}`);
      return undefined;
    }
    const claimed = ctx.db.workflowBranch.id.update({
      ...row,
      generation: row.generation + 1,
    });
    replaceGuard(ctx, run, claimed);
    return {
      run,
      row: claimed,
      inputs: branches.find(b => b.branch === 0)?.inputs,
      journal: journalOf(ctx, run.id),
    };
  }

  function currentBranch(
    ctx: WorkflowCtx,
    claimed: WorkflowBranchRow
  ): WorkflowBranchRow | undefined {
    const row = ctx.db.workflowBranch.id.find(claimed.id);
    return row && !row.done && row.generation === claimed.generation
      ? row
      : undefined;
  }

  /** Returns false if the claim is no longer current. */
  function startBranchAttempt(
    ctx: WorkflowCtx,
    run: WorkflowRunRow,
    claimed: WorkflowBranchRow,
    info: WorkflowStepInfo
  ): boolean {
    const row = currentBranch(ctx, claimed);
    if (!row) return false;
    if (row.inFlight) {
      recordAttempt(
        ctx,
        { ...run, attempt: row.attempt },
        info.step,
        'Failed',
        failures.stepLost
      );
    }
    const started = ctx.db.workflowBranch.id.update({
      ...row,
      attempt: info.attempt,
      inFlight: true,
    });
    replaceGuard(ctx, run, started);
    return true;
  }

  function retryBranch(
    ctx: WorkflowCtx,
    run: WorkflowRunRow,
    claimed: WorkflowBranchRow,
    info: WorkflowStepInfo,
    error: string,
    delayMicros: bigint
  ): void {
    const row = currentBranch(ctx, claimed);
    if (!row) return;
    const { attempt, step } = info;
    recordAttempt(ctx, { ...run, attempt }, step, 'Failed', error);
    const queued = ctx.db.workflowBranch.id.update({
      ...row,
      generation: row.generation + 1,
      inFlight: false,
    });
    clearFires(ctx, run.id, row.branch);
    schedule(ctx, run, delayMicros, queued);
  }

  /** Replays the function up to this item. */
  function runBranch<Tx extends WorkflowCtx>(
    ctx: WorkflowProcedureCtx<Tx>,
    arg: WorkflowFireRow,
    branch: number
  ): void {
    const claimed = ctx.withTx(tx => claimBranch(tx, arg, branch));
    if (!claimed) return;
    const { run, row, journal } = claimed;
    const workflow = defined.get(run.workflow)!;
    const settle = (outcome: { result?: string; error?: string }) =>
      ctx.withTx(tx => settleBranch(tx, run.id, run.generation, row, outcome));

    let cursor = 0;
    let runningItem = false;
    let done = false;
    const stop = (): never => {
      done = true;
      throw new WorkflowSuspended();
    };
    const failReplay = () => {
      ctx.withTx(tx => {
        const current = waitingOnBranches(tx, run.id, run.generation);
        if (current && currentBranch(tx, row))
          finish(tx, current, 'Failed', failures.replayMismatch);
      });
    };
    const mismatch = (): never => {
      failReplay();
      return stop();
    };
    const replay = (kind: StepKind, name: string, inputs?: string): unknown => {
      if (runningItem) throw new SenderError(failures.nestedStep);
      if (done) stop();
      const saved = journal[cursor++];
      if (
        !saved ||
        saved.kind !== kind ||
        saved.name !== name ||
        saved.inputs !== inputs
      )
        return mismatch();
      if (saved.error !== undefined)
        throw new WorkflowStepError(name, saved.error);
      return decodeResult(saved.result);
    };
    const steps: WorkflowSteps<Tx, WorkflowProcedureCtx<Tx>> = {
      tx: <T>(name: string) => replay('tx', name) as T,
      run: <T>(name: string) => replay('run', name) as T,
      sleep: () => void replay('sleep', 'sleep'),
      waitForEvent: event => {
        requireEvent(event);
        return eventValue(event, replay('waitForEvent', `wait:${event.name}`));
      },
      runParallel<I, T>(
        name: string,
        items: readonly I[],
        fn: (
          ctx: WorkflowProcedureCtx<Tx>,
          item: I,
          run: WorkflowStepInfo
        ) => T,
        options?: WorkflowStepOptions
      ): WorkflowSettled<T>[] {
        if (runningItem) throw new SenderError(failures.nestedStep);
        if (done) stop();
        const index = cursor;
        const step = `${PARALLEL_PREFIX}${name}`;
        const inputs = encodeResult(items);
        if (index < journal.length)
          return replay('runParallel', step, inputs) as WorkflowSettled<T>[];
        if (
          index !== run.stepCount ||
          step !== run.waitingFor ||
          inputs !== claimed.inputs ||
          branch >= items.length
        )
          return mismatch();
        let retry: WorkflowRetry;
        try {
          retry = stepRetry(workflow, name, options);
        } catch (caught) {
          settle({ error: errorText(caught) });
          return stop();
        }
        if (row.inFlight && row.attempt >= retry.maxAttempts) {
          settle({ error: failures.stepLost });
          return stop();
        }
        const attempt = row.attempt + 1;
        const info: WorkflowStepInfo = {
          runId: run.id,
          step: `${name} #${branch + 1}`,
          attempt,
          idempotencyKey: `${stepKey(run, index)}:${branch}`,
          startedBy: run.startedBy,
        };
        if (!ctx.withTx(tx => startBranchAttempt(tx, run, row, info)))
          return stop();
        try {
          // Retries must see the same optional fields.
          const input = (decodeResult(claimed.inputs) as I[])[branch];
          runningItem = true;
          settle({ result: encodeResult(fn(ctx, input, info)) });
        } catch (caught) {
          if (caught instanceof WorkflowSuspended) throw caught;
          const error = errorText(caught);
          if (caught instanceof SenderError || attempt >= retry.maxAttempts) {
            settle({ error });
          } else {
            const delay = retryDelayMicros(retry, attempt);
            ctx.withTx(tx => retryBranch(tx, run, row, info, error, delay));
          }
        }
        return stop();
      },
    };

    try {
      workflow.fn(steps, decodeResult(run.args));
    } catch {
      // The function stops at this item.
    }
    if (!done) failReplay();
  }

  return { runBranch, startBranches };
}
