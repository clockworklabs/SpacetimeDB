import { type Identity, type Timestamp } from 'spacetimedb';
import {
  Range,
  SenderError,
  t,
  type Infer,
  type VariantsObj,
} from 'spacetimedb/server';
import { errors, failures } from './errors.js';
import { MAX_EVENT_LENGTH, validate } from './options.js';
import { createAttempt } from './submodule/attempt.js';
import { createRuns, MAX_ROWS, PARALLEL_PREFIX } from './submodule/runs.js';
import {
  workflowAdminIdentity,
  workflowBranch,
  workflowFinished,
  workflowFire,
  workflowHistory,
  workflowJournal,
  workflowRun,
  type WorkflowFireRow,
  type WorkflowHistoryRow,
  type WorkflowRunRow,
  type WorkflowTables,
} from './submodule/schema.js';
import type {
  Defined,
  WorkflowCtx,
  WorkflowEvent,
  WorkflowFunction,
  WorkflowFunctionExport,
  WorkflowHandle,
  WorkflowOnComplete,
  WorkflowOptions,
  WorkflowProcedureCtx,
  WorkflowSchema,
  WorkflowViewCtx,
} from './types.js';
import { decodeResult, encodeResult, eventValue } from './values.js';

export { errors, failures, WorkflowStepError } from './errors.js';
export type {
  WorkflowBranchRow,
  WorkflowFireRow,
  WorkflowHistoryRow,
  WorkflowJournalRow,
  WorkflowRunRow,
} from './submodule/schema.js';
export type {
  WorkflowCtx,
  WorkflowEvent,
  WorkflowFunction,
  WorkflowFunctionExport,
  WorkflowHandle,
  WorkflowOnComplete,
  WorkflowOptions,
  WorkflowOutcome,
  WorkflowProcedureCtx,
  WorkflowRetry,
  WorkflowSchema,
  WorkflowSettled,
  WorkflowStepInfo,
  WorkflowStepOptions,
  WorkflowSteps,
  WorkflowViewCtx,
} from './types.js';

const MAX_PENDING_EVENTS = 32;

export function client() {
  const defined = new Map<string, Defined>();
  const events = new Map<string, WorkflowEvent<unknown>>();

  function requireEvent(event: WorkflowEvent<unknown>): void {
    if (events.get(event.name) !== event)
      throw new SenderError(errors.invalidEvent);
  }

  function defineEvent(name: string): WorkflowEvent<void>;
  function defineEvent<T>(
    name: string,
    validate: (value: unknown) => value is T
  ): WorkflowEvent<T>;
  function defineEvent(
    name: string,
    validate?: WorkflowEvent<unknown>['validate']
  ): WorkflowEvent<unknown> {
    if (
      !name ||
      name.length > MAX_EVENT_LENGTH ||
      name.startsWith(PARALLEL_PREFIX) ||
      events.has(name)
    ) {
      throw new SenderError(errors.invalidEvent);
    }
    const event: WorkflowEvent<unknown> = {
      name,
      validate: validate ?? (value => value === undefined),
    };
    events.set(name, event);
    return event;
  }

  const tables: WorkflowTables = {
    workflowRun,
    workflowJournal,
    workflowFire,
    workflowBranch,
    workflowFinished,
    workflowHistory,
    workflowAdminIdentity,
  };

  const runs = createRuns(defined);
  const { advance, cancel, restart, schedule } = runs;
  const runAttempt = createAttempt(defined, requireEvent, runs);

  function isAdmin(ctx: WorkflowViewCtx): boolean {
    return ctx.db.workflowAdminIdentity.identity.find(ctx.sender) != null;
  }

  function requireAdmin(ctx: WorkflowCtx): void {
    if (!isAdmin(ctx)) throw new SenderError(errors.notAuthorized);
  }

  function addAdmin(ctx: WorkflowCtx, identity: Identity): void {
    if (ctx.db.workflowAdminIdentity.identity.find(identity) == null) {
      ctx.db.workflowAdminIdentity.insert({ identity, addedAt: ctx.timestamp });
    }
  }

  return {
    tables,
    defineEvent,
    /** Call after `schema()` and export the result. */
    workflowProcedure<
      Tx extends WorkflowCtx,
      Proc extends WorkflowProcedureCtx<Tx>,
    >(spacetimedb: WorkflowSchema<Tx, Proc>): WorkflowFunctionExport<Proc> {
      return spacetimedb.procedure(
        { name: 'workflow_run_attempt', onSchedule: workflowFire },
        { arg: workflowFire.rowType },
        t.unit(),
        (ctx: Proc, { arg }: { arg: WorkflowFireRow }) => {
          runAttempt(ctx, arg);
          return {};
        }
      );
    },
    /** Do not export the handle from the module's entry file. */
    define<
      Tx extends WorkflowCtx,
      Proc extends WorkflowProcedureCtx<Tx>,
      Args extends VariantsObj[string],
      Result,
    >(
      _spacetimedb: WorkflowSchema<Tx, Proc>,
      name: string,
      options: WorkflowOptions<Args>,
      fn: WorkflowFunction<Infer<Args>, Result, Tx, Proc>,
      onComplete?: WorkflowOnComplete<Infer<Args>, Result, Tx>
    ): WorkflowHandle<Infer<Args>> {
      validate(name, options, defined.has(name));
      defined.set(name, {
        options,
        fn: fn as Defined['fn'],
        onComplete: onComplete as Defined['onComplete'],
      });
      return { name };
    },
    /** Call from `init`. Makes the publisher an admin. */
    install(ctx: WorkflowCtx): void {
      addAdmin(ctx, ctx.sender);
    },
    /** Returns the run id. Does not check permissions. */
    start<Args>(
      ctx: WorkflowCtx,
      workflow: WorkflowHandle<Args>,
      args: Args
    ): bigint {
      const definition = defined.get(workflow.name);
      if (!definition) {
        throw new Error(`${failures.unknownWorkflow}:${workflow.name}`);
      }
      const run = ctx.db.workflowRun.insert({
        id: 0n,
        workflow: workflow.name,
        // JSON encodes the empty string as '""', leaving '' for undefined.
        args: encodeResult(args) ?? '',
        status: { tag: 'Running' },
        generation: 0n,
        attempt: 0,
        inFlight: false,
        stepCount: 0,
        lastStep: undefined,
        waitingFor: undefined,
        pendingEvents: [],
        error: undefined,
        result: undefined,
        completing: false,
        requiresCompletion: definition.onComplete !== undefined,
        pendingStep: undefined,
        restartCount: 0n,
        startedBy: ctx.sender,
        startedAt: ctx.timestamp,
        updatedAt: ctx.timestamp,
      });
      schedule(ctx, run, 0n);
      return run.id;
    },
    /**
     * Saves the event until the run waits for it. Returns false if the run is
     * unknown or finished. Does not check permissions.
     */
    sendEvent<T>(
      ctx: WorkflowCtx,
      runId: bigint,
      event: WorkflowEvent<T>,
      ...[value]: [T] extends [void] ? [] : [value: NoInfer<T>]
    ): boolean {
      requireEvent(event);
      const encoded = encodeResult(value);
      eventValue(event, decodeResult(encoded));
      const run = ctx.db.workflowRun.id.find(runId);
      if (run?.status.tag !== 'Running' && run?.status.tag !== 'Waiting') {
        return false;
      }
      if (run.waitingFor === event.name) {
        advance(
          ctx,
          run,
          `wait:${event.name}`,
          { kind: 'waitForEvent', result: encoded },
          0n
        );
        return true;
      }
      if (run.pendingEvents.length >= MAX_PENDING_EVENTS) {
        throw new SenderError(errors.tooManyEvents);
      }
      ctx.db.workflowRun.id.update({
        ...run,
        pendingEvents: [
          ...run.pendingEvents,
          { name: event.name, value: encoded },
        ],
      });
      return true;
    },
    /** Returns false if the run already finished. Does not check permissions. */
    cancel,
    /**
     * `from` is a step position or name. A parallel step needs its position.
     * Returns false unless the run failed or was cancelled and its `onComplete`
     * has run. Does not check permissions.
     */
    restart,
    requireAdmin,
    views: {
      workflowRunsAdmin(ctx: WorkflowViewCtx): WorkflowRunRow[] {
        if (!isAdmin(ctx)) return [];
        return [...ctx.db.workflowRun.iter()]
          .sort((a, b) => (a.id > b.id ? -1 : a.id < b.id ? 1 : 0))
          .slice(0, MAX_ROWS);
      },
      workflowHistoryAdmin(ctx: WorkflowViewCtx): WorkflowHistoryRow[] {
        if (!isAdmin(ctx)) return [];
        return [
          ...ctx.db.workflowHistory.ranAt.filter(new Range<Timestamp>()),
        ].reverse();
      },
    },
    reducers: {
      cancelWorkflowRun: {
        params: { runId: t.u64() },
        handler(ctx: WorkflowCtx, { runId }: { runId: bigint }): void {
          requireAdmin(ctx);
          cancel(ctx, runId);
        },
      },
      restartWorkflowRun: {
        params: { runId: t.u64(), from: t.option(t.u32()) },
        handler(
          ctx: WorkflowCtx,
          { runId, from }: { runId: bigint; from: number | undefined }
        ): void {
          requireAdmin(ctx);
          restart(ctx, runId, from);
        },
      },
      addWorkflowAdminIdentity: {
        params: { identity: t.identity() },
        handler(ctx: WorkflowCtx, { identity }: { identity: Identity }): void {
          requireAdmin(ctx);
          addAdmin(ctx, identity);
        },
      },
      removeWorkflowAdminIdentity: {
        params: { identity: t.identity() },
        handler(ctx: WorkflowCtx, { identity }: { identity: Identity }): void {
          requireAdmin(ctx);
          const existing = ctx.db.workflowAdminIdentity.identity.find(identity);
          if (!existing) return;
          if (ctx.db.workflowAdminIdentity.count() <= 1n) {
            throw new SenderError(errors.cannotRemoveLastAdmin);
          }
          ctx.db.workflowAdminIdentity.delete(existing);
        },
      },
    },
  };
}
