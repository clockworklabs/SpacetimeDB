import type { Identity, Timestamp } from 'spacetimedb';
import type { ModuleExport, Range, VariantsObj } from 'spacetimedb/server';
import type {
  AdminRow,
  WorkflowBranchRow,
  WorkflowFinishedRow,
  WorkflowFireRow,
  WorkflowHistoryRow,
  WorkflowJournalRow,
  WorkflowRunRow,
} from './submodule/schema.js';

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

export type TimeIndex<Row> = {
  filter(range: Range<Timestamp>): IteratorObject<Row, undefined>;
};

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
        find(id: bigint): WorkflowBranchRow | null;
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
      readonly finishedAt: TimeIndex<WorkflowFinishedRow>;
      insert(row: WorkflowFinishedRow): WorkflowFinishedRow;
      delete(row: WorkflowFinishedRow): boolean;
      count(): bigint;
    };
    readonly workflowHistory: {
      readonly ranAt: TimeIndex<WorkflowHistoryRow>;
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

export interface WorkflowProcedureCtx<Tx extends WorkflowCtx = WorkflowCtx> {
  withTx<T>(body: (tx: Tx) => T): T;
}

/** Up to `maxAttempts` tries, `backoffSeconds * 2^(attempt - 1)` apart. */
export interface WorkflowRetry {
  maxAttempts: number;
  backoffSeconds: number;
}

export interface WorkflowStepOptions {
  retry?: WorkflowRetry;
}

export interface WorkflowOptions<Args extends VariantsObj[string]> {
  args: Args;
  /** Defaults to one attempt. */
  retry?: WorkflowRetry;
  /** Set above the slowest `run` step. Defaults to 300. */
  stepTimeoutSeconds?: number;
}

export interface WorkflowHandle<Args> {
  readonly name: string;
  /** Type only. */
  readonly __args?: Args;
}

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

export interface WorkflowSteps<Tx, Proc> {
  /** Run `fn` in the transaction that saves its result. No outside calls. */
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
  sleep(seconds: number): void;
  waitForEvent<T>(event: WorkflowEvent<T>): T;
  /** Run up to 32 items at the same time. Outcomes keep item order. */
  runParallel<I, T>(
    name: string,
    items: readonly I[],
    fn: (ctx: Proc, item: I, run: WorkflowStepInfo) => T,
    options?: WorkflowStepOptions
  ): WorkflowSettled<T>[];
}

export type WorkflowSettled<T> =
  | { ok: true; value: T }
  | { ok: false; error: string };

/** A workflow function. It must make the same step calls on every rerun. */
export type WorkflowFunction<Args, Result, Tx, Proc> = (
  step: WorkflowSteps<Tx, Proc>,
  args: Args
) => Result;

export interface WorkflowOutcome<Args, Result> {
  readonly runId: bigint;
  readonly args: Args;
  readonly status: 'Completed' | 'Failed' | 'Cancelled';
  readonly result: Result | undefined;
  readonly error: string | undefined;
}

/** Runs in its own transaction after a run finishes. Retried if it throws. */
export type WorkflowOnComplete<Args, Result, Tx> = (
  ctx: Tx,
  outcome: WorkflowOutcome<Args, Result>
) => void;

export type WorkflowFunctionExport<Ctx> = ModuleExport &
  ((ctx: Ctx, args: { arg: WorkflowFireRow }) => unknown);

export interface WorkflowSchema<
  Tx extends WorkflowCtx = WorkflowCtx,
  Proc extends WorkflowProcedureCtx<Tx> = WorkflowProcedureCtx<Tx>,
> {
  reducer(...args: unknown[]): WorkflowFunctionExport<Tx>;
  procedure(...args: unknown[]): WorkflowFunctionExport<Proc>;
}

export interface Defined {
  options: WorkflowOptions<VariantsObj[string]>;
  fn: (step: unknown, args: unknown) => unknown;
  onComplete?: (
    ctx: unknown,
    outcome: WorkflowOutcome<unknown, unknown>
  ) => void;
}

export type StepKind = keyof WorkflowSteps<unknown, unknown>;
export type JournalEntry = {
  kind: StepKind;
  inputs?: string;
  result?: string;
  error?: string;
};
