import { SenderError } from 'spacetimedb/server';
import {
  errorText,
  failures,
  WorkflowStepError,
  WorkflowSuspended,
} from '../errors.js';
import { ONE_SECOND_MICROS, retryDelayMicros, stepRetry } from '../options.js';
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
import { createCompletion } from './completion.js';
import { createParallel } from './parallel.js';
import { PARALLEL_PREFIX, stepKey, type Runs } from './runs.js';
import type { WorkflowFireRow, WorkflowRunRow } from './schema.js';

const MAX_STEPS = 10_000;
const MAX_BRANCHES = 32;

export function createAttempt(
  defined: ReadonlyMap<string, Defined>,
  requireEvent: (event: WorkflowEvent<unknown>) => void,
  runs: Runs
) {
  const {
    advance,
    claim,
    commitStep,
    finish,
    pause,
    recordAttempt,
    replaceGuard,
    schedule,
    wait,
  } = runs;
  const complete = createCompletion(defined, runs);
  const runBranch = createParallel(defined, requireEvent, runs);

  function runAttempt<Tx extends WorkflowCtx>(
    ctx: WorkflowProcedureCtx<Tx>,
    arg: WorkflowFireRow
  ): void {
    if (arg.branch !== undefined) {
      runBranch(ctx, arg, arg.branch);
      return;
    }
    if (complete(ctx, arg)) return;
    const loaded = ctx.withTx(tx => claim(tx, arg));
    if (!loaded) return;
    const { journal } = loaded;
    const { id: runId, generation, startedBy } = loaded.run;
    let pendingStep = loaded.run.pendingStep;
    const workflow = defined.get(loaded.run.workflow)!;
    let attempt = loaded.run.attempt + 1;
    let cursor = 0;
    let suspended = false;

    const current = (tx: WorkflowCtx): WorkflowRunRow | undefined => {
      const run = tx.db.workflowRun.id.find(runId);
      return run?.status.tag === 'Running' && run.generation === generation
        ? run
        : undefined;
    };

    // Stops a function that catches the pause.
    const suspend = (): never => {
      suspended = true;
      throw new WorkflowSuspended();
    };

    /** Stops if this attempt is no longer current. */
    const commit = <T>(body: (tx: Tx, run: WorkflowRunRow) => T): T => {
      const committed = ctx.withTx(tx => {
        const run = current(tx);
        return run ? { value: body(tx, run) } : undefined;
      });
      return committed ? committed.value : suspend();
    };

    const failRun = (error: string): never => {
      commit((tx, run) => finish(tx, run, 'Failed', error));
      return suspend();
    };

    let inStep = false;
    function invoke(fn: () => unknown): string | undefined {
      inStep = true;
      try {
        return encodeResult(fn());
      } finally {
        inStep = false;
      }
    }

    const replay = (
      kind: StepKind,
      name: string,
      inputs?: string
    ): { value: unknown } | undefined => {
      if (inStep) throw new SenderError(failures.nestedStep);
      if (suspended) suspend();
      const index = cursor++;
      const saved = journal[index];
      if (!saved) {
        if (pendingStep !== undefined && pendingStep !== `${kind}:${name}`)
          failRun(failures.replayMismatch);
        pendingStep = undefined;
        if (index >= MAX_STEPS) failRun(failures.tooManySteps);
        return undefined;
      }
      if (saved.kind !== kind || saved.inputs !== inputs)
        failRun(failures.replayMismatch);
      if (saved.name !== name) {
        failRun(`${failures.replayMismatch}:${index}:${saved.name}:${name}`);
      }
      if (saved.error !== undefined) {
        throw new WorkflowStepError(name, saved.error);
      }
      return { value: decodeResult(saved.result) };
    };

    const giveUp = (kind: StepKind, name: string, error: string): never => {
      commit((tx, run) => {
        recordAttempt(tx, { ...run, attempt }, name, 'GaveUp', error);
        commitStep(tx, run, name, { kind, error });
      });
      attempt = 1;
      throw new WorkflowStepError(name, error);
    };

    const handleFailure = (
      kind: StepKind,
      name: string,
      caught: unknown,
      retry: WorkflowRetry
    ): never => {
      if (caught instanceof WorkflowSuspended) throw caught;
      const error = errorText(caught);
      // Retrying cannot fix rejected input.
      if (caught instanceof SenderError || attempt >= retry.maxAttempts) {
        giveUp(kind, name, error);
      }
      commit((tx, run) => {
        recordAttempt(tx, { ...run, attempt }, name, 'Failed', error);
        pause(
          tx,
          run,
          { attempt, pendingStep: `${kind}:${name}` },
          retryDelayMicros(retry, attempt)
        );
      });
      return suspend();
    };

    const info = (name: string): WorkflowStepInfo => ({
      runId,
      step: name,
      attempt,
      idempotencyKey: stepKey(loaded.run, cursor - 1),
      startedBy,
    });

    const steps: WorkflowSteps<Tx, WorkflowProcedureCtx<Tx>> = {
      tx<T>(
        name: string,
        fn: (tx: Tx, run: WorkflowStepInfo) => T,
        options?: WorkflowStepOptions
      ): T {
        const saved = replay('tx', name);
        if (saved) return saved.value as T;
        const retry = stepRetry(workflow, name, options);
        const stepInfo = info(name);
        try {
          const result = commit((tx, claimed) => {
            const encoded = invoke(() => fn(tx, stepInfo));
            // The step can cancel its run or send it an event.
            const run = tx.db.workflowRun.id.find(runId);
            const cancelled = run?.status.tag === 'Cancelled';
            const expected = cancelled ? generation + 1n : generation;
            if (run?.generation !== expected)
              throw new SenderError(failures.replayMismatch);
            recordAttempt(tx, { ...claimed, attempt }, name, 'Ok');
            commitStep(tx, run, name, { kind: 'tx', result: encoded });
            return cancelled ? null : encoded;
          });
          if (result === null) return suspend();
          attempt = 1;
          return decodeResult(result) as T;
        } catch (caught) {
          return handleFailure('tx', name, caught, retry);
        }
      },
      run<T>(
        name: string,
        fn: (ctx: WorkflowProcedureCtx<Tx>, run: WorkflowStepInfo) => T,
        options?: WorkflowStepOptions
      ): T {
        const saved = replay('run', name);
        if (saved) return saved.value as T;
        const retry = stepRetry(workflow, name, options);
        if (attempt > retry.maxAttempts) {
          attempt--;
          giveUp('run', name, failures.stepLost);
        }
        commit((tx, run) => {
          if (run.inFlight)
            recordAttempt(tx, run, name, 'Failed', failures.stepLost);
          const updated = tx.db.workflowRun.id.update({
            ...run,
            pendingStep: `run:${name}`,
            attempt,
            inFlight: true,
          });
          replaceGuard(tx, updated);
        });
        try {
          const encoded = invoke(() => fn(ctx, info(name)));
          commit((tx, run) => {
            recordAttempt(tx, run, name, 'Ok');
            commitStep(tx, run, name, { kind: 'run', result: encoded });
          });
          attempt = 1;
          return decodeResult(encoded) as T;
        } catch (caught) {
          return handleFailure('run', name, caught, retry);
        }
      },
      sleep(seconds: number): void {
        if (replay('sleep', 'sleep')) return;
        const delay = BigInt(Math.ceil(seconds * Number(ONE_SECOND_MICROS)));
        commit((tx, run) => {
          const wakeAt = tx.timestamp.microsSinceUnixEpoch + delay;
          advance(
            tx,
            run,
            'sleep',
            { kind: 'sleep', result: encodeResult(wakeAt) },
            delay
          );
        });
        suspend();
      },
      waitForEvent<T>(event: WorkflowEvent<T>): T {
        requireEvent(event);
        const name = `wait:${event.name}`;
        const saved = replay('waitForEvent', name);
        if (saved) return eventValue(event, saved.value);
        const ready = commit((tx, run) => {
          const index = run.pendingEvents.findIndex(e => e.name === event.name);
          if (index >= 0) {
            const { value } = run.pendingEvents[index];
            const pendingEvents = run.pendingEvents.filter(
              (_, i) => i !== index
            );
            commitStep(tx, { ...run, pendingEvents }, name, {
              kind: 'waitForEvent',
              result: value,
            });
            return { value };
          }
          wait(tx, run, event.name, `waitForEvent:${name}`);
          return undefined;
        });
        if (!ready) return suspend();
        attempt = 1;
        return eventValue(event, decodeResult(ready.value));
      },
      runParallel<I, T>(
        name: string,
        items: readonly I[]
      ): WorkflowSettled<T>[] {
        const label = `${PARALLEL_PREFIX}${name}`;
        if (items.length > MAX_BRANCHES) {
          throw new Error(failures.tooManyBranches);
        }
        const inputs = encodeResult(items);
        const saved = replay('runParallel', label, inputs);
        if (saved) return saved.value as WorkflowSettled<T>[];
        if (items.length === 0) {
          commit((tx, run) =>
            commitStep(tx, run, label, {
              kind: 'runParallel',
              inputs,
              result: '[]',
            })
          );
          attempt = 1;
          return [];
        }
        commit((tx, run) => {
          const waiting = wait(tx, run, label);
          for (const branch of items.keys()) {
            const item = tx.db.workflowBranch.insert({
              id: 0n,
              runId: run.id,
              branch,
              generation: 0,
              // One copy serves every item.
              inputs: branch === 0 ? inputs : undefined,
              attempt: 0,
              inFlight: false,
              done: false,
              result: undefined,
              error: undefined,
            });
            schedule(tx, waiting, 0n, item);
          }
        });
        return suspend();
      },
    };

    let error: string | undefined;
    let result: string | undefined;
    try {
      result = encodeResult(workflow.fn(steps, decodeResult(loaded.run.args)));
      if (cursor < journal.length || pendingStep !== undefined)
        error = failures.replayMismatch;
    } catch (caught) {
      if (caught instanceof WorkflowSuspended) return;
      error = errorText(caught);
    }
    if (suspended) return;
    ctx.withTx(tx => {
      const run = current(tx);
      if (run) {
        finish(
          tx,
          run,
          error === undefined ? 'Completed' : 'Failed',
          error,
          error === undefined ? result : undefined
        );
      }
    });
  }

  return runAttempt;
}
