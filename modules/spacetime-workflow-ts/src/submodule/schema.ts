import { t, table, type Infer, type SumBuilder } from 'spacetimedb/server';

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
  workflow: t.string(),
  args: t.string(),
  status,
  /** Changes when an attempt starts or the run pauses, so older ones stop. */
  generation: t.u64(),
  attempt: t.u32(),
  inFlight: t.bool(),
  stepCount: t.u32(),
  lastStep: t.option(t.string()),
  waitingFor: t.option(t.string()),
  pendingStep: t.option(t.string()),
  restartCount: t.u64(),
  /** Events sent before the run waited for them, oldest first. */
  pendingEvents: t.array(pendingEvent),
  error: t.option(t.string()),
  result: t.option(t.string()),
  /** The run finished and its `onComplete` has not run yet. */
  completing: t.bool(),
  requiresCompletion: t.bool(),
  startedBy: t.identity().index(),
  startedAt: t.timestamp(),
  updatedAt: t.timestamp(),
};
export const workflowRun: ReturnType<
  typeof table<typeof runColumns, typeof runOptions>
> = table(runOptions, runColumns);

const journalOptions = { name: 'workflow_journal', public: false } as const;
const journalColumns = {
  id: t.u64().primaryKey().autoInc(),
  runId: t.u64().index(),
  index: t.u32(),
  kind: t.string(),
  name: t.string(),
  inputs: t.option(t.string()),
  result: t.option(t.string()),
  error: t.option(t.string()),
};
export const workflowJournal: ReturnType<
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
  branchGeneration: t.u32(),
};
export const workflowFire: ReturnType<
  typeof table<typeof fireColumns, typeof fireOptions>
> = table(fireOptions, fireColumns);

const branchOptions = { name: 'workflow_branch', public: false } as const;
const branchColumns = {
  id: t.u64().primaryKey().autoInc(),
  runId: t.u64().index(),
  branch: t.u32(),
  generation: t.u32(),
  attempt: t.u32(),
  inFlight: t.bool(),
  done: t.bool(),
  inputs: t.option(t.string()),
  result: t.option(t.string()),
  error: t.option(t.string()),
};
export const workflowBranch: ReturnType<
  typeof table<typeof branchColumns, typeof branchOptions>
> = table(branchOptions, branchColumns);

const finishedOptions = { name: 'workflow_finished', public: false } as const;
const finishedColumns = {
  runId: t.u64().primaryKey(),
  finishedAt: t.timestamp().index(),
};
export const workflowFinished: ReturnType<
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
export const workflowHistory: ReturnType<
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
export const workflowAdminIdentity: ReturnType<
  typeof table<typeof adminColumns, typeof adminOptions>
> = table(adminOptions, adminColumns);

export interface WorkflowTables {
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
export type WorkflowFinishedRow = Infer<typeof workflowFinished.rowType>;
export type WorkflowHistoryRow = Infer<typeof workflowHistory.rowType>;
export type AdminRow = Infer<typeof workflowAdminIdentity.rowType>;
