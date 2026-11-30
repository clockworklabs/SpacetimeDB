import { retainedRunCost } from '../evidence/retained-run-cost.js';
import { ARTIFACT_FILE } from '../evidence/artifacts.js';
import { canonicalDefinitionJson, canonicalizeDefinition } from '../composition/definition-plan.js';
import { RUN_INDEX_CAP } from '../composition/tracks.js';
import { sha256 } from '../evidence/provenance.js';
import { campaignGradingQualification } from './campaign-compiler.js';
import type { CampaignAttemptPlan, CampaignGradingQualification,
  CompiledCampaignPlan } from './campaign-compiler.js';
import type { CampaignExecution, CampaignState } from './campaign-scheduler.js';
import { campaignTimeBudget, timeGrantReceiptSchema } from './campaign-time-grant.js';
import type { CampaignTimeBudget } from './campaign-time-grant.js';
import { classifyCampaignExecution } from './campaign-scheduler.js';
import type { RunOutcome } from '../evidence/outcomes.js';
import { runCostEvidence, sessionCostEvidence, sumCostEvidence } from '../evidence/cost-proof.js';
import type { CostEvidence } from '../evidence/cost-proof.js';
import { checkpointSchema, completionSchema, costEvidenceSchema, completionCurve, recordedExecutionSpend } from '../evidence/run-checkpoints.js';
import type { CompletionCurve, RunCheckpoint } from '../evidence/run-checkpoints.js';
import { progressionEngine } from '../progression/progression-engine.js';
import { scoreDependencyState } from '../progression/dependency-score.js';
import type { DependencyState } from '../progression/dependency-mode.js';
import { checkCompletion } from '../evidence/check-completion.js';
import type { CheckCompletion, CheckStatus } from '../evidence/check-completion.js';
import { CAMPAIGN_FILE } from './campaign-path.js';
import type { BenchmarkRunRecord, GradeBundleSelection, RunLevelRecord, RunTotals }
  from '../evidence/benchmark-run.js';
import { assessStoppedProviderContinuation, providerWaitSummary }
  from '../agents/provider-continuation-audit.js';
import type { HistoricalProviderContinuation, ProviderWaitSummary }
  from '../agents/provider-continuation-audit.js';
import { isRecord } from '../values.js';

export const CAMPAIGN_REPORT_SCHEMA_VERSION = 8;

interface RunCheck {
  executionId: string;
  featureId: string | number;
  criterionId: string;
  points: number;
  [key: string]: unknown;
}

export interface RunSelection extends Omit<GradeBundleSelection,
'checks' | 'observedChecks'> {
  sha256?: string;
  checks?: RunCheck[];
  observedChecks?: Array<{ points?: number; [key: string]: unknown }>;
  specifications?: {
    observed?: string[];
    requested?: string[];
    expected?: string[];
  };
  schemaVersion?: number;
}

interface RunObservation {
  reportedChecks?: unknown[];
  observedPoints?: number;
  passedPoints?: number;
  sourceSha256?: string;
  artifact?: string;
  outcome?: unknown;
  selectionSha256?: string;
  selectedChecks?: string[];
  scoreContribution?: boolean;
  repairVisible?: boolean;
}

interface RunLevel extends Omit<Partial<RunLevelRecord>,
'selection' | 'firstBuild' | 'repair'> {
  firstBuild?: {
    score?: number;
    max?: number;
    outcome?: RunOutcome;
    observations?: RunObservation;
    source?: unknown;
    [key: string]: unknown;
  };
  score?: number;
  max?: number;
  repairCostUsd?: number;
  repairs?: number;
  repair?: unknown;
  outcome?: RunOutcome;
  selection?: RunSelection;
}

export interface BenchmarkRun extends Partial<Pick<BenchmarkRunRecord,
'id' | 'parentAttemptId' | 'outcome' | 'checkpoints' | 'progressionResume' | 'pricing'>> {
  levels?: RunLevel[];
  condition?: { requested?: { levels?: Array<{ level: number; selection?: RunSelection }> } };
  outcome?: RunOutcome;
  totals?: Partial<RunTotals>;
  progressionStatus?: {
    phase?: string;
    score?: { completion?: CheckCompletion; questlines?: Array<{id: string; title: string; completion?: CheckCompletion}>;
      questlineAveragePercentage?: number | null; uniqueChecks?: {
      gradedPoints?: number;
      availablePoints?: number;
      percentage?: number | null;
    } };
  };
}

export interface MetricSummary {
  n: number;
  center: number | null;
  spread: { kind: string; [key: string]: number | string } | null;
  min: number | null;
  max: number | null;
}

export interface CampaignRunObservationSummary {
  selectedChecks: number;
  reportedChecks: number | null;
  selectedPoints: number | null;
  observedPoints: number | null;
  passedPoints: number | null;
  passRate: number | null;
  coverageRate: number | null;
  scoreContribution: false;
  repairVisible: false;
  levels: Array<{
    level: number;
    specifications: string[];
    selectedChecks: number;
    reportedChecks: number | null;
    selectedPoints: number | null;
    observedPoints: number | null;
    passedPoints: number | null;
    passRate: number | null;
    coverageRate: number | null;
    scoreContribution: false;
    repairVisible: false;
    sourceSha256: string | null;
    artifact: string | null;
    outcome: unknown;
  }>;
}

export interface CampaignReportCondition {
  key: string;
  stack: string;
  agent: { adapter: string; model: string; providerRoute?: string; maxOutputTokens?: number };
  condition: { id: string; contentSha256: string; requested?: {
    levels?: Array<{ level: number; selection?: RunSelection }> } };
  sample: {
    plannedAttempts: number;
    completedAttempts: number;
    invalidAttempts: number;
    pendingAttempts: number;
    executions: number;
    invalidExecutions: number;
    invalidExecutionRate: number;
  };
  metrics: Record<string, MetricSummary>;
  targetDelivery: { passedAttempts: number; assignedAttempts: number; rate: number };
  spend: CampaignSpend;
  firstBuildObservations: {
    sample: { selectedAttempts: number; measuredAttempts: number };
    metrics: { passRate: MetricSummary; coverageRate: MetricSummary };
  } | null;
}

interface CampaignReportExecution {
  id: string;
  status: string;
  outcome: unknown;
  evidence: string;
  admissionEvidence: string;
  firstBuildObservations: CampaignRunObservationSummary | null;
  metrics?: Record<string, number | null> | null;
  cost: CostEvidence;
  recorded?: CostEvidence;
  usage: ExecutionUsage;
  providerContinuation?: HistoricalProviderContinuation | null;
  providerWaits?: ProviderWaitSummary | null;
  [key: string]: unknown;
}

export type CampaignSpend = CostEvidence & {
  /** Sum of available exact amounts, upper bounds, and priced lower bounds; must not be assumed to be a lower bound. */
  knownCostUsd: number;
  unknownExecutions: number;
  boundedExecutions: number;
};

interface CampaignReportAttempt extends CampaignAttemptPlan {
  status: string;
  timeBudget?: CampaignTimeBudget;
  executions: CampaignReportExecution[];
  metrics: Record<string, number | null> | null;
  firstBuildObservations: CampaignRunObservationSummary | null;
  spend: CampaignSpend;
  completion: CheckCompletion;
  curve: CompletionCurve;
  // Dependency points use the progression's scoring; raw when an older run cannot be replayed.
  curveBasis?: 'progression' | 'raw';
  groups: Array<{ id: string; title: string; completion: CheckCompletion;
    cost: CostEvidence; costAttribution: 'not-separable' | 'measured-work' }>;
}

export interface ExecutionUsage {
  input: number | null;
  output: number | null;
  cacheWrite: number | null;
  cacheRead: number | null;
  pricing: unknown;
  build: CostEvidence;
  repair: CostEvidence;
  resume: CostEvidence;
}

export interface CampaignReport {
  reportSchemaVersion: number;
  campaign: { id: string; version: string; state: string; sha256: string; title: string };
  scope: {
    track: string;
    levels: number[];
    selection: unknown;
    bindings: Array<{ level: number; [key: string]: unknown }>;
    grading: CampaignGradingQualification;
    stacks: Array<{ id: string; [key: string]: unknown }>;
    agents: unknown[];
    conditions: CampaignReportCondition['condition'][];
    repetitions: number;
    repetitionsByStack: Record<string, number>;
    parallelism: number;
    runtime: Record<string, unknown>;
    pricing: Record<string, unknown>;
  };
  policy: { primaryMetric: string; secondaryMetrics: string[]; dispersion: string;
    spendThresholdsUsd?: number[]; completionTargets?: number[];
    [key: string]: unknown };
  attempts: CampaignReportAttempt[];
  conditions: CampaignReportCondition[];
  summary: { campaignStatus: string; plannedAttempts: number; completedAttempts: number;
    invalidAttempts: number; invalidAttemptRate: number; pendingAttempts: number;
    runningAttempts: number; executions: number; invalidExecutions: number;
    invalidExecutionRate: number; spend: CampaignSpend };
  limitations: string[];
  contentSha256: string;
}

const number = (value: unknown): number | null => typeof value === 'number' && Number.isFinite(value)
  ? value : null;
const ratio = (value: number | null, max: number | null): number | null =>
  value !== null && max !== null && Number.isFinite(value) && Number.isFinite(max) && max > 0
  ? Number((value / max).toFixed(6)) : null;
const mean = (values: number[]): number =>
  values.reduce((total, value) => total + value, 0) / values.length;

function declaredMax(measurableMax: unknown, outcome: RunOutcome | undefined,
  selection: RunSelection | undefined): number | null {
  if (typeof measurableMax !== 'number' || !Number.isFinite(measurableMax)
    || measurableMax < 0) return null;
  if (outcome?.inconclusive != null && !Array.isArray(outcome.inconclusive)) return null;
  if (outcome?.harnessFailures != null && !Array.isArray(outcome.harnessFailures)) return null;
  const unavailable = [...new Set([
    ...(outcome?.inconclusive ?? []),
    ...(outcome?.harnessFailures ?? []),
  ])];
  if (!unavailable.length) return measurableMax;
  if (!Array.isArray(selection?.checks)) return null;
  let unavailablePoints = 0;
  for (const key of unavailable) {
    const [executionId, featureId, criterionId, ...extra] = String(key).split('/');
    if (extra.length || !executionId || !featureId || !criterionId) return null;
    const check = selection.checks.find(item => item.executionId === executionId
      && String(item.featureId) === featureId && String(item.criterionId) === criterionId);
    if (!check || !Number.isFinite(check.points) || check.points < 0) return null;
    unavailablePoints += check.points;
  }
  return measurableMax + unavailablePoints;
}

function quantile(sorted: number[], p: number): number {
  if (sorted.length === 1) return sorted[0]!;
  const index = (sorted.length - 1) * p;
  const low = Math.floor(index);
  const high = Math.ceil(index);
  return sorted[low]! + (sorted[high]! - sorted[low]!) * (index - low);
}

// A spread needs a sample. Below three completed attempts the centre and the
// range are reported and the spread stays null rather than describing noise.
const MINIMUM_SPREAD_SAMPLE = 3;

function summarize(values: Array<number | null | undefined>, dispersion: string): MetricSummary {
  const present = values.filter((value): value is number => typeof value === 'number'
    && Number.isFinite(value)).sort((a, b) => a - b);
  if (!present.length) return { n: 0, center: null, spread: null, min: null, max: null };
  const spreadable = present.length >= MINIMUM_SPREAD_SAMPLE;
  if (dispersion === 'median-iqr') return {
    n: present.length,
    center: Number(quantile(present, 0.5).toFixed(6)),
    spread: spreadable ? { kind: 'iqr', q1: Number(quantile(present, 0.25).toFixed(6)),
      q3: Number(quantile(present, 0.75).toFixed(6)) } : null,
    min: present[0]!, max: present.at(-1)!,
  };
  const center = mean(present);
  const variance = present.length > 1
    ? present.reduce((total, value) => total + ((value - center) ** 2), 0) / (present.length - 1)
    : 0;
  return { n: present.length, center: Number(center.toFixed(6)),
    spread: spreadable ? { kind: 'sd', value: Number(Math.sqrt(variance).toFixed(6)) } : null,
    min: present[0]!, max: present.at(-1)! };
}

type PlannedLevels = ReadonlyArray<{ level: number; selection: { scoredPoints: number } }>;

// A sequential attempt that stops early scores zero on the levels it never
// reached, so it cannot outscore one that went further.
export function campaignUnreachedPoints(run: { progressionStatus?: unknown; levels?: Array<{ level?: number }> },
  planned: PlannedLevels): number {
  if (run.progressionStatus !== undefined) return 0;
  const reached = new Set((run.levels ?? []).map(level => level.level));
  return planned.filter(level => !reached.has(level.level))
    .reduce((sum, level) => sum + level.selection.scoredPoints, 0);
}

export function campaignFirstBuildRate(run: { progressionStatus?: unknown;
  levels?: Array<{ level?: number; firstBuild?: { score?: number; max?: number } | null }> },
  planned: PlannedLevels): number | null {
  const levels = run.levels ?? [];
  if (!levels.length || levels.some(level => number(level.firstBuild?.score) === null || number(level.firstBuild?.max) === null)) return null;
  return ratio(levels.reduce((sum, level) => sum + level.firstBuild!.score!, 0),
    levels.reduce((sum, level) => sum + level.firstBuild!.max!, campaignUnreachedPoints(run, planned)));
}

// Duration covers this execution only, so subtract only its throttle and operator waits.
export function campaignActiveDurationMs(run: {
  totals?: { durationSec?: number | null; pausedDurationSec?: number | null; gradingWaitSec?: number | null };
  levels?: Array<{ level?: number; sessionTotals?: { providerThrottle?: { waitedMs?: number } } }>;
  progressionResume?: { inheritedLevels?: number[] } | null;
}): number | null {
  if (number(run.totals?.durationSec) === null) return null;
  const inherited = run.progressionResume?.inheritedLevels ?? [];
  const wait = (run.levels ?? []).filter(level => !inherited.includes(level.level ?? -1))
    .reduce((sum, level) => sum + (number(level.sessionTotals?.providerThrottle?.waitedMs) ?? 0), 0)
    + (providerWaitSummary(run)?.waitedMs ?? 0);
  return Math.max(0, run.totals!.durationSec! * 1000 - wait - (number(run.totals?.pausedDurationSec) ?? 0) * 1000
    - (number(run.totals?.gradingWaitSec) ?? 0) * 1000);
}

// A continued run and the prior runs it resumed, or null when a link is missing or cyclic.
function executionChain(run: unknown, runs: readonly unknown[]): Record<string, unknown>[] | null {
  const chain: Record<string, unknown>[] = [];
  for (let current: unknown = run; ;) {
    if (!isRecord(current) || chain.includes(current)) return null;
    chain.push(current);
    if (!current.progressionResume) return chain;
    const priorId = isRecord(current.progressionResume) ? current.progressionResume.priorRunId : null;
    current = runs.find(candidate => isRecord(candidate) && candidate.id === priorId);
  }
}

// Independent failed executions belong to campaign spend, not measured-run cost.
export function campaignMeasuredRunCost(run: unknown, runs: readonly unknown[]): CostEvidence {
  const chain = executionChain(run, runs);
  return chain ? sumCostEvidence(chain.map(item => runCostEvidence(item, 'execution')))
    : { status: 'unknown', costUsd: null };
}

// A continued attempt's time and tokens span the same chain as its cost; each
// execution counts only the levels it did not inherit.
export function campaignMeasuredRunWork(run: unknown, runs: readonly unknown[]): { durationMs: number | null; tokens: number | null } {
  const chain = executionChain(run, runs);
  if (!chain) return { durationMs: null, tokens: null };
  const durations = chain.map(item => campaignActiveDurationMs(item as Parameters<typeof campaignActiveDurationMs>[0]));
  const tokens = chain.flatMap(item => {
    const inherited: unknown[] = isRecord(item.progressionResume) && Array.isArray(item.progressionResume.inheritedLevels)
      ? item.progressionResume.inheritedLevels : [];
    return (Array.isArray(item.levels) ? item.levels : []).filter(level => isRecord(level) && !inherited.includes(level.level))
      .map(level => number(level.sessionTotals?.tokens));
  });
  // A level without a token record is missing evidence, not zero usage.
  return { durationMs: durations.includes(null) ? null : durations.reduce<number>((a, b) => a + b!, 0),
    tokens: tokens.includes(null) ? null : tokens.reduce<number>((a, b) => a + b!, 0) };
}

export function campaignRunMetrics(run: BenchmarkRun, planned: PlannedLevels): Record<string, number | null> {
  const cost = runCostEvidence(run);
  const levels = run.levels ?? [];
  const completeFirstBuild = levels.length > 0 && levels.every(level =>
    number(level.firstBuild?.score) !== null && number(level.firstBuild?.max) !== null);
  const firstMax = completeFirstBuild
    ? levels.reduce((total, level) => total + level.firstBuild!.max!, 0) : null;
  const correctionNeeded = completeFirstBuild
    ? levels.some(level => level.firstBuild!.score! < level.firstBuild!.max!) : null;
  const repairCost = executionUsage(run).repair;
  const correctionSpendUsd = correctionNeeded === true && repairCost.status === 'exact'
    ? repairCost.costUsd : null;
  const correctionSuccessRate = correctionNeeded !== true ? null
    : run.outcome?.kind === 'passed' ? 1
      : run.outcome?.kind === 'app_failure' ? 0 : null;
  const firstDeclaredMaxima: Array<number | null> = completeFirstBuild
    ? levels.map(level => declaredMax(level.firstBuild!.max, level.firstBuild!.outcome,
      level.selection)) : [];
  const finalMeasuredMaxima: Array<number | null> = levels.map(level => number(level.max));
  const finalDeclaredMaxima: Array<number | null> = levels.map(level => declaredMax(level.max, level.outcome,
    level.selection));
  // Dependency mode scores passed points over every selected point in the
  // graph, the same scale as the first build. The equal-weight questline
  // average is a secondary view, because questlines range from 9 to 59 points.
  const terminal = run.progressionStatus?.phase === 'terminal';
  const progressionScore = run.progressionStatus === undefined
    ? undefined
    : terminal ? number(run.progressionStatus?.score?.uniqueChecks?.percentage) : null;
  const questlineAverage = run.progressionStatus === undefined
    ? null
    : terminal ? number(run.progressionStatus?.score?.questlineAveragePercentage) : null;
  const progressionCoverage = run.progressionStatus === undefined
    ? undefined
    : terminal
      ? ratio(number(run.progressionStatus?.score?.uniqueChecks?.gradedPoints),
        number(run.progressionStatus?.score?.uniqueChecks?.availablePoints)) : null;
  // Time spent waiting for the provider to lift a rate limit is recorded per
  // session and is not the stack's or the agent's to answer for.
  const durationMs = campaignActiveDurationMs(run);
  return {
    checkCompletionRate: run.progressionStatus !== undefined && !terminal ? null
      : run.progressionStatus?.score?.completion?.rate
        ?? run.checkpoints?.findLast(checkpoint => checkpoint.accepted)?.completion.rate ?? null,
    firstBuildScoreRate: campaignFirstBuildRate(run, planned),
    finalScoreRate: progressionScore === undefined
      ? ratio(number(run.totals?.score), number(run.totals?.max) === null ? null
        : run.totals!.max! + campaignUnreachedPoints(run, planned))
      : ratio(progressionScore, 100),
    questlineAverageRate: ratio(questlineAverage, 100),
    firstBuildCoverageRate: firstDeclaredMaxima.length
      && firstDeclaredMaxima.every(Number.isFinite)
      ? ratio(firstMax, firstDeclaredMaxima.reduce<number>((total, value) => total + (value ?? 0), 0)) : null,
    finalCoverageRate: progressionCoverage === undefined
      ? finalMeasuredMaxima.length
        && finalMeasuredMaxima.every(Number.isFinite) && finalDeclaredMaxima.every(Number.isFinite)
        ? ratio(finalMeasuredMaxima.reduce<number>((total, value) => total + (value ?? 0), 0),
          finalDeclaredMaxima.reduce<number>((total, value) => total + (value ?? 0), 0)) : null
      : progressionCoverage,
    totalCostUsd: cost.status === 'exact' ? cost.costUsd : null,
    totalCostUpperBoundUsd: cost.status === 'upper-bound' ? cost.costUsd : null,
    totalTokens: number(run.totals?.tokens),
    totalDurationMs: durationMs,
    repairs: number(run.totals?.repairs),
    correctionSuccessRate,
    correctionCostUsd: correctionSuccessRate === 1 ? correctionSpendUsd : null,
    correctionSpendUsd,
  };
}

export function campaignRunFirstBuildObservations(
  run: BenchmarkRun,
): CampaignRunObservationSummary | null {
  const actualByLevel = new Map<number, RunLevel>((run.levels ?? [])
    .filter((level): level is RunLevel & { level: number } => Number.isInteger(level.level))
    .map(level => [level.level, level]));
  const plannedByLevel = new Map((run.condition?.requested?.levels ?? [])
    .map(level => [level.level, level]));
  const levelNumbers = [...new Set([...actualByLevel.keys(), ...plannedByLevel.keys()])]
    .sort((left, right) => left - right);
  const levels = levelNumbers.flatMap(levelNumber => {
    const level = actualByLevel.get(levelNumber);
    const planned = plannedByLevel.get(levelNumber);
    const selected = Array.isArray(level?.selection?.observedChecks)
      ? level.selection.observedChecks : planned?.selection?.observedChecks;
    if (!Array.isArray(selected) || selected.length === 0) return [];
    const observation = level?.firstBuild?.observations ?? null;
    const selectedPoints = selected.every(check => typeof check?.points === 'number'
      && Number.isFinite(check.points) && check.points >= 0)
      ? selected.reduce((total, check) => total + check.points!, 0) : null;
    return [{
      level: levelNumber,
      specifications: [...(level?.selection?.specifications?.observed
        ?? planned?.selection?.specifications?.observed ?? [])],
      selectedChecks: selected.length,
      reportedChecks: Array.isArray(observation?.reportedChecks)
        ? observation.reportedChecks.length : null,
      selectedPoints,
      observedPoints: number(observation?.observedPoints),
      passedPoints: number(observation?.passedPoints),
      passRate: ratio(number(observation?.passedPoints), number(observation?.observedPoints)),
      coverageRate: ratio(number(observation?.observedPoints), selectedPoints),
      scoreContribution: false as const,
      repairVisible: false as const,
      sourceSha256: observation?.sourceSha256 ?? null,
      artifact: observation?.artifact ?? null,
      outcome: observation?.outcome ?? null,
    }];
  });
  if (!levels.length) return null;
  const totalsComplete = levels.every(level => Number.isFinite(level.selectedPoints)
    && Number.isFinite(level.observedPoints) && Number.isFinite(level.passedPoints));
  const selectedPoints = levels.every(level => Number.isFinite(level.selectedPoints))
    ? levels.reduce((total, level) => total + level.selectedPoints!, 0) : null;
  const observedPoints = totalsComplete
    ? levels.reduce((total, level) => total + level.observedPoints!, 0) : null;
  const passedPoints = totalsComplete
    ? levels.reduce((total, level) => total + level.passedPoints!, 0) : null;
  return {
    selectedChecks: levels.reduce((total, level) => total + level.selectedChecks, 0),
    reportedChecks: levels.every(level => Number.isInteger(level.reportedChecks))
      ? levels.reduce((total, level) => total + level.reportedChecks!, 0) : null,
    selectedPoints,
    observedPoints,
    passedPoints,
    passRate: ratio(passedPoints, observedPoints),
    coverageRate: ratio(observedPoints, selectedPoints),
    scoreContribution: false,
    repairVisible: false,
    levels,
  };
}

export function campaignCohortKey(attempt: CampaignAttemptPlan): string {
  return canonicalDefinitionJson({ stack: attempt.stack, skills: attempt.skills,
    comparison: campaignComparisonKey(attempt) }).trim();
}

/** The condition includes the declared guidance for every stack, including its skills. */
export function campaignComparisonKey(attempt: CampaignAttemptPlan): string {
  return canonicalDefinitionJson({ agentAdapter: attempt.agentAdapter,
    ...(attempt.effort ? { effort: attempt.effort } : {}),
    model: attempt.model, ...(attempt.providerRoute ? { providerRoute: attempt.providerRoute } : {}),
    ...(attempt.maxOutputTokens ? { maxOutputTokens: attempt.maxOutputTokens } : {}),
    condition: attempt.condition?.contentSha256, mode: attempt.mode,
    guidance: attempt.guidance, levels: attempt.levels, pricing: attempt.pricing,
    featureCatalog: attempt.featureCatalog ?? null, dependencyPolicy: attempt.dependencyPolicy ?? null }).trim();
}

function reportMetricNames(policy: CampaignReport['policy']): string[] {
  return [...new Set([policy.primaryMetric, ...policy.secondaryMetrics,
    'firstBuildCoverageRate', 'finalCoverageRate', 'checkCompletionRate', 'totalCostUpperBoundUsd'])]
    .filter(metric => metric !== 'invalidAttemptRate');
}

function reportConditions(rows: CampaignReportAttempt[], policy: CampaignReport['policy']):
CampaignReportCondition[] {
  const groups = new Map<string, CampaignReportAttempt[]>();
  for (const row of rows) {
    const key = campaignCohortKey(row);
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key)!.push(row);
  }
  const metricNames = reportMetricNames(policy);
  return [...groups.entries()].map(([key, attempts]) => {
    const completed = attempts.filter(attempt => attempt.status === 'completed');
    const delivered = completed.filter(attempt => attempt.executions.at(-1)?.outcome === 'passed'
      && attempt.metrics?.finalScoreRate === 1).length;
    const executions = attempts.flatMap(attempt => attempt.executions);
    const invalidExecutions = executions.filter(execution => execution.status === 'invalid').length;
    const observedAttempts = completed.filter((attempt): attempt is CampaignReportAttempt & {
      firstBuildObservations: CampaignRunObservationSummary;
    } => attempt.firstBuildObservations !== null);
    const measuredObservedAttempts = observedAttempts.filter(attempt =>
      Number.isFinite(attempt.firstBuildObservations.passRate));
    return {
      key: sha256(key),
      stack: attempts[0]!.stack,
      agent: { adapter: attempts[0]!.agentAdapter, model: attempts[0]!.model,
        ...(attempts[0]!.providerRoute ? { providerRoute: attempts[0]!.providerRoute } : {}),
        ...(attempts[0]!.maxOutputTokens ? { maxOutputTokens: attempts[0]!.maxOutputTokens } : {}) },
      condition: {
        id: attempts[0]!.condition.id,
        contentSha256: attempts[0]!.condition.contentSha256,
        requested: attempts[0]!.condition.requested,
      },
      sample: { plannedAttempts: attempts.length, completedAttempts: completed.length,
        invalidAttempts: attempts.filter(attempt => attempt.status === 'invalid').length,
        pendingAttempts: attempts.filter(attempt => attempt.status === 'pending').length,
        executions: executions.length, invalidExecutions,
        invalidExecutionRate: executions.length
          ? Number((invalidExecutions / executions.length).toFixed(6)) : 0 },
      targetDelivery: { passedAttempts: delivered, assignedAttempts: attempts.length,
        rate: Number((delivered / attempts.length).toFixed(6)) },
      metrics: { ...Object.fromEntries(metricNames.map(metric => [metric,
        summarize(completed.map(attempt => attempt.metrics?.[metric]), policy.dispersion)])),
      invalidAttemptRate: { n: attempts.length,
        center: Number((attempts.filter(attempt => attempt.status === 'invalid').length
          / attempts.length).toFixed(6)), spread: null, min: null, max: null } },
      spend: executionSpend(executions),
      firstBuildObservations: observedAttempts.length ? {
        sample: { selectedAttempts: observedAttempts.length,
          measuredAttempts: measuredObservedAttempts.length },
        metrics: {
          passRate: summarize(observedAttempts.map(attempt =>
            attempt.firstBuildObservations.passRate), policy.dispersion),
          coverageRate: summarize(observedAttempts.map(attempt =>
            attempt.firstBuildObservations.coverageRate), policy.dispersion),
        },
      } : null,
    };
  }).sort((left, right) => left.key.localeCompare(right.key));
}

export function executionSpend(executions: Array<{ cost: CostEvidence; recorded?: CostEvidence; knownCostUsd?: number }>): CampaignSpend {
  const unknownExecutions = executions.filter(execution => execution.cost.status === 'unknown').length;
  const boundedExecutions = executions.filter(execution => execution.cost.status === 'upper-bound').length;
  const knownCostUsd = Number(executions.reduce((total, execution) =>
    total + (execution.cost.costUsd ?? execution.cost.lowerBoundUsd ?? execution.knownCostUsd
      ?? execution.recorded?.costUsd ?? execution.recorded?.lowerBoundUsd ?? 0), 0).toFixed(6));
  return { ...sumCostEvidence(executions.map(execution => execution.cost)), knownCostUsd,
    unknownExecutions, boundedExecutions };
}

function executionUsage(run: BenchmarkRun | null): ExecutionUsage {
  const unknown: CostEvidence = { status: 'unknown', costUsd: null };
  const levels = (run?.levels ?? []).filter(level => !run?.progressionResume?.inheritedLevels.includes(level.level!));
  const sessions = levels.flatMap(level => [...(level.buildSessions ?? []),
    ...(level.resumeSession ? [level.resumeSession] : []), ...(level.repairSessions ?? [])]);
  const usage = Object.fromEntries((['input', 'output', 'cacheWrite', 'cacheRead'] as const).map(key => {
    const values = sessions.map(session => isRecord(session.usage) ? number(session.usage[key]) : null);
    return [key, run && values.length > 0 && values.every(value => value !== null && value >= 0)
      ? values.reduce<number>((sum, value) => sum + value!, 0) : null];
  })) as Pick<ExecutionUsage, 'input' | 'output' | 'cacheWrite' | 'cacheRead'>;
  const category = (kind: 'build' | 'repair' | 'resume'): CostEvidence => {
    if (!run || !levels.length) return unknown;
    const grouped = levels.flatMap(level => kind === 'resume' ? level.resumeSession ? [level.resumeSession] : []
      : kind === 'build' ? level.buildSessions ?? [] : level.repairSessions ?? []);
    if (!grouped.length && levels.some(level => Number(level[`${kind}CostUsd`]) > 0)) return unknown;
    return sessionCostEvidence(grouped);
  };
  return { ...usage, pricing: run?.pricing ?? null, build: category('build'),
    repair: category('repair'), resume: category('resume') };
}

function reportSummary(rows: CampaignReportAttempt[], campaignStatus: string):
CampaignReport['summary'] {
  const executions = rows.flatMap(attempt => attempt.executions);
  const invalidAttempts = rows.filter(attempt => attempt.status === 'invalid').length;
  const invalidExecutions = executions.filter(execution => execution.status === 'invalid').length;
  return { campaignStatus, plannedAttempts: rows.length,
    completedAttempts: rows.filter(attempt => attempt.status === 'completed').length,
    invalidAttempts,
    invalidAttemptRate: rows.length ? Number((invalidAttempts / rows.length).toFixed(6)) : 0,
    pendingAttempts: rows.filter(attempt => attempt.status === 'pending').length,
    runningAttempts: rows.filter(attempt => attempt.status === 'running').length,
    executions: executions.length, invalidExecutions,
    spend: executionSpend(executions),
    invalidExecutionRate: executions.length
      ? Number((invalidExecutions / executions.length).toFixed(6)) : 0 };
}

function exactFields(value: unknown, fields: Set<string>, at: string): asserts value is Record<string, unknown> {
  if (!isRecord(value)) {
    throw new Error(`${at} must be an object`);
  }
  for (const key of Object.keys(value)) {
    if (!fields.has(key)) throw new Error(`${at}.${key} is unknown`);
  }
}

export function validateCampaignReport(input: unknown): CampaignReport {
  if (!isRecord(input)) {
    throw new Error('campaign report must be an object');
  }
  const fields = new Set(['reportSchemaVersion', 'campaign', 'scope', 'policy', 'attempts',
    'conditions', 'summary', 'limitations', 'contentSha256']);
  for (const key of Object.keys(input)) if (!fields.has(key)) throw new Error(`campaign report.${key} is unknown`);
  if (input.reportSchemaVersion !== CAMPAIGN_REPORT_SCHEMA_VERSION
    || !isRecord(input.campaign)
    || typeof input.campaign.sha256 !== 'string'
    || !/^[a-f0-9]{64}$/.test(input.campaign.sha256)
    || !Array.isArray(input.attempts) || !Array.isArray(input.conditions)
    || !Array.isArray(input.limitations) || !input.summary || typeof input.summary !== 'object') {
    throw new Error('campaign report structure is invalid');
  }
  const report = input as unknown as CampaignReport;
  exactFields(report.campaign, new Set(['id', 'version', 'state', 'sha256', 'title']),
    'campaign report.campaign');
  exactFields(report.scope, new Set(['track', 'levels', 'selection', 'bindings', 'grading', 'stacks',
    'agents', 'conditions', 'repetitions', 'repetitionsByStack', 'parallelism',
    'runtime', 'pricing']), 'campaign report.scope');
  exactFields(report.policy, new Set(['primaryMetric', 'secondaryMetrics', 'dispersion',
    'invalidAttempts', 'missingData', 'comparisonUnit', 'spendThresholdsUsd', 'completionTargets']), 'campaign report.policy');
  for (const field of ['spendThresholdsUsd', 'completionTargets'] as const) {
    const values = report.policy[field];
    if (values !== undefined && (!Array.isArray(values) || new Set(values).size !== values.length
      || values.some(value => !Number.isFinite(value) || value < 0 || (field === 'completionTargets' && value > 1)))) {
      throw new Error(`campaign report.policy.${field} is invalid`);
    }
  }
  exactFields(report.summary, new Set(['campaignStatus', 'plannedAttempts', 'completedAttempts',
    'invalidAttempts', 'invalidAttemptRate', 'pendingAttempts', 'runningAttempts', 'executions',
    'invalidExecutions', 'invalidExecutionRate', 'spend']), 'campaign report.summary');
  if (typeof report.campaign.id !== 'string' || !report.campaign.id
    || typeof report.campaign.title !== 'string' || !report.campaign.title
    || typeof report.scope.track !== 'string' || !report.scope.track
    || !Array.isArray(report.scope.levels) || !Array.isArray(report.scope.bindings)
    || report.scope.bindings.some(binding => !isRecord(binding))
    || !isRecord(report.scope.grading) || !Array.isArray(report.scope.grading.levels)
    || !Array.isArray(report.scope.stacks) || !Array.isArray(report.scope.agents)
    || !Array.isArray(report.scope.conditions)
    || !Number.isInteger(report.scope.repetitions) || report.scope.repetitions < 1
    || !report.scope.repetitionsByStack || typeof report.scope.repetitionsByStack !== 'object'
    || Array.isArray(report.scope.repetitionsByStack)
    || !Number.isInteger(report.scope.parallelism) || report.scope.parallelism < 1
    || report.scope.parallelism > RUN_INDEX_CAP + 1
    || !report.scope.runtime || typeof report.scope.runtime !== 'object'
    || !report.scope.pricing || typeof report.scope.pricing !== 'object') {
    throw new Error('campaign report exact scope is invalid');
  }
  exactFields(report.scope.grading, new Set(['status', 'levels']),
    'campaign report.scope.grading');
  if (report.scope.levels.some(level => !Number.isSafeInteger(level) || level < 1)
    || new Set(report.scope.levels).size !== report.scope.levels.length) {
    throw new Error('campaign report.scope.levels must contain unique positive integers');
  }
  const expectedStackIds = report.scope.stacks.map(stack => stack.id).sort();
  const boundLevels = report.scope.bindings.map(binding => binding.level);
  const gradingLevels = report.scope.grading.levels.map(level => level.level);
  if (canonicalDefinitionJson(boundLevels) !== canonicalDefinitionJson(report.scope.levels)
    || canonicalDefinitionJson(gradingLevels) !== canonicalDefinitionJson(report.scope.levels)) {
    throw new Error('campaign report scope levels do not match bindings and grading');
  }
  if (canonicalDefinitionJson(Object.keys(report.scope.repetitionsByStack).sort())
      !== canonicalDefinitionJson(expectedStackIds)
    || Object.values(report.scope.repetitionsByStack)
      .some(value => !Number.isInteger(value) || value < 1)) {
    throw new Error('campaign report stack repetitions are invalid');
  }
  for (const [index, row] of report.conditions.entries()) {
    const at = `campaign report.conditions[${index}]`;
    exactFields(row, new Set(['key', 'stack', 'agent', 'condition', 'sample', 'metrics', 'spend',
      'firstBuildObservations', 'targetDelivery']), at);
    exactFields(row.condition, new Set(['id', 'contentSha256', 'requested']),
      `${at}.condition`);
    if (typeof row.stack !== 'string' || !row.stack
      || !row.condition || typeof row.condition !== 'object' || Array.isArray(row.condition)
      || typeof row.condition.id !== 'string' || !row.condition.id
      || !/^[a-f0-9]{64}$/.test(row.condition.contentSha256)) {
      throw new Error(`${at}.condition is invalid`);
    }
    if (row.firstBuildObservations !== null) {
      exactFields(row.firstBuildObservations, new Set(['sample', 'metrics']),
        `${at}.firstBuildObservations`);
      exactFields(row.firstBuildObservations.sample,
        new Set(['selectedAttempts', 'measuredAttempts']), `${at}.firstBuildObservations.sample`);
      exactFields(row.firstBuildObservations.metrics, new Set(['passRate', 'coverageRate']),
        `${at}.firstBuildObservations.metrics`);
      if (!Number.isSafeInteger(row.firstBuildObservations.sample.selectedAttempts)
        || row.firstBuildObservations.sample.selectedAttempts < 1
        || !Number.isSafeInteger(row.firstBuildObservations.sample.measuredAttempts)
        || row.firstBuildObservations.sample.measuredAttempts < 0
        || row.firstBuildObservations.sample.measuredAttempts
          > row.firstBuildObservations.sample.selectedAttempts) {
        throw new Error(`${at}.firstBuildObservations.sample is invalid`);
      }
      for (const metric of ['passRate', 'coverageRate'] as const) {
        const summary = row.firstBuildObservations.metrics[metric];
        exactFields(summary, new Set(['n', 'center', 'spread', 'min', 'max']),
          `${at}.firstBuildObservations.metrics.${metric}`);
        if (!Number.isSafeInteger(summary.n) || summary.n < 0
          || (summary.center !== null && (!Number.isFinite(summary.center)
            || summary.center < 0 || summary.center > 1))) {
          throw new Error(`${at}.firstBuildObservations.metrics.${metric} is invalid`);
        }
      }
    }
  }
  if (!['qualified', 'pending'].includes(report.scope.grading.status)
    || !Array.isArray(report.scope.grading.levels)
    || report.scope.grading.levels.length !== report.scope.levels.length) {
    throw new Error('campaign report.scope.grading is invalid');
  }
  for (const [index, level] of report.scope.grading.levels.entries()) {
    const at = `campaign report.scope.grading.levels[${index}]`;
    exactFields(level, new Set(['level', 'status', 'reasons', 'evidenceSha256']), at);
    if (!Number.isSafeInteger(level.level)
      || !['qualified', 'pending'].includes(level.status)
      || !Array.isArray(level.reasons)
      || level.reasons.some(reason => typeof reason !== 'string' || !reason)
      || (level.evidenceSha256 !== null && !/^[a-f0-9]{64}$/.test(level.evidenceSha256))
      || (level.status === 'qualified' && level.reasons.length > 0)
      || (level.status === 'pending' && level.reasons.length === 0)) {
      throw new Error(`${at} is invalid`);
    }
  }
  const expectedGradingStatus = report.scope.grading.levels.some(level => level.status === 'pending')
    ? 'pending' : 'qualified';
  if (report.scope.grading.status !== expectedGradingStatus) {
    throw new Error('campaign report.scope.grading status does not match its levels');
  }
  for (const [index, attempt] of report.attempts.entries()) {
    if (!isRecord(attempt) || typeof attempt.id !== 'string' || !attempt.id
      || typeof attempt.status !== 'string' || !Array.isArray(attempt.executions)
      || (attempt.metrics !== null && !isRecord(attempt.metrics))) {
      throw new Error(`campaign report.attempts[${index}] is invalid`);
    }
    completionSchema.parse(attempt.completion);
    if (attempt.timeBudget) {
      const budget = attempt.timeBudget;
      for (const grant of budget.grants) timeGrantReceiptSchema.parse(grant);
      const accepted = budget.grants.filter(grant => grant.disposition === 'accepted');
      if (!Number.isSafeInteger(budget.originalMinutes) || budget.originalMinutes <= 0
        || !Number.isSafeInteger(budget.consumedMs) || budget.consumedMs < 0
        || budget.extensionCount !== accepted.length
        || budget.effectiveMinutes !== budget.originalMinutes
          + accepted.reduce((sum, grant) => sum + grant.request.minutes, 0)) {
        throw new Error(`campaign report.attempts[${index}].timeBudget is invalid`);
      }
    }
    for (const checkpoint of attempt.curve.checkpoints) checkpointSchema.parse(checkpoint);
    if (canonicalDefinitionJson(attempt.curve) !== canonicalDefinitionJson(completionCurve(
      attempt.curve.checkpoints, report.policy.spendThresholdsUsd ?? [],
      report.policy.completionTargets ?? []))) {
      throw new Error(`campaign report.attempts[${index}].curve does not match checkpoints`);
    }
    for (const group of attempt.groups) {
      completionSchema.parse(group.completion);
      costEvidenceSchema.parse(group.cost);
    }
    for (const [executionIndex, execution] of attempt.executions.entries()) {
      if (!isRecord(execution) || typeof execution.id !== 'string' || !execution.id
        || typeof execution.status !== 'string') {
        throw new Error(`campaign report.attempts[${index}].executions[${executionIndex}] is invalid`);
      }
      costEvidenceSchema.parse(execution.cost);
      if (execution.recorded !== undefined) costEvidenceSchema.parse(execution.recorded);
      if (execution.providerContinuation) {
        const assessment = execution.providerContinuation;
        if (assessment.eligible !== false || !['paid', 'zero-usage-candidate', 'unknown'].includes(assessment.work)
          || typeof assessment.reason !== 'string' || !assessment.reason) {
          throw new Error('Invalid historical provider continuation assessment');
        }
        costEvidenceSchema.parse(assessment.sessionCost);
        costEvidenceSchema.parse(assessment.runCost);
      }
      if (execution.providerWaits) {
        const waits = execution.providerWaits;
        if (![waits.waits, waits.waitedMs, waits.continued, waits.stopped, waits.waiting ?? 0]
          .every(value => Number.isSafeInteger(value) && value >= 0)
          || waits.waits !== waits.continued + waits.stopped + (waits.waiting ?? 0)
          || (waits.durationKind !== undefined && !['exact', 'lower-bound'].includes(waits.durationKind))) {
          throw new Error('Invalid provider wait summary');
        }
      }
      for (const kind of ['build', 'repair', 'resume'] as const) costEvidenceSchema.parse(execution.usage[kind]);
      for (const key of ['input', 'output', 'cacheWrite', 'cacheRead'] as const) {
        const value = execution.usage[key];
        if (value !== null && (!Number.isSafeInteger(value) || value < 0)) {
          throw new Error(`campaign report execution usage.${key} is invalid`);
        }
      }
    }
    if (canonicalDefinitionJson(attempt.spend) !== canonicalDefinitionJson(executionSpend(attempt.executions))) {
      throw new Error(`campaign report.attempts[${index}].spend does not match executions`);
    }
  }
  if (typeof report.summary.campaignStatus !== 'string'
    || canonicalDefinitionJson(report.summary)
      !== canonicalDefinitionJson(reportSummary(report.attempts, report.summary.campaignStatus))) {
    throw new Error('campaign report summary does not match its attempts');
  }
  if (canonicalDefinitionJson(report.conditions)
    !== canonicalDefinitionJson(reportConditions(report.attempts, report.policy))) {
    throw new Error('campaign report conditions do not match its attempts');
  }
  if (report.limitations.some(item => typeof item !== 'string' || !item)) {
    throw new Error('campaign report limitations are invalid');
  }
  const canonical = canonicalizeDefinition(report) as unknown as CampaignReport;
  const { contentSha256, ...body } = canonical;
  if (typeof contentSha256 !== 'string'
    || contentSha256 !== sha256(canonicalDefinitionJson(body))) {
    throw new Error('campaign report content identity is invalid');
  }
  return canonical;
}

// Dependency completion after each recorded grade, keyed by that grade bundle,
// so a curve point uses the headline's scoring as it stood at that moment.
export function progressionGradeCompletions(state: DependencyState): Map<string, CheckCompletion> {
  const completions = new Map<string, CheckCompletion>();
  let replay = progressionEngine.initialize(state.definition);
  for (const event of state.events) {
    if (event.type === 'repairs-granted') {
      replay = progressionEngine.grantRepairs(replay, event.grant);
      continue;
    }
    replay = progressionEngine.recordResult(replay, event.result);
    const evidence = event.result.evidence;
    const key = evidence && `${evidence.id}:${evidence.sha256}`;
    // A rollback records the restored accepted grade again; the first record is its own point.
    if (key && !completions.has(key)) completions.set(key, scoreDependencyState(replay as DependencyState).completion);
  }
  return completions;
}

export function buildCampaignReport(plan: CompiledCampaignPlan, state: CampaignState,
  readRun: (attempt: CampaignAttemptPlan, execution: CampaignExecution) => BenchmarkRun,
  readProviderWaits?: (attempt: CampaignAttemptPlan, execution: CampaignExecution) => ProviderWaitSummary | null,
  scoreCheckpoints?: (attempt: CampaignAttemptPlan, execution: CampaignExecution)
    => ((checkpoint: RunCheckpoint) => CheckCompletion | null) | null,
): CampaignReport {
  if (state.campaignSha256 !== plan.contentSha256) throw new Error('report state does not match campaign plan');
  const rows: CampaignReportAttempt[] = [];
  for (const attempt of state.attempts) {
    const runs = new Map<string, BenchmarkRun>();
    const executions = attempt.executions.map(execution => {
      let run: BenchmarkRun | null = null;
      try {
        run = readRun(attempt.plan, execution);
      } catch (error) {
        if (execution.status === 'completed') throw error;
      }
      if (execution.status === 'completed') {
        if (!run || run.outcome?.kind !== execution.outcome) {
          throw new Error(`completed execution ${execution.id} has missing or mismatched run evidence`);
        }
      }
      if (run) runs.set(execution.id, run);
      // Reinterpret incomplete measurement in old completed states without rewriting evidence.
      const incompleteMeasurement = run && ((run.progressionStatus !== undefined
        && run.progressionStatus.phase !== 'terminal') || (run.outcome?.inconclusive?.length ?? 0) > 0);
      const classified = execution.status === 'completed' && incompleteMeasurement
        ? classifyCampaignExecution({ exitCode: execution.exitCode, run }) : execution;
      const retainedCost = run && execution.status !== 'running' ? retainedRunCost(run) : null;
      return {
        id: execution.id, ordinal: execution.ordinal, status: classified.status,
        outcome: classified.outcome, reason: classified.reason, exitCode: execution.exitCode,
        ...(classified.status !== execution.status || classified.outcome !== execution.outcome
          ? { recordedStatus: execution.status, recordedOutcome: execution.outcome } : {}),
        startedAt: execution.startedAt, completedAt: execution.completedAt,
        admissionId: execution.admissionId,
        admissionEvidence: `admissions/${execution.admissionId}.json`,
        cost: retainedCost?.cost ?? runCostEvidence(run, 'execution'),
        ...(run ? { recorded: retainedCost?.recorded ?? recordedExecutionSpend(run) } : {}),
        usage: executionUsage(run),
        providerContinuation: ['running', 'pending'].includes(execution.status)
          ? null : assessStoppedProviderContinuation(run),
        providerWaits: readProviderWaits?.(attempt.plan, execution) ?? providerWaitSummary(run),
        evidence: run
          ? `${execution.output}/${ARTIFACT_FILE.run}` : CAMPAIGN_FILE.state,
        metrics: run ? campaignRunMetrics(run, attempt.plan.condition.requested.levels) : null,
        firstBuildObservations: run ? campaignRunFirstBuildObservations(run) : null,
      };
    });
    const latest = executions.at(-1);
    const latestRun = latest ? runs.get(latest.id) : undefined;
    const dependency = attempt.plan.mode?.id === 'dependency';
    // A rejected candidate changed no accepted outcome, so it keeps the progression
    // completion of the accepted point before it.
    let acceptedCompletion: CheckCompletion | null = null;
    const points = executions.flatMap((execution, index) => {
      const scored = dependency ? scoreCheckpoints?.(attempt.plan, attempt.executions[index]!) ?? null : null;
      return (runs.get(execution.id)?.checkpoints ?? []).map(checkpoint => {
        if (scored && checkpoint.accepted) acceptedCompletion = scored(checkpoint);
        return { execution, index, checkpoint, completion: scored ? acceptedCompletion : null };
      });
    });
    // One basis per curve: when any point cannot be replayed, every point stays raw.
    const rawPoints = points.some(point => !point.completion);
    const checkpoints = points.map(({ execution, index, checkpoint, completion }, at) => ({ ...checkpoint,
      completion: rawPoints ? checkpoint.completion : completion!,
      excluded: execution.status === 'invalid',
      evidence: { ...checkpoint.evidence, path: `${execution.evidence.slice(0, -ARTIFACT_FILE.run.length)}${checkpoint.evidence.path}` },
      cost: sumCostEvidence([checkpoint.executionCost, ...executions.slice(0, index).map(item => item.cost)]),
      sequence: at + 1 }));
    const selected = attempt.plan.condition.requested.levels.flatMap(level =>
      (level.selection.scoredChecks ?? []).map(check => ({ id: check.stableKey, points: check.points })));
    const accepted = latestRun?.checkpoints?.findLast(checkpoint => checkpoint.accepted);
    const outcomes = new Map<string, CheckStatus>((accepted?.checks ?? []).map(check => [check.id, check.status]));
    const completion = latestRun?.progressionStatus?.score?.completion ?? checkCompletion(selected, outcomes);
    const validCost = latestRun ? campaignMeasuredRunCost(latestRun, [...runs.values()]) : undefined;
    const work = latestRun ? campaignMeasuredRunWork(latestRun, [...runs.values()]) : undefined;
    const metrics = latest?.status === 'completed' ? { ...latest.metrics,
      totalDurationMs: work?.durationMs ?? null, totalTokens: work?.tokens ?? null,
      totalCostUsd: validCost?.status === 'exact' ? validCost.costUsd : null,
      totalCostUpperBoundUsd: validCost?.status === 'upper-bound' ? validCost.costUsd : null } : null;
    const groups = plan.featureCatalog?.definition.questlines.map(group => {
      let total = 0;
      let separable = checkpoints.length > 0;
      for (const [index, point] of checkpoints.entries()) {
        const before = index > 0 ? checkpoints[index - 1]!.cost : { status: 'exact' as const, costUsd: 0 };
        const owners = new Set(point.workNodeIds.map(id => plan.featureCatalog!.definition.nodes.find(node => node.id === id)?.questline));
        if (!owners.size || owners.has(undefined) || (owners.has(group.id) && (owners.size > 1 || before.status !== 'exact' || point.cost.status !== 'exact'))) {
          separable = false;
        } else if (owners.has(group.id)) total += point.cost.costUsd! - before.costUsd!;
      }
      return { id: group.id, title: group.title,
      completion: latestRun?.progressionStatus?.score?.questlines?.find(item => item.id === group.id)?.completion
        ?? checkCompletion(plan.featureCatalog!.definition.nodes.filter(node => group.nodes.includes(node.id))
          .flatMap(node => node.gradingChecks).filter(check => selected.some(item => item.id === check.id)), outcomes),
      cost: separable && total >= 0 ? { status: 'exact' as const, costUsd: Number(total.toFixed(6)) }
        : { status: 'unknown' as const, costUsd: null },
      costAttribution: separable ? 'measured-work' as const : 'not-separable' as const };
    }) ?? [];
    rows.push({ ...attempt.plan, status: attempt.status === 'completed' && latest?.status === 'invalid'
      ? 'invalid' : attempt.status, executions,
      ...(attempt.timeGrants?.length ? {
        timeBudget: campaignTimeBudget(plan, attempt, Date.parse(state.updatedAt)),
      } : {}),
      metrics, completion, groups, spend: executionSpend(executions),
      curve: completionCurve(checkpoints, plan.definition.analysis.spendThresholdsUsd ?? [],
        plan.definition.analysis.completionTargets ?? []),
      ...(dependency && checkpoints.length ? { curveBasis: rawPoints ? 'raw' as const : 'progression' as const } : {}),
      firstBuildObservations: latest?.status === 'completed'
        ? latest.firstBuildObservations : null });
  }
  const conditions = reportConditions(rows, plan.definition.analysis);
  const grading = campaignGradingQualification(plan);
  const body = canonicalizeDefinition({
    reportSchemaVersion: CAMPAIGN_REPORT_SCHEMA_VERSION,
    campaign: { id: plan.id, version: plan.version, state: plan.state,
      sha256: plan.contentSha256, title: plan.title },
    scope: { track: plan.definition.track, levels: plan.definition.levels,
      selection: plan.definition.selection, bindings: plan.bindings, grading, stacks: plan.stacks,
      conditions: plan.conditions,
      agents: plan.agents, repetitions: plan.definition.repetitions,
      repetitionsByStack: plan.summary.repetitionsByStack,
      parallelism: plan.summary.parallelism,
      runtime: plan.definition.runtime, pricing: plan.definition.pricing },
    policy: plan.definition.analysis,
    attempts: rows,
    conditions,
    summary: reportSummary(rows, state.status),
    limitations: [
      ...new Set(state.attempts.filter(attempt => attempt.extension).map(attempt => {
        const seed = attempt.extension!;
        return `Seeded continuation from ${seed.parent.campaignId} at L${seed.fromDepth}. Costs exclude the parent build. The source retains prior repairs; this is not a fresh first-build or uninterrupted-session result.`;
      })),
      ...(grading.status === 'pending'
        ? ['Grading qualification is pending. Treat these scores as provisional.'] : []),
      'Statistics describe only the exact scope and conditions recorded above.',
      'Score and cost distributions describe completed eligible attempts only. Target delivery counts recorded complete targets over every assigned attempt, including stops and exclusions. Pending attempts have not yet delivered; missing evidence is not an application failure.',
      'Score rates are passed points over all selected points; the questline average weighs every questline equally and is a secondary view.',
      'Check completion counts passed checks over the full selected scope, separately from weighted scores. Missing checkpoints cannot establish a cost/completion curve.',
      'Failed checks are observations, not a count of independent bugs. Findings describe symptoms; confirmed root causes require review of the retained evidence.',
      'UI visibility does not establish server authorization, and a missing stock number does not establish overselling. Use the direct-call and stored-state evidence for those claims.',
      'A spread is reported only from three or more completed attempts; below that, only the centre and the range.',
      'Usage in USD comes from retained receipts at the recorded API rates. Upper bounds remain marked; unknown spend is not zero. These are API-equivalent costs, not invoices.',
      'Spend that includes requests the broker could not price is unknown, shown with its priced part as a lower bound.',
      'knownCostUsd sums available exact amounts, upper bounds, and priced lower bounds. With bounded or unknown executions, it is not exact spend and must not be assumed to be a lower bound.',
      'Group costs are not allocated when one coding session covers several groups. No token spend is attributed by guessing.',
      'Comparison durations are active time: wall duration minus recorded provider waits and operator pauses. Raw execution timestamps remain available.',
      'First-build score sums first-build points across depths. Earlier repairs and feedback remain in later builds; this is not fully unaided performance.',
      'Measured-run cost includes the latest execution and explicit resume ancestry. Independent failed retries remain in all-execution spend.',
      'Results describe only the agents and model ids recorded per attempt. They do not generalize to other agents.',
      ...(plan.agents.some(agent => agent.adapter === 'reference-fixture')
        ? ['Reference-fixture attempts use hand-written apps and make no model calls. They do not measure model implementation ability or comparative token efficiency.'] : []),
      'Observed specifications are diagnostic, contribute zero score, and are never shown to repairs.',
      'Invalid executions are excluded from outcome metrics; their measured spend remains in total spend.',
      ...(rows.some(attempt => attempt.executions.some(execution => execution.providerWaits))
        ? ['Provider wait continued counts mean accepted operator requests, not completed model work.'] : []),
      ...(rows.some(attempt => attempt.timeBudget?.extensionCount)
        ? ['Time extensions are recorded per logical attempt. They do not alone invalidate efficacy results; extended attempts do not represent the original fixed-time limit.'] : []),
      'Outcome classifications come from recorded artifacts. Review notes do not change them. Do not publish affected comparisons after a grader defect is confirmed until corrected grading evidence is available.',
      'The report makes no causal claim beyond the declared campaign design.',
    ],
  }) as unknown as Omit<CampaignReport, 'contentSha256'>;
  return validateCampaignReport({ ...body, contentSha256: sha256(canonicalDefinitionJson(body)) });
}
