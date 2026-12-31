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

  /** Replays the function up to this item. */
  function runBranch<Tx extends WorkflowCtx>(
    ctx: WorkflowProcedureCtx<Tx>,
    arg: WorkflowFireRow,
    branch: number
  ): void {
    const claimed = ctx.withTx(tx => {
      requireInternal(tx);
      const run = waitingOnBranches(tx, arg.runId, arg.generation);
      if (!run) return undefined;
      const branches = [...tx.db.workflowBranch.runId.filter(run.id)];
      const row = branches.find(b => b.branch === branch);
      if (!row || row.done || row.generation !== arg.branchGeneration)
        return undefined;
      if (wasReplaced(tx, arg)) return undefined;
      if (!defined.has(run.workflow)) {
        finish(
          tx,
          run,
          'Failed',
          `${failures.unknownWorkflow}:${run.workflow}`
        );
        return undefined;
      }
      const updated = tx.db.workflowBranch.id.update({
        ...row,
        generation: row.generation + 1,
      });
      replaceGuard(tx, run, updated);
      return {
        run,
        row: updated,
        inputs: branches.find(b => b.branch === 0)?.inputs,
        journal: journalOf(tx, run.id),
      };
    });
    if (!claimed) return;
    const { run, row, journal } = claimed;
    const workflow = defined.get(run.workflow)!;
    const currentBranch = (tx: WorkflowCtx) => {
      const active = tx.db.workflowBranch.id.find(row.id);
      return active && !active.done && active.generation === row.generation
        ? active
        : undefined;
    };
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
        if (current && currentBranch(tx))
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
        const label = `${name} #${branch + 1}`;
        if (row.inFlight && row.attempt >= retry.maxAttempts) {
          settle({ error: failures.stepLost });
          return stop();
        }
        const attempt = row.attempt + 1;
        const started = ctx.withTx(tx => {
          const current = currentBranch(tx);
          if (!current) return false;
          if (current.inFlight) {
            recordAttempt(
              tx,
              { ...run, attempt: current.attempt },
              label,
              'Failed',
              failures.stepLost
            );
          }
          const updated = tx.db.workflowBranch.id.update({
            ...current,
            attempt,
            inFlight: true,
          });
          replaceGuard(tx, run, updated);
          return true;
        });
        if (!started) return stop();
        const info: WorkflowStepInfo = {
          runId: run.id,
          step: label,
          attempt,
          idempotencyKey: `${stepKey(run, index)}:${branch}`,
          startedBy: run.startedBy,
        };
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
            ctx.withTx(tx => {
              const current = currentBranch(tx);
              if (!current) return;
              recordAttempt(
                tx,
                { ...run, attempt },
                info.step,
                'Failed',
                error
              );
              const queued = tx.db.workflowBranch.id.update({
                ...current,
                generation: current.generation + 1,
                inFlight: false,
              });
              clearFires(tx, run.id, branch);
              schedule(tx, run, retryDelayMicros(retry, attempt), queued);
            });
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

  return runBranch;
}
