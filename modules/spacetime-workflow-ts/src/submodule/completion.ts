import { SenderError } from 'spacetimedb/server';
import { errorText, failures } from '../errors.js';
import { NO_RETRY, retryDelayMicros } from '../options.js';
import type {
  Defined,
  WorkflowCtx,
  WorkflowOutcome,
  WorkflowProcedureCtx,
} from '../types.js';
import { decodeResult, requireSync } from '../values.js';
import type { Runs } from './runs.js';
import type { WorkflowFireRow, WorkflowRunRow } from './schema.js';

export function createCompletion(
  defined: ReadonlyMap<string, Defined>,
  runs: Runs
) {
  const {
    clearFires,
    recordAttempt,
    replaceGuard,
    requireInternal,
    retire,
    schedule,
  } = runs;

  /** Returns undefined if the run has not finished, or null if it is not due. */
  function claimCompletion(
    ctx: WorkflowCtx,
    arg: WorkflowFireRow
  ): WorkflowRunRow | null | undefined {
    requireInternal(ctx);
    const run = ctx.db.workflowRun.id.find(arg.runId);
    if (run?.status.tag === 'Running' || run?.status.tag === 'Waiting') {
      return undefined;
    }
    if (!run?.completing || run.generation !== arg.generation) return null;
    const claimed = ctx.db.workflowRun.id.update({
      ...run,
      generation: run.generation + 1n,
      // A lost attempt committed nothing, so it does not count.
      attempt: run.inFlight ? run.attempt : run.attempt + 1,
      inFlight: true,
      updatedAt: ctx.timestamp,
    });
    replaceGuard(ctx, claimed);
    return claimed;
  }

  /** Returns false if the run has not finished. */
  function complete<Tx extends WorkflowCtx>(
    ctx: WorkflowProcedureCtx<Tx>,
    arg: WorkflowFireRow
  ): boolean {
    const run = ctx.withTx(tx => claimCompletion(tx, arg));
    if (run === undefined) return false;
    if (run === null) return true;
    const workflow = defined.get(run.workflow);
    const retry = workflow?.options.retry ?? NO_RETRY;
    const current = (tx: WorkflowCtx) => {
      const row = tx.db.workflowRun.id.find(run.id);
      return row?.completing && row.generation === run.generation
        ? row
        : undefined;
    };
    const settle = (tx: WorkflowCtx, row: WorkflowRunRow) => {
      clearFires(tx, row.id);
      tx.db.workflowRun.id.update({
        ...row,
        generation: row.generation + 1n,
        inFlight: false,
        completing: false,
      });
      retire(tx, row.id);
    };
    const fail = (error: string, again: boolean) =>
      ctx.withTx(tx => {
        const row = current(tx);
        if (!row) return;
        recordAttempt(
          tx,
          row,
          'onComplete',
          again ? 'Failed' : 'GaveUp',
          error
        );
        if (!again) return settle(tx, row);
        clearFires(tx, row.id);
        const moved = tx.db.workflowRun.id.update({
          ...row,
          generation: row.generation + 1n,
          inFlight: false,
        });
        schedule(tx, moved, retryDelayMicros(retry, row.attempt));
      });

    const onComplete = workflow?.onComplete;
    if (!onComplete) {
      fail(
        workflow ? failures.missingCallback : failures.unknownWorkflow,
        false
      );
      return true;
    }
    try {
      ctx.withTx(tx => {
        const row = current(tx);
        if (!row) return;
        const result = onComplete(tx, {
          runId: row.id,
          args: decodeResult(row.args),
          status: row.status.tag as WorkflowOutcome<unknown, unknown>['status'],
          result: decodeResult(row.result),
          error: row.error,
        });
        requireSync(result);
        recordAttempt(tx, row, 'onComplete', 'Ok');
        settle(tx, row);
      });
    } catch (caught) {
      fail(
        errorText(caught),
        !(caught instanceof SenderError) && run.attempt < retry.maxAttempts
      );
    }
    return true;
  }

  return complete;
}
