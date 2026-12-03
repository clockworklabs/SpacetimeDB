import { existsSync, statSync } from 'node:fs';
import { basename, join, resolve } from 'node:path';
import type { CampaignAttemptState } from '../src/campaigns/campaign-scheduler.js';
import type { CompiledCampaignPlan } from '../src/campaigns/campaign-compiler.js';
import type { DependencyProgress } from '../src/campaigns/campaign-inspection.js';
import { executionSpend } from '../src/campaigns/campaign-report.js';
import type { CostEvidence } from '../src/evidence/cost-proof.js';
import { type DependencyCompletionBreakdown } from '../src/progression/dependency-score.js';
import type { CheckCompletion } from '../src/evidence/check-completion.js';
import { ARTIFACT_FILE, readArtifact } from '../src/evidence/artifacts.js';
import { CAMPAIGN_FILE } from '../src/campaigns/campaign-path.js';
import { campaignFacts, inspectCampaignAttempt } from '../src/campaigns/campaign-inspection.js';
import { campaignLockIsActive, readCampaignLock } from '../src/campaigns/campaign-lock.js';
import { repairBudgetLimit, type RepairBudget } from '../src/progression/repair-plan.js';
import { contained, parseRunProgress, readTextTail, attemptPause, calibrationResolver }
  from './dashboard-model.js';
import { attemptExcluded, attemptMetrics, attemptStalling, type BoardRun }
  from './public/metrics.js';
import { LOG_FILE, campaignDirectory, campaignFingerprint, controllerInterrupted, dashboardCampaignState, percentage }
  from './dashboard-campaign-files.js';
import type { InspectedAttempt, ViewOptions } from './dashboard-campaign-files.js';

export interface SheetFacts {
  mode: string;
  workSelection: string | null;
  repairSelection: string | null;
  repairLimits: RepairBudget;
  productionQuality: boolean | null;
  recipes: Array<{ level: number; id: string | null; contentSha256: string | null }>;
  timeLimitMinutes: number;
  spendLimitUsd: number | null;
  controllerImage: string | null;
  buildImage: string | null;
  planSha256: string;
  grading: string;
}

export interface ClimbPoint {
  score: number;
  max: number;
  level: number | null;
  unaided: boolean;
}

export interface SheetAttempt {
  model?: string;
  effort?: string;
  liveSpend?: number;
  id: string;
  // Index into the batch's rows: one model, agent and effort (and guidance,
  // when the batch has more than one).
  row: number;
  // Present only for a finished run that counts toward the leaderboard: features
  // in a dependency batch, check points in a levels batch.
  board: BoardRun | null;
  // Levels batches only.
  levels: SheetLevel[] | null;
  questlines: SheetQuestline[] | null;
  repetition: number;
  status: string;
  phase: string;
  stalling: boolean;
  excluded: string | null;
  logUpdatedAt: string | null;
  activityUpdatedAt?: string | null;
  paused?: boolean;
  score: number | null;
  unaided: number | null;
  repairs: { used: number; budget: number };
  timeSec: number | null;
  executionStartedAt: string | null;
  executionCompletedAt: string | null;
  executionCost?: CostEvidence;
  spend: CostEvidence;
  spendPending: boolean;
  completion: CheckCompletion | null;
  checkCategories?: DependencyCompletionBreakdown['checkCategories'] | null;
  climb: ClimbPoint[];
}

export interface SheetLevel {
  level: number;
  unaided: { score: number; max: number } | null;
  score: { score: number; max: number } | null;
  repairs: number;
}

export interface SheetQuestline {
  id: string;
  title: string;
  score: number | null;
  nodes: Array<{ id: string; status: string }>;
}

export interface SheetStack {
  stack: string;
  attempts: SheetAttempt[];
}

export interface SheetRow {
  model: string;
  agent: string;
  effort: string | null;
  guidance: string | null;
}

export interface CampaignSheet {
  key: string;
  id: string;
  title: string;
  status: string;
  mode: string;
  levels: number[];
  // Null when the stacks set different run counts.
  repetitions: number | null;
  provisional: boolean;
  mixedScope: boolean;
  executions: number;
  // A dependency campaign that stopped between executions is the one thing an
  // operator can restart; the server checks the same three facts again.
  resumable: boolean;
  controllerOwner?: string | null;
  reportFiles?: string[];
  createdAt: string;
  updatedAt: string;
  facts: SheetFacts;
  // Every run's cost, excluded runs included.
  spend: CostEvidence & { knownCostUsd?: number };
  rows: SheetRow[];
  stacks: SheetStack[];
}

interface SheetAttemptView {
  inspected: InspectedAttempt;
  attempt: SheetAttempt;
}

function sheetFacts(plan: CompiledCampaignPlan): SheetFacts {
  const mode = plan.definition.mode;
  const policy = plan.dependencyPolicy?.definition ?? null;
  const facts = campaignFacts(plan, { calibrationResolver });
  return {
    mode: mode.id,
    workSelection: policy?.workSelection ?? mode.workSelection ?? null,
    repairSelection: policy?.repair.selection ?? plan.definition.repair.selection,
    repairLimits: plan.definition.repair.budget,
    productionQuality: plan.attempts.every(attempt => attempt.condition.productionQuality === true)
      ? true : plan.attempts.some(attempt => attempt.condition.productionQuality === true) ? null : false,
    recipes: facts.recipes,
    timeLimitMinutes: plan.definition.budgets.attemptTimeoutMinutes,
    spendLimitUsd: plan.definition.budgets.maxCostUsdPerAttempt,
    controllerImage: facts.runtime.controllerImage,
    buildImage: facts.runtime.buildImage,
    planSha256: plan.contentSha256,
    grading: gradingStatus(facts.grading),
  };
}

// A campaign whose levels disagree is partly publishable and says so.
function gradingStatus(grading: ReturnType<typeof campaignFacts>['grading']): string {
  const levels = new Set(grading.levels.map(level => level.status));
  return levels.size > 1 ? 'partial' : grading.status;
}

function dependencyRepairs(plan: CompiledCampaignPlan,
  dependency: DependencyProgress): { used: number; budget: number } {
  return {
    used: dependency.history?.repairAttempts ?? 0,
    budget: repairBudgetLimit(plan.definition.repair, {
      features: dependency.nodes.length,
      depths: plan.definition.levels.length,
    }),
  };
}

function sheetLevels(attempt: InspectedAttempt): SheetLevel[] {
  return (attempt.result?.levels ?? []).map(level => ({
    level: level.level,
    unaided: level.firstAbort ? null : level.firstScore,
    score: level.finalScore,
    repairs: level.used,
  }));
}

function sheetQuestlines(dependency: DependencyProgress): SheetQuestline[] {
  const status = new Map(dependency.nodes.map(node => [node.id, node.status]));
  const scored = new Map((dependency.score?.questlines ?? [])
    .map(questline => [questline.id, questline.percentage ?? null]));
  return (dependency.questlines ?? []).map(questline => ({
    id: questline.id,
    title: questline.title,
    score: scored.get(questline.id) ?? null,
    nodes: questline.nodes.map(id => ({ id, status: status.get(id) ?? 'locked' })),
  }));
}

// One row per agent, model and effort, in plan order. Guidance splits rows only
// when the batch compares it.
function rowKey(plan: CompiledCampaignPlan, agent: { adapter: string; model: string; effort?: string },
  condition: { id: string }): string {
  return JSON.stringify([agent.adapter, agent.model, agent.effort ?? null,
    plan.conditions.length > 1 ? condition.id : null]);
}

function attemptRowKey(plan: CompiledCampaignPlan, attempt: CompiledCampaignPlan['attempts'][number]): string {
  return rowKey(plan, { adapter: attempt.agentAdapter, model: attempt.model, effort: attempt.effort },
    attempt.condition);
}

function sameRepetitions(plan: CompiledCampaignPlan): number | null {
  const counts = new Set(plan.definition.stacks.map(stack => stack.repetitions ?? plan.definition.repetitions));
  return counts.size === 1 ? [...counts][0]! : null;
}

export function sheetRows(plan: CompiledCampaignPlan): { rows: SheetRow[]; index: Map<string, number> } {
  const rows: SheetRow[] = [];
  const index = new Map<string, number>();
  for (const agent of plan.agents) for (const condition of plan.conditions) {
    const key = rowKey(plan, agent, condition);
    if (index.has(key)) continue;
    index.set(key, rows.length);
    rows.push({ model: agent.model, agent: agent.adapter, effort: agent.effort ?? null,
      guidance: plan.conditions.length > 1 ? condition.guidance.mode : null });
  }
  return { rows, index };
}

// Where a run sits on the batch leaderboard: its model's row, and what publishing
// would count for it (the final features or check points, and the cost of the
// execution that produced them).
export function leaderboardRun(plan: CompiledCampaignPlan, inspected: InspectedAttempt,
  rows: Map<string, number>): { row: number; board: BoardRun | null } {
  const planned = plan.attempts.find(entry => entry.id === inspected.id);
  const row = planned ? rows.get(attemptRowKey(plan, planned)) ?? 0 : 0;
  const metrics = attemptMetrics(inspected);
  if (attemptExcluded(inspected, new Set(plan.definition.attemptPolicy.excludeFromAnalysis))
    || inspected.status !== 'completed' || !metrics) return { row, board: null };
  const completion = inspected.dependency?.featureCompletion;
  const features = completion ? { passed: completion.passed, total: completion.selected }
    : metrics.raw.final ? { passed: metrics.raw.final.score, total: metrics.raw.final.max } : null;
  const cost = inspected.measuredCost;
  return { row, board: features && { features, costUsd: cost?.status === 'unknown' ? null : cost?.costUsd ?? null } };
}

function sheetAttemptView(plan: CompiledCampaignPlan, state: CampaignAttemptState,
  directory: string, interrupted: boolean, rows: Map<string, number>): SheetAttemptView {
  const inspected = inspectCampaignAttempt(plan, state, directory);
  const execution = inspected.execution;
  const logPath = execution
    ? join(contained(directory, execution.output, 'campaign execution'), LOG_FILE) : null;
  const log = logPath ? readTextTail(logPath) : '';
  const logUpdatedAt = logPath && existsSync(logPath)
    ? new Date(statSync(logPath).mtimeMs).toISOString() : null;
  const running = inspected.status === 'running' && !interrupted;
  const pause = attemptPause(plan, state, directory);
  const paused = running && pause?.resumedAt === null;
  const repairLimit = repairBudgetLimit(plan.definition.repair, {
    features: plan.featureCatalog?.definition.nodes.length ?? 1,
    depths: plan.definition.levels.length,
  });
  const progress = parseRunProgress(log, { repairs: repairLimit,
    running, status: inspected.status,
    dependency: plan.definition.mode?.id === 'dependency' });
  const metrics = attemptMetrics({ ...inspected, logUpdatedAt });
  const repairs = inspected.dependency ? dependencyRepairs(plan, inspected.dependency) : null;
  const excluded = attemptExcluded(inspected, new Set(plan.definition.attemptPolicy.excludeFromAnalysis));
  const planned = plan.attempts.find(entry => entry.id === inspected.id);
  return {
    inspected,
    attempt: {
      id: inspected.id,
      repetition: inspected.repetition,
      status: interrupted && inspected.status === 'running' ? 'interrupted' : inspected.status,
      phase: interrupted && inspected.status === 'running'
        ? 'Controller stopped before completion' : paused ? `Paused at L${pause.depth}` : progress.phase,
      stalling: attemptStalling({ ...inspected, paused }),
      paused,
      excluded,
      logUpdatedAt,
      score: percentage(metrics?.final ?? null),
      unaided: percentage(metrics?.first ?? null),
      repairs: repairs ?? { used: metrics?.repairs ?? 0, budget: repairLimit },
      timeSec: metrics?.duration ?? null,
      executionStartedAt: execution?.startedAt ?? null,
      executionCompletedAt: execution?.completedAt ?? null,
      executionCost: inspected.cost,
      spend: inspected.spend,
      spendPending: inspected.status === 'running' || inspected.status === 'pending',
      completion: inspected.completion,
      checkCategories: inspected.dependency?.checkCategories ?? null,
      model: inspected.model,
      effort: planned?.effort,
      ...leaderboardRun(plan, inspected, rows),
      levels: inspected.dependency ? null : sheetLevels(inspected),
      questlines: inspected.dependency ? sheetQuestlines(inspected.dependency) : null,
      climb: progress.series,
    },
  };
}

const sheetCache = new Map<string, { fingerprint: string; sheet: CampaignSheet }>();

// Facts and per-stack figures. No log text and no package walk: the climb and
// the phase come from the run output the controller already writes.
export function campaignSheet(resultsRoot: string, key: string,
  { controllerActive = campaignLockIsActive }: ViewOptions = {}): CampaignSheet {
  const directory = campaignDirectory(resultsRoot, key);
  const reportPaths = ['report/report.html', 'report/export-manifest.json'];
  const fingerprint = campaignFingerprint(directory,
    [CAMPAIGN_FILE.plan, CAMPAIGN_FILE.state, `report/${CAMPAIGN_FILE.reportJson}`, ...reportPaths],
    [ARTIFACT_FILE.run, ARTIFACT_FILE.progressionState, 'depth-pause.json']);
  const { plan, state } = dashboardCampaignState(directory);
  const interrupted = controllerInterrupted(controllerActive, directory, plan, state.status);
  const controllerOwner = readCampaignLock(directory)?.ownershipMarkerSha256 ?? null;
  const cacheKey = `${directory}:${interrupted ? 'interrupted' : 'live'}:${controllerOwner ?? ''}`;
  const cached = sheetCache.get(cacheKey);
  if (cached?.fingerprint === fingerprint) return cached.sheet;
  const { rows, index } = sheetRows(plan);
  const views = state.attempts.map(attempt =>
    sheetAttemptView(plan, attempt, directory, interrupted, index));
  const dependency = plan.definition.mode?.id === 'dependency';
  const stacks = plan.stacks.map(stack => ({ stack: stack.id,
    attempts: views.filter(view => view.inspected.stack === stack.id).map(view => view.attempt) }));
  const sheet: CampaignSheet = {
    key: basename(resolve(directory)),
    id: plan.id,
    title: plan.title,
    status: interrupted ? 'attention-required' : state.status,
    mode: plan.definition.mode.id,
    levels: plan.definition.levels,
    repetitions: sameRepetitions(plan),
    provisional: campaignFacts(plan, { calibrationResolver }).grading.status !== 'qualified',
    mixedScope: new Set(views.flatMap(view => view.attempt.board
      ? [view.attempt.board.features.total] : [])).size > 1,
    executions: state.summary.executions,
    resumable: dependency && state.status === 'prepared' && state.summary.executions > 0,
    controllerOwner: interrupted ? null : controllerOwner,
    reportFiles: reportCurrent(directory, plan, state.updatedAt)
      ? reportPaths.filter(path => existsSync(join(directory, path)) && statSync(join(directory, path)).isFile()) : [],
    createdAt: state.createdAt,
    updatedAt: state.updatedAt,
    facts: sheetFacts(plan),
    spend: executionSpend(views.map(view => ({ cost: view.inspected.spend, knownCostUsd: view.inspected.spend.knownCostUsd }))),
    rows,
    stacks,
  };
  sheetCache.set(cacheKey, { fingerprint, sheet });
  return sheet;
}

// The report records the plan and state it was built from; a later state makes it an earlier report.
function reportCurrent(directory: string, plan: CompiledCampaignPlan, updatedAt: string): boolean {
  try {
    const report = readArtifact(join(directory, 'report', CAMPAIGN_FILE.reportJson), { expectedKind: 'campaign_report' });
    return report.identities.experiment?.sha256 === plan.contentSha256 && report.timestamps.completedAt === updatedAt;
  } catch { return false; }
}

