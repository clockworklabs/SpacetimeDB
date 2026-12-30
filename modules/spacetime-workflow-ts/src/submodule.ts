import {
  Range,
  ScheduleAt,
  SenderError,
  t,
  table,
  type Infer,
  type ModuleExport,
  type SumBuilder,
  type VariantsObj,
} from 'spacetimedb/server';
import {
  ConnectionId,
  Identity,
  TimeDuration,
  Timestamp,
  Uuid,
} from 'spacetimedb';

const ONE_SECOND_MICROS = 1_000_000n;
const MAX_ATTEMPTS = 10;
const MAX_BACKOFF_SECONDS = 3600;
const MAX_STEP_TIMEOUT_SECONDS = 86_400;
const DEFAULT_STEP_TIMEOUT_SECONDS = 300;
const MAX_STEPS = 10_000;
const MAX_RESULT_BYTES = 65_536;
const MAX_EVENT_LENGTH = 128;
const MAX_PENDING_EVENTS = 32;
const MAX_ERROR_LENGTH = 2048;
const MAX_ROWS = 1000;
const MAX_BRANCHES = 32;
const PARALLEL_PREFIX = 'parallel:';

/** Codes a caller can receive as a `SenderError`. */
export const errors = {
  notAuthorized: 'workflow.not_authorized',
  invalidEvent: 'workflow.invalid_event',
  tooManyEvents: 'workflow.too_many_events',
  cannotRemoveLastAdmin: 'workflow.cannot_remove_last_admin',
  unknownStep: 'workflow.unknown_step',
  restartFromRequired: 'workflow.restart_from_required',
} as const;

/** Errors recorded on a run or in its history. */
export const failures = {
  stepLost: 'workflow.step_lost',
  tooManySteps: 'workflow.too_many_steps',
  resultTooLarge: 'workflow.result_too_large',
  asyncStep: 'workflow.async_step',
  nestedStep: 'workflow.nested_step',
  replayMismatch: 'workflow.replay_mismatch',
  tooManyBranches: 'workflow.too_many_branches',
  unsupportedValue: 'workflow.unsupported_value',
  unknownWorkflow: 'workflow.unknown_workflow',
  missingCallback: 'workflow.missing_callback',
} as const;

/** Thrown inside a workflow function when a step gives up. Safe to catch. */
export class WorkflowStepError extends Error {
  constructor(
    readonly step: string,
    message: string
  ) {
    super(message);
    this.name = 'WorkflowStepError';
  }
}

/** Unwinds the workflow function when a run pauses or is no longer current. */
class WorkflowSuspended extends Error {}

type WorkflowStatusBuilder = SumBuilder<
  Record<
    'Running' | 'Waiting' | 'Completed' | 'Failed' | 'Cancelled',
    ReturnType<typeof t.unit>
  >
>;
const status: WorkflowStatusBuilder = t.enum('WorkflowStatus', {
  Running: t.unit(),
  Waiting: t.unit(),
  Completed: t.unit(),
  Failed: t.unit(),
  Cancelled: t.unit(),
});

const pendingEvent = t.object('WorkflowPendingEvent', {
  name: t.string(),
  value: t.option(t.string()),
});

const runOptions = { name: 'workflow_run', public: false } as const;
const runColumns = {
  id: t.u64().primaryKey().autoInc(),
  /** The name given to `define`. */
  workflow: t.string(),
  /** The run's arguments, saved like step results. */
  args: t.string(),
  status,
  /** Changes when an attempt starts or the run pauses, so older ones stop. */
  generation: t.u64(),
  attempt: t.u32(),
  /** An attempt has started and has not recorded its result. */
  inFlight: t.bool(),
  stepCount: t.u32(),
  lastStep: t.option(t.string()),
  waitingFor: t.option(t.string()),
  /** Events sent before the run waited for them, oldest first. */
  pendingEvents: t.array(pendingEvent),
  error: t.option(t.string()),
  /** What the workflow function returned, saved like step results. */
  result: t.option(t.string()),
  /** The run finished and its `onComplete` has not run yet. */
  completing: t.bool(),
  startedBy: t.identity().index(),
  startedAt: t.timestamp(),
  updatedAt: t.timestamp(),
  requiresCompletion: t.bool().default(false),
  pendingStep: t.option(t.string()).default(undefined),
  restartCount: t.u64().default(0n),
};
const workflowRun: ReturnType<
  typeof table<typeof runColumns, typeof runOptions>
> = table(runOptions, runColumns);

type StepKind = keyof WorkflowSteps<unknown, unknown>;
type JournalEntry = {
  kind: StepKind;
  inputs?: string;
  result?: string;
  error?: string;
};

const journalOptions = { name: 'workflow_journal', public: false } as const;
const journalColumns = {
  id: t.u64().primaryKey().autoInc(),
  runId: t.u64().index(),
  index: t.u32(),
  name: t.string(),
  /** The step's encoded result, if it returned one. */
  result: t.option(t.string()),
  /** Why the step gave up, if it did. */
  error: t.option(t.string()),
  kind: t.string().default(''),
  inputs: t.option(t.string()).default(undefined),
};
const workflowJournal: ReturnType<
  typeof table<typeof journalColumns, typeof journalOptions>
> = table(journalOptions, journalColumns);

const fireOptions = { name: 'workflow_fire', public: false } as const;
const fireColumns = {
  scheduledId: t.u64().primaryKey().autoInc(),
  scheduledAt: t.scheduleAt(),
  runId: t.u64().index(),
  generation: t.u64(),
  /** Set when the fire runs one item of a parallel step. */
  branch: t.option(t.u32()),
  branchGeneration: t.u32().default(0),
};
const workflowFire: ReturnType<
  typeof table<typeof fireColumns, typeof fireOptions>
> = table(fireOptions, fireColumns);

const branchOptions = { name: 'workflow_branch', public: false } as const;
const branchColumns = {
  id: t.u64().primaryKey().autoInc(),
  runId: t.u64().index(),
  branch: t.u32(),
  attempt: t.u32(),
  inFlight: t.bool(),
  done: t.bool(),
  result: t.option(t.string()),
  error: t.option(t.string()),
  inputs: t.option(t.string()).default(undefined),
  generation: t.u32().default(0),
};
const workflowBranch: ReturnType<
  typeof table<typeof branchColumns, typeof branchOptions>
> = table(branchOptions, branchColumns);

const finishedOptions = { name: 'workflow_finished', public: false } as const;
const finishedColumns = {
  runId: t.u64().primaryKey(),
  finishedAt: t.timestamp().index(),
};
const workflowFinished: ReturnType<
  typeof table<typeof finishedColumns, typeof finishedOptions>
> = table(finishedOptions, finishedColumns);

type HistoryStatusBuilder = SumBuilder<
  Record<'Ok' | 'Failed' | 'GaveUp', ReturnType<typeof t.unit>>
>;
const historyStatus: HistoryStatusBuilder = t.enum('WorkflowHistoryStatus', {
  Ok: t.unit(),
  Failed: t.unit(),
  GaveUp: t.unit(),
});
const historyOptions = { name: 'workflow_history', public: false } as const;
const historyColumns = {
  id: t.u64().primaryKey().autoInc(),
  runId: t.u64(),
  step: t.string(),
  attempt: t.u32(),
  status: historyStatus,
  error: t.option(t.string()),
  ranAt: t.timestamp().index(),
};
const workflowHistory: ReturnType<
  typeof table<typeof historyColumns, typeof historyOptions>
> = table(historyOptions, historyColumns);

const adminOptions = {
  name: 'workflow_admin_identity',
  public: false,
} as const;
const adminColumns = {
  identity: t.identity().primaryKey(),
  addedAt: t.timestamp(),
};
const workflowAdminIdentity: ReturnType<
  typeof table<typeof adminColumns, typeof adminOptions>
> = table(adminOptions, adminColumns);

interface WorkflowTables {
  workflowRun: typeof workflowRun;
  workflowJournal: typeof workflowJournal;
  workflowFire: typeof workflowFire;
  workflowBranch: typeof workflowBranch;
  workflowFinished: typeof workflowFinished;
  workflowHistory: typeof workflowHistory;
  workflowAdminIdentity: typeof workflowAdminIdentity;
}

export type WorkflowRunRow = Infer<typeof workflowRun.rowType>;
export type WorkflowJournalRow = Infer<typeof workflowJournal.rowType>;
export type WorkflowFireRow = Infer<typeof workflowFire.rowType>;
export type WorkflowBranchRow = Infer<typeof workflowBranch.rowType>;
type WorkflowFinishedRow = Infer<typeof workflowFinished.rowType>;
export type WorkflowHistoryRow = Infer<typeof workflowHistory.rowType>;
type AdminRow = Infer<typeof workflowAdminIdentity.rowType>;

/** The workflow tables of a host view context. */
export interface WorkflowViewCtx {
  readonly sender: Identity;
  readonly db: {
    readonly workflowRun: { iter(): Iterable<WorkflowRunRow> };
    readonly workflowHistory: {
      readonly ranAt: {
        filter(range: Range<Timestamp>): Iterable<WorkflowHistoryRow>;
      };
    };
    readonly workflowAdminIdentity: {
      readonly identity: { find(identity: Identity): AdminRow | null };
    };
  };
}

/** A host transaction context whose schema includes `workflows.tables`. */
export interface WorkflowCtx {
  readonly sender: Identity;
  readonly senderAuth: { readonly isInternal: boolean };
  readonly timestamp: Timestamp;
  readonly db: {
    readonly workflowRun: {
      iter(): Iterable<WorkflowRunRow>;
      readonly id: {
        find(id: bigint): WorkflowRunRow | null;
        update(row: WorkflowRunRow): WorkflowRunRow;
        delete(id: bigint): boolean;
      };
      insert(row: WorkflowRunRow): WorkflowRunRow;
    };
    readonly workflowJournal: {
      readonly runId: {
        filter(runId: bigint): IteratorObject<WorkflowJournalRow, undefined>;
      };
      insert(row: WorkflowJournalRow): WorkflowJournalRow;
      delete(row: WorkflowJournalRow): boolean;
    };
    readonly workflowFire: {
      readonly runId: {
        filter(runId: bigint): IteratorObject<WorkflowFireRow, undefined>;
      };
      insert(row: WorkflowFireRow): WorkflowFireRow;
      delete(row: WorkflowFireRow): boolean;
    };
    readonly workflowBranch: {
      readonly id: {
        update(row: WorkflowBranchRow): WorkflowBranchRow;
      };
      readonly runId: {
        filter(runId: bigint): IteratorObject<WorkflowBranchRow, undefined>;
      };
      insert(row: WorkflowBranchRow): WorkflowBranchRow;
      delete(row: WorkflowBranchRow): boolean;
    };
    readonly workflowFinished: {
      readonly runId: { delete(runId: bigint): boolean };
      readonly finishedAt: {
        filter(
          range: Range<Timestamp>
        ): IteratorObject<WorkflowFinishedRow, undefined>;
      };
      insert(row: WorkflowFinishedRow): WorkflowFinishedRow;
      delete(row: WorkflowFinishedRow): boolean;
      count(): bigint;
    };
    readonly workflowHistory: {
      readonly ranAt: {
        filter(
          range: Range<Timestamp>
        ): IteratorObject<WorkflowHistoryRow, undefined>;
      };
      insert(row: WorkflowHistoryRow): WorkflowHistoryRow;
      delete(row: WorkflowHistoryRow): boolean;
      count(): bigint;
    };
    readonly workflowAdminIdentity: {
      readonly identity: { find(identity: Identity): AdminRow | null };
      insert(row: AdminRow): AdminRow;
      delete(row: AdminRow): boolean;
      count(): bigint;
    };
  };
}

/** A host procedure context whose schema includes `workflows.tables`. */
export interface WorkflowProcedureCtx<Tx extends WorkflowCtx = WorkflowCtx> {
  withTx<T>(body: (tx: Tx) => T): T;
}

/** Up to `maxAttempts` tries, `backoffSeconds * 2^(attempt - 1)` apart. */
export interface WorkflowRetry {
  maxAttempts: number;
  backoffSeconds: number;
}

/** Overrides the workflow's options for one step. */
export interface WorkflowStepOptions {
  retry?: WorkflowRetry;
}

export interface WorkflowOptions<Args extends VariantsObj[string]> {
  /** The run's arguments. Saved like step results. */
  args: Args;
  /** Attempts per step. Defaults to one attempt with no retry. */
  retry?: WorkflowRetry;
  /**
   * How long to wait for an attempt before treating it as lost and starting
   * another. Set it above the slowest `run` step. Defaults to 300.
   */
  stepTimeoutSeconds?: number;
}

/** Returned by `define`. Pass it to `start`. */
export interface WorkflowHandle<Args> {
  readonly name: string;
  /** Carries the argument type. Never set. */
  readonly __args?: Args;
}

/** Identifies the current attempt of a step. */
export interface WorkflowStepInfo {
  readonly runId: bigint;
  readonly step: string;
  /** 1 for the first attempt. */
  readonly attempt: number;
  /** Stable across retries. Passing `from` to `restart` starts new work. */
  readonly idempotencyKey: string;
  readonly startedBy: Identity;
}

export interface WorkflowEvent<T> {
  readonly name: string;
  readonly validate: (value: unknown) => value is T;
}

function eventValue<T>(event: WorkflowEvent<T>, value: unknown): T {
  if (!event.validate(value)) throw new SenderError(errors.invalidEvent);
  return value;
}

/** Runs and remembers steps. Passed to every workflow function. */
export interface WorkflowSteps<Tx, Proc> {
  /**
   * Run `fn` in one transaction and save its result. Its writes and the saved
   * result commit together. `fn` must not call outside services.
   */
  tx<T>(
    name: string,
    fn: (ctx: Tx, run: WorkflowStepInfo) => T,
    options?: WorkflowStepOptions
  ): T;
  /** Run `fn` in a procedure and save its result. It can run more than once. */
  run<T>(
    name: string,
    fn: (ctx: Proc, run: WorkflowStepInfo) => T,
    options?: WorkflowStepOptions
  ): T;
  /** Pause for `seconds`. Nothing runs in the meantime. */
  sleep(seconds: number): void;
  /**
   * Pause until `sendEvent` delivers `event`, and return the value sent with it.
   */
  waitForEvent<T>(event: WorkflowEvent<T>): T;
  /**
   * Run `fn` once per item, each in its own procedure, at the same time. Waits
   * for all of them and returns their outcomes in item order. Each item retries
   * like a `run` step. Up to 32 items.
   */
  runParallel<I, T>(
    name: string,
    items: readonly I[],
    fn: (ctx: Proc, item: I, run: WorkflowStepInfo) => T,
    options?: WorkflowStepOptions
  ): WorkflowSettled<T>[];
}

/** The outcome of one item of a parallel step. */
export type WorkflowSettled<T> =
  | { ok: true; value: T }
  | { ok: false; error: string };

/** A workflow function. It must make the same step calls on every rerun. */
export type WorkflowFunction<Args, Result, Tx, Proc> = (
  step: WorkflowSteps<Tx, Proc>,
  args: Args
) => Result;

/** How a run ended. Passed to `onComplete`. */
export interface WorkflowOutcome<Args, Result> {
  readonly runId: bigint;
  readonly args: Args;
  readonly status: 'Completed' | 'Failed' | 'Cancelled';
  /** What the function returned, if it completed. */
  readonly result: Result | undefined;
  readonly error: string | undefined;
}

/**
 * Runs once in its own transaction after a run finishes. Retried like a step if
 * it throws.
 */
export type WorkflowOnComplete<Args, Result, Tx> = (
  ctx: Tx,
  outcome: WorkflowOutcome<Args, Result>
) => void;

/** The scheduled function that runs workflows. */
export type WorkflowFunctionExport<Ctx> = ModuleExport &
  ((ctx: Ctx, args: { arg: WorkflowFireRow }) => unknown);

/**
 * The host schema returned by `schema()`. Handler contexts are inferred from
 * its reducer and procedure exports.
 */
export interface WorkflowSchema<
  Tx extends WorkflowCtx = WorkflowCtx,
  Proc extends WorkflowProcedureCtx<Tx> = WorkflowProcedureCtx<Tx>,
> {
  reducer(...args: unknown[]): WorkflowFunctionExport<Tx>;
  procedure(...args: unknown[]): WorkflowFunctionExport<Proc>;
}

interface Defined {
  options: WorkflowOptions<VariantsObj[string]>;
  fn: (step: unknown, args: unknown) => unknown;
  onComplete?: (
    ctx: unknown,
    outcome: WorkflowOutcome<unknown, unknown>
  ) => void;
}

function stepKey(run: WorkflowRunRow, index: number): string {
  const key = `${run.id}:${index}`;
  return run.restartCount ? `${key}:r${run.restartCount}` : key;
}

function errorText(error: unknown): string {
  const text = error instanceof Error ? error.message : String(error);
  return text.slice(0, MAX_ERROR_LENGTH);
}

// SpacetimeDB values, found by their single bigint field rather than
// instanceof, because the server and client bundles each have their own copy
// of these classes. They come back as the classes exported by 'spacetimedb'.
const SPACETIME_TYPES = [
  ['$timestamp', Timestamp, '__timestamp_micros_since_unix_epoch__'],
  ['$duration', TimeDuration, '__time_duration_micros__'],
  ['$identity', Identity, '__identity__'],
  ['$connectionId', ConnectionId, '__connection_id__'],
  ['$uuid', Uuid, '__uuid__'],
] as const;

// Distinguish escaped keys from a literal $object field in plain JSON.
const ESCAPED = 'v1:';

function requireSync(value: unknown): void {
  if (
    typeof (value as { then?: unknown } | null | undefined)?.then === 'function'
  ) {
    throw new SenderError(failures.asyncStep);
  }
}

function serialize(value: unknown): string | undefined {
  requireSync(value);
  let escaped = false;
  const json = JSON.stringify(
    value,
    function (this: Record<string, unknown>, key: string) {
      // The raw value, before JSON.stringify applies any toJSON method.
      const item = this[key];
      if (item === undefined && Array.isArray(this)) {
        throw new SenderError(`${failures.unsupportedValue}:undefined`);
      }
      if (typeof item === 'bigint') return { $bigint: item.toString() };
      if (typeof item === 'number' && !Number.isFinite(item)) {
        throw new SenderError(`${failures.unsupportedValue}:${item}`);
      }
      if (typeof item === 'function' || typeof item === 'symbol') {
        throw new SenderError(`${failures.unsupportedValue}:${typeof item}`);
      }
      if (item === null || typeof item !== 'object') return item;
      if (Array.isArray(item)) return item;
      const fields = Object.keys(item);
      const proto = Object.getPrototypeOf(item);
      if (proto === Object.prototype || proto === null) {
        // Escape user keys that overlap the tags for saved values.
        if (fields.some(field => field.startsWith('$'))) {
          escaped = true;
          return {
            $object: Object.entries(item).filter(
              ([, value]) => value !== undefined
            ),
          };
        }
        return item;
      }
      const only = (item as Record<string, unknown>)[fields[0]];
      if (fields.length === 1 && typeof only === 'bigint') {
        const known = SPACETIME_TYPES.find(
          ([, , field]) => field === fields[0]
        );
        if (known) return { [known[0]]: only.toString() };
      }
      if (item instanceof Uint8Array && proto === Uint8Array.prototype) {
        return {
          $bytes: Array.from(item, b => b.toString(16).padStart(2, '0')).join(
            ''
          ),
        };
      }
      throw new SenderError(
        `${failures.unsupportedValue}:${item.constructor?.name ?? 'object'}`
      );
    }
  );
  return escaped ? ESCAPED + json : json;
}

function encodeResult(value: unknown): string | undefined {
  const json = serialize(value);
  if (
    json !== undefined &&
    new TextEncoder().encode(json).byteLength > MAX_RESULT_BYTES
  ) {
    throw new SenderError(failures.resultTooLarge);
  }
  return json;
}

function decodeResult(json: string | undefined): unknown {
  if (json === undefined || json === '') return undefined;
  const escaped = json.startsWith(ESCAPED);
  if (escaped) json = json.slice(ESCAPED.length);
  return JSON.parse(json, (_key, item) => {
    if (item === null || typeof item !== 'object' || Array.isArray(item)) {
      return item;
    }
    if (escaped && Array.isArray(item.$object))
      return Object.fromEntries(item.$object);
    if (typeof item.$bigint === 'string') return BigInt(item.$bigint);
    if (typeof item.$bytes === 'string') {
      return Uint8Array.from(item.$bytes.match(/../g) ?? [], (h: string) =>
        parseInt(h, 16)
      );
    }
    for (const [tag, type] of SPACETIME_TYPES) {
      if (typeof item[tag] === 'string') return new type(BigInt(item[tag]));
    }
    return item;
  });
}

const NO_RETRY: WorkflowRetry = { maxAttempts: 1, backoffSeconds: 1 };

function validateRetry(
  retry: WorkflowRetry | undefined,
  fail: (detail: string) => never
): WorkflowRetry {
  const { maxAttempts, backoffSeconds } = retry ?? NO_RETRY;
  if (
    !Number.isInteger(maxAttempts) ||
    maxAttempts < 1 ||
    maxAttempts > MAX_ATTEMPTS
  ) {
    fail('max_attempts');
  }
  if (
    !Number.isInteger(backoffSeconds) ||
    backoffSeconds < 1 ||
    backoffSeconds > MAX_BACKOFF_SECONDS
  ) {
    fail('backoff_seconds');
  }
  return { maxAttempts, backoffSeconds };
}

/** A step's retry settings: its own, else the workflow's. */
function stepRetry(
  workflow: Defined,
  step: string,
  options: WorkflowStepOptions | undefined
): WorkflowRetry {
  return validateRetry(options?.retry ?? workflow.options.retry, detail => {
    throw new Error(`workflow.invalid_step_options:${step}:${detail}`);
  });
}

function validate(
  name: string,
  def: WorkflowOptions<VariantsObj[string]>,
  taken: boolean
): void {
  const fail = (detail: string): never => {
    throw new Error(`workflow.invalid_definition:${name}:${detail}`);
  };
  if (name.length === 0 || name.length > MAX_EVENT_LENGTH) fail('name');
  if (taken) fail('duplicate_name');
  validateRetry(def.retry, fail);
  const timeout = def.stepTimeoutSeconds ?? DEFAULT_STEP_TIMEOUT_SECONDS;
  if (
    !Number.isInteger(timeout) ||
    timeout < 1 ||
    timeout > MAX_STEP_TIMEOUT_SECONDS
  ) {
    fail('step_timeout_seconds');
  }
}

/** Create the workflow tables and the functions that manage them. */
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

  const stepTimeoutMicros = (run: WorkflowRunRow): bigint =>
    BigInt(
      defined.get(run.workflow)?.options.stepTimeoutSeconds ??
        DEFAULT_STEP_TIMEOUT_SECONDS
    ) * ONE_SECOND_MICROS;

  /** Remove a run's fires, or only one parallel item's. */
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

  /** Replace the current attempt's recovery fires. */
  function replaceGuard(
    ctx: WorkflowCtx,
    run: WorkflowRunRow,
    branch?: WorkflowBranchRow
  ): void {
    clearFires(ctx, run.id, branch?.branch);
    schedule(ctx, run, stepTimeoutMicros(run), branch);
  }

  /**
   * The host deletes a scheduled procedure's row before calling it. The second
   * row keeps the run alive if the host stops before the first one is claimed.
   */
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

  function recordAttempt(
    ctx: WorkflowCtx,
    run: WorkflowRunRow,
    step: string,
    tag: 'Ok' | 'Failed' | 'GaveUp',
    error?: string
  ): void {
    const history = ctx.db.workflowHistory;
    // Prune before inserting: an index scan yields rows inserted in the
    // current transaction before committed rows.
    if (history.count() >= MAX_ROWS) {
      const oldest = history.ranAt.filter(new Range<Timestamp>()).next().value;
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

  /** Only the scheduler may run the workflow procedure. */
  function requireInternal(ctx: WorkflowCtx): void {
    if (!ctx.senderAuth.isInternal) throw new SenderError(errors.notAuthorized);
  }

  /** Mark a finished run for pruning, oldest first. */
  function retire(ctx: WorkflowCtx, runId: bigint): void {
    const finished = ctx.db.workflowFinished;
    if (finished.count() >= MAX_ROWS) {
      const oldest = finished.finishedAt
        .filter(new Range<Timestamp>())
        .next().value;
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

  function branchRow(ctx: WorkflowCtx, runId: bigint, branch: number) {
    return [...ctx.db.workflowBranch.runId.filter(runId)].find(
      b => b.branch === branch
    );
  }

  /** Delete a run's saved steps from `index` on. */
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
      pendingStep: run.waitingFor?.startsWith(PARALLEL_PREFIX)
        ? run.waitingFor
        : run.pendingStep,
      waitingFor: undefined,
      error,
      result,
      completing,
      updatedAt: ctx.timestamp,
    });
    if (completing) schedule(ctx, ended, 0n);
    else retire(ctx, run.id);
  }

  /** Run a finished run's `onComplete`. Returns false if it has not finished. */
  function complete<Tx extends WorkflowCtx>(
    ctx: WorkflowProcedureCtx<Tx>,
    arg: WorkflowFireRow
  ): boolean {
    const claimed = ctx.withTx(tx => {
      requireInternal(tx);
      const run = tx.db.workflowRun.id.find(arg.runId);
      if (run?.status.tag === 'Running' || run?.status.tag === 'Waiting') {
        return undefined;
      }
      if (!run?.completing || run.generation !== arg.generation) return null;
      const updated = tx.db.workflowRun.id.update({
        ...run,
        generation: run.generation + 1n,
        attempt: run.attempt + 1,
        inFlight: true,
        updatedAt: tx.timestamp,
      });
      replaceGuard(tx, updated);
      return { run: updated, lost: run.inFlight };
    });
    if (claimed === undefined) return false;
    if (claimed === null) return true;
    const { run } = claimed;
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
    if (claimed.lost && run.attempt > retry.maxAttempts) {
      fail(failures.stepLost, false);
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

  /** Save the result in the same transaction as the step's writes. */
  function commitStep(
    ctx: WorkflowCtx,
    run: WorkflowRunRow,
    name: string,
    entry: JournalEntry
  ): void {
    appendJournal(ctx, run, name, entry);
    const updated = ctx.db.workflowRun.id.update({
      ...run,
      attempt: run.completing ? run.attempt : 1,
      pendingStep: undefined,
      stepCount: run.stepCount + 1,
      lastStep: name,
      updatedAt: ctx.timestamp,
    });
    if (updated.status.tag === 'Running') replaceGuard(ctx, updated);
  }

  /** Save a step that ends this attempt, and run the function again later. */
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
      { attempt: 0, stepCount: run.stepCount + 1, lastStep: name },
      delayMicros
    );
  }

  /** Make the run wait for `waitingFor`, with nothing scheduled. */
  function wait(
    ctx: WorkflowCtx,
    run: WorkflowRunRow,
    waitingFor: string
  ): WorkflowRunRow {
    clearFires(ctx, run.id);
    return ctx.db.workflowRun.id.update({
      ...run,
      status: { tag: 'Waiting' },
      generation: run.generation + 1n,
      attempt: 0,
      inFlight: false,
      waitingFor,
      updatedAt: ctx.timestamp,
    });
  }

  /** Stop this attempt and run the function again after `delayMicros`. */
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

  /** Start an attempt by loading the steps that already finished. */
  function claim(ctx: WorkflowCtx, arg: WorkflowFireRow) {
    requireInternal(ctx);
    const run = ctx.db.workflowRun.id.find(arg.runId);
    if (run?.status.tag !== 'Running' || run.generation !== arg.generation) {
      return undefined;
    }
    if (!defined.has(run.workflow)) {
      finish(ctx, run, 'Failed', `${failures.unknownWorkflow}:${run.workflow}`);
      return undefined;
    }
    // Between steps the host can stop before the next request starts.
    const betweenSteps = run.inFlight && run.pendingStep === undefined;
    const claimed = ctx.db.workflowRun.id.update({
      ...run,
      requiresCompletion: needsCompletion(run),
      generation: run.generation + 1n,
      attempt: betweenSteps ? 1 : run.attempt + 1,
      inFlight: true,
      updatedAt: ctx.timestamp,
    });
    replaceGuard(ctx, claimed);
    return {
      run: claimed,
      lost: run.inFlight && !betweenSteps,
      journal: journalOf(ctx, run.id),
    };
  }

  function retryDelayMicros(retry: WorkflowRetry, attempt: number): bigint {
    return (
      BigInt(retry.backoffSeconds) *
      (1n << BigInt(attempt - 1)) *
      ONE_SECOND_MICROS
    );
  }

  /** The run, if it is still waiting on this parallel step. */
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

  /** Record one item's outcome. The last item saves them all and wakes the run. */
  function settleBranch(
    ctx: WorkflowCtx,
    runId: bigint,
    generation: bigint,
    branch: number,
    attempt: number,
    outcome: { result?: string; error?: string }
  ): void {
    const run = waitingOnBranches(ctx, runId, generation);
    if (!run) return;
    const rows = [...ctx.db.workflowBranch.runId.filter(runId)];
    const row = rows.find(b => b.branch === branch);
    if (!row?.inFlight || row.attempt !== attempt) return;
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

  /** Run one item of a parallel step, by replaying the function up to it. */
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
        attempt: row.attempt + 1,
        inFlight: true,
      });
      replaceGuard(tx, run, updated);
      return {
        run,
        row: updated,
        inputs: branches.find(b => b.branch === 0)?.inputs,
        lost: row.inFlight,
        journal: journalOf(tx, run.id),
      };
    });
    if (!claimed) return;
    const { run, row, journal } = claimed;
    const workflow = defined.get(run.workflow)!;
    const settle = (outcome: { result?: string; error?: string }) =>
      ctx.withTx(tx =>
        settleBranch(tx, run.id, run.generation, branch, row.attempt, outcome)
      );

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
        if (!current) return;
        const active = branchRow(tx, run.id, branch);
        if (active?.inFlight && active.attempt === row.attempt)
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
        if (claimed.lost) {
          if (row.attempt > retry.maxAttempts) {
            settle({ error: failures.stepLost });
            return stop();
          }
          ctx.withTx(tx => {
            if (waitingOnBranches(tx, run.id, run.generation)) {
              recordAttempt(
                tx,
                { ...run, attempt: row.attempt - 1 },
                label,
                'Failed',
                failures.stepLost
              );
            }
          });
        }
        const info: WorkflowStepInfo = {
          runId: run.id,
          step: label,
          attempt: row.attempt,
          idempotencyKey: `${stepKey(run, index)}:${branch}`,
          startedBy: run.startedBy,
        };
        try {
          // Pass the recorded value so retries also see the same optional fields.
          const input = (decodeResult(claimed.inputs) as I[])[branch];
          runningItem = true;
          settle({ result: encodeResult(fn(ctx, input, info)) });
        } catch (caught) {
          if (caught instanceof WorkflowSuspended) throw caught;
          const error = errorText(caught);
          if (
            caught instanceof SenderError ||
            row.attempt >= retry.maxAttempts
          ) {
            settle({ error });
          } else {
            ctx.withTx(tx => {
              if (!waitingOnBranches(tx, run.id, run.generation)) return;
              const current = branchRow(tx, run.id, branch);
              if (!current?.inFlight || current.attempt !== row.attempt) return;
              recordAttempt(
                tx,
                { ...run, attempt: row.attempt },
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
              schedule(tx, run, retryDelayMicros(retry, row.attempt), queued);
            });
          }
        }
        return stop();
      },
    };

    try {
      workflow.fn(steps, decodeResult(run.args));
    } catch {
      // The function stops at this item, or failed before reaching it.
    }
    if (!done) failReplay();
  }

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
    let attempt = loaded.run.attempt;
    let lost = loaded.lost;
    let cursor = 0;
    let suspended = false;

    const current = (tx: WorkflowCtx): WorkflowRunRow | undefined => {
      const run = tx.db.workflowRun.id.find(runId);
      return run?.status.tag === 'Running' && run.generation === generation
        ? run
        : undefined;
    };

    // Remembered so a function that catches the pause still stops here.
    const suspend = (): never => {
      suspended = true;
      throw new WorkflowSuspended();
    };

    /** Commit in a transaction, or stop if this attempt is no longer current. */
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

    /** Returns the saved outcome of a step, if it already finished. */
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
        recordAttempt(tx, run, name, 'GaveUp', error);
        commitStep(tx, run, name, { kind, error });
      });
      attempt = 1;
      throw new WorkflowStepError(name, error);
    };

    /** The first step that has not finished, after a lost attempt. */
    const accountForLostAttempt = (
      kind: StepKind,
      name: string,
      limit: number
    ): void => {
      if (!lost) return;
      lost = false;
      if (attempt > limit) giveUp(kind, name, failures.stepLost);
      commit((tx, run) => {
        recordAttempt(
          tx,
          { ...run, attempt: attempt - 1 },
          name,
          'Failed',
          failures.stepLost
        );
      });
    };

    const handleFailure = (
      kind: StepKind,
      name: string,
      caught: unknown,
      retry: WorkflowRetry
    ): never => {
      if (caught instanceof WorkflowSuspended) throw caught;
      const error = errorText(caught);
      // A `SenderError` rejects the step's input, so retrying cannot help.
      if (caught instanceof SenderError || attempt >= retry.maxAttempts) {
        giveUp(kind, name, error);
      }
      commit((tx, run) => {
        recordAttempt(tx, run, name, 'Failed', error);
        pause(
          tx,
          run,
          { pendingStep: `${kind}:${name}` },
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
        // Nothing commits if the host stops during a transaction, so a lost
        // attempt is safe to repeat up to the overall limit.
        accountForLostAttempt('tx', name, MAX_ATTEMPTS);
        const stepInfo = info(name);
        try {
          const result = commit((tx, claimed) => {
            const encoded = invoke(() => fn(tx, stepInfo));
            // Save the step with its writes, including a cancellation or event.
            const run = tx.db.workflowRun.id.find(runId);
            const cancelled = run?.status.tag === 'Cancelled';
            const expected = cancelled ? generation + 1n : generation;
            if (run?.generation !== expected)
              throw new SenderError(failures.replayMismatch);
            recordAttempt(tx, claimed, name, 'Ok');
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
        accountForLostAttempt('run', name, retry.maxAttempts);
        // Record the operation before the provider can receive its request key.
        commit((tx, run) =>
          tx.db.workflowRun.id.update({ ...run, pendingStep: `run:${name}` })
        );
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
        const delay = BigInt(Math.ceil(seconds)) * ONE_SECOND_MICROS;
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
          wait(tx, run, event.name);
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
              // Store one copy of the ordered inputs for all branch retries.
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
    tables,
    defineEvent,
    /**
     * Register the scheduled procedure that runs workflows. Call after
     * `schema()` and export the result.
     */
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
    /**
     * Add a workflow when the module loads. The schema types its step contexts.
     * Do not export the returned handle from the module's entry file.
     */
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
    /** Call from your module's init reducer to make the publisher an admin. */
    install(ctx: WorkflowCtx): void {
      addAdmin(ctx, ctx.sender);
    },
    /** Start a run and return its id. The caller authorizes. */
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
     * Deliver an event, with an optional value that `waitForEvent` returns. An
     * active run that is not waiting for it yet keeps it until it does. Returns
     * false if the run is unknown or finished. The caller authorizes.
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
    /**
     * Stop an active run. Returns false if it already finished. The caller
     * authorizes.
     */
    cancel,
    /**
     * Run a failed or cancelled run again from a step, given by its position or
     * the first step with that name. An interrupted parallel step requires an
     * explicit position. Returns false if the run is not failed or
     * cancelled, or its `onComplete` has not run yet. The caller authorizes.
     */
    restart,
    requireAdmin,
    views: {
      /** The latest runs, newest first. */
      workflowRunsAdmin(ctx: WorkflowViewCtx): WorkflowRunRow[] {
        if (!isAdmin(ctx)) return [];
        return [...ctx.db.workflowRun.iter()]
          .sort((a, b) => (a.id > b.id ? -1 : a.id < b.id ? 1 : 0))
          .slice(0, MAX_ROWS);
      },
      /** Retained step attempts, newest first. */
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
