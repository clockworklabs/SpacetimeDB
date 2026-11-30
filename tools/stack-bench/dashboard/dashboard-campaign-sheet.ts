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
import { attemptExcluded, attemptMetrics, attemptStalling, compareCampaign, median }
  from './public/metrics.js';
import { LOG_FILE, campaignDirectory, campaignFingerprint, controllerInterrupted, dashboardCampaignState, percentage }
  from './dashboard-campaign-files.js';
import type { InspectedAttempt, ViewOptions } from './dashboard-campaign-files.js';

export interface SheetFacts {
  mode: string;
  workSelection: string | null;
  repairSelection: string | null;
  repairLimits: RepairBudget;
  agent: string | null;
  model: string | null;
  guidance: string | null;
  productionQuality: boolean | null;
  recipes: Array<{ level: number; id: string | null; contentSha256: string | null }>;
  timeLimitMinutes: number;
  spendLimitUsd: number | null;
  controllerImage: string | null;
  buildImage: string | null;
  planSha256: string;
  grading: string;
  gradingReasons: string[];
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
  repetition: number;
  status: string;
  phase: string;
  stalling: boolean;
  excluded: string | null;
  continued: boolean;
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
  featureCompletion?: DependencyCompletionBreakdown['featureCompletion'] | null;
  checkCategories?: DependencyCompletionBreakdown['checkCategories'] | null;
  variant: string;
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
  liveSpend?: number;
  stack: string;
  costPerValidRun: number | null;
  selectedAttemptId: string | null;
  score: number | null;
  points: { score: number; max: number } | null;
  unaided: number | null;
  continued: boolean;
  regressions: number | null;
  timeSec: number | null;
  spend: CostEvidence;
  spendPending: boolean;
  completionRate: number | null;
  n: number;
  attempts: SheetAttempt[];
  levels: SheetLevel[] | null;
  questlines: SheetQuestline[] | null;
}

export interface CampaignSheet {
  key: string;
  id: string;
  title: string;
  status: string;
  mode: string;
  levels: number[];
  repetitions: number;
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
  stacks: SheetStack[];
}

interface SheetAttemptView {
  inspected: InspectedAttempt;
  attempt: SheetAttempt;
}

function sheetFacts(plan: CompiledCampaignPlan): SheetFacts {
  const mode = plan.definition.mode;
  const policy = plan.dependencyPolicy?.definition ?? null;
  const agent = plan.agents[0] ?? null;
  const facts = campaignFacts(plan, { calibrationResolver });
  return {
    mode: mode.id,
    workSelection: policy?.workSelection ?? mode.workSelection ?? null,
    repairSelection: policy?.repair.selection ?? plan.definition.repair.selection,
    repairLimits: plan.definition.repair.budget,
    agent: agent?.adapter ?? null,
    model: agent?.model ?? null,
    guidance: plan.attempts[0]?.guidance ?? null,
    productionQuality: plan.attempts.every(attempt => attempt.condition.productionQuality === true)
      ? true : plan.attempts.some(attempt => attempt.condition.productionQuality === true) ? null : false,
    recipes: facts.recipes,
    timeLimitMinutes: plan.definition.budgets.attemptTimeoutMinutes,
    spendLimitUsd: plan.definition.budgets.maxCostUsdPerAttempt,
    controllerImage: facts.runtime.controllerImage,
    buildImage: facts.runtime.buildImage,
    planSha256: plan.contentSha256,
    grading: gradingStatus(facts.grading),
    gradingReasons: [...new Set(facts.grading.levels.flatMap(level => level.reasons ?? []))],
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

function attemptRegressions(attempt: InspectedAttempt): number {
  if (attempt.dependency) return attempt.dependency.regressions ?? 0;
  return attempt.result?.regressions ?? 0;
}

// Continued: the attempt resumed on a repair grant, so its first grade is a
// checkpoint baseline rather than an unaided build.
function attemptContinued(attempt: InspectedAttempt): boolean {
  if (attempt.dependency) {
    return attempt.dependency.attempts.features.some(feature =>
      typeof feature.granted === 'number' && feature.granted > 0);
  }
  return (attempt.result?.levels ?? []).some(level => level.continued);
}

function sheetLevels(attempt: InspectedAttempt | null): SheetLevel[] {
  return (attempt?.result?.levels ?? []).map(level => ({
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

function sheetAttemptView(plan: CompiledCampaignPlan, state: CampaignAttemptState,
  directory: string, interrupted: boolean): SheetAttemptView {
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
      excluded: attemptExcluded(inspected),
      continued: attemptContinued(inspected),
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
      featureCompletion: inspected.dependency?.featureCompletion ?? null,
      checkCategories: inspected.dependency?.checkCategories ?? null,
      model: inspected.model,
      effort: plan.attempts.find(entry => entry.id === inspected.id)?.effort,
      variant: inspected.variantLabel,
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
  const views = state.attempts.map(attempt =>
    sheetAttemptView(plan, attempt, directory, interrupted));
  const comparison = compareCampaign<InspectedAttempt>({
    attempts: views.map(view => view.inspected) });
  const dependency = plan.definition.mode?.id === 'dependency';
  const stacks = plan.stacks.map(stack => {
    const owned = views.filter(view => view.inspected.stack === stack.id);
    const row = comparison.rows.find(entry => entry.stack === stack.id);
    const eligible = row?.scopes.length === 1 ? row.runs.map(run => run.attempt) : [];
    // Figures a repetition cannot average — the climb, the questline board, the
    // per-level rows — come from the newest attempt that actually ran.
    const latest = owned.findLast(view => view.inspected.execution !== null) ?? null;
    const lead = latest?.inspected ?? null;
    const metrics = lead ? attemptMetrics(lead) : null;
    return {
      stack: stack.id,
      costPerValidRun: row?.costPerValidRun ?? null,
      selectedAttemptId: latest?.attempt.id ?? null,
      score: percentage(row?.final ?? null),
      points: dependency ? uniquePoints(lead?.dependency ?? null) : metrics?.raw.final ?? null,
      unaided: percentage(row?.first ?? null),
      continued: owned.some(view => view.attempt.continued),
      regressions: median(eligible.map(attemptRegressions)),
      timeSec: row?.duration ?? null,
      spend: executionSpend(owned.map(view => ({ cost: view.inspected.spend, knownCostUsd: view.inspected.spend.knownCostUsd }))),
      spendPending: owned.some(view => view.attempt.spendPending),
      completionRate: eligible.every(attempt => attempt.completion?.rate != null)
        ? median(eligible.flatMap(attempt => attempt.completion?.rate == null
          ? [] : [attempt.completion.rate])) : null,
      n: row?.n ?? 0,
      attempts: owned.map(view => view.attempt),
      levels: dependency ? null : sheetLevels(lead),
      questlines: lead?.dependency ? sheetQuestlines(lead.dependency) : null,
    };
  });
  const sheet: CampaignSheet = {
    key: basename(resolve(directory)),
    id: plan.id,
    title: plan.title,
    status: interrupted ? 'attention-required' : state.status,
    mode: plan.definition.mode?.id ?? 'sequential',
    levels: plan.definition.levels,
    repetitions: plan.definition.repetitions,
    provisional: campaignFacts(plan, { calibrationResolver }).grading.status !== 'qualified',
    mixedScope: comparison.mixedScope,
    executions: state.summary.executions,
    resumable: dependency && state.status === 'prepared' && state.summary.executions > 0,
    controllerOwner: interrupted ? null : controllerOwner,
    reportFiles: reportCurrent(directory, plan, state.updatedAt)
      ? reportPaths.filter(path => existsSync(join(directory, path)) && statSync(join(directory, path)).isFile()) : [],
    createdAt: state.createdAt,
    updatedAt: state.updatedAt,
    facts: sheetFacts(plan),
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

function uniquePoints(dependency: DependencyProgress | null): { score: number; max: number } | null {
  const unique = dependency?.score?.uniqueChecks;
  if (!unique || unique.passedPoints == null || unique.availablePoints == null) return null;
  return { score: unique.passedPoints, max: unique.availablePoints };
}
