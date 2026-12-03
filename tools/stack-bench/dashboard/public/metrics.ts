import type { CampaignRunLevelResult, CampaignRunResult, DependencyProgress }
  from '../../src/campaigns/campaign-inspection.js';
import type { CostEvidence } from '../../src/evidence/cost-proof.js';
import type { CheckCompletion } from '../../src/evidence/check-completion.js';

// The dashboard's vocabulary in one place: First builds, Score, Repairs, Regressions,
// Stalling and Excluded are defined here and nowhere else, so the server-rendered
// sheet and the browser read the same numbers from the same evidence.

const EXCLUDED_OUTCOMES = new Set(['harness_failure', 'inconclusive', 'ungraded', 'contaminated']);
const SILENCE_MINUTES = 10;

export interface MetricExecution {
  outcome: string | null;
  reason: string | null;
}

export interface MetricAttempt {
  id: string;
  stack: string;
  status: string;
  repetition?: number;
  logUpdatedAt?: string | null;
  activityUpdatedAt?: string | null;
  paused?: boolean;
  execution: MetricExecution | null;
  result: CampaignRunResult | null;
  dependency: DependencyProgress | null;
  spend?: CostEvidence;
  measuredCost?: CostEvidence;
  measuredDurationSec?: number | null;
  completion?: CheckCompletion | null;
  comparisonKey?: string;
}

export interface AttemptMetrics {
  first: number | null;
  final: number;
  repairs: number;
  spend: number | null;
  duration: number | null;
  scope: string;
  abortedFirst: number;
  raw: {
    first: { score: number; max: number } | null;
    final: { score: number; max: number } | null;
  };
}

// An ungraded first build has no score; it is not a zero.
export function attemptMetrics(attempt: MetricAttempt): AttemptMetrics | null {
  const run = attempt.result;
  if (!run || run.unreadable) return null;
  const dependency = attempt.dependency;
  if (dependency) {
    const score = dependency.score;
    const unique = score?.uniqueChecks;
    if (score?.status !== 'final' || unique?.percentage == null) return null;
    const available = unique.availablePoints ?? 0;
    return {
      first: run.firstBuildRate ?? null,
      // Final completion counts each selected graph point once. First builds
      // instead sum the cumulative scored scope at each depth.
      final: unique.percentage / 100,
      repairs: dependency.history?.repairAttempts ?? 0,
      spend: attempt.measuredCost?.status === 'exact' ? attempt.measuredCost.costUsd : null,
      duration: attempt.measuredDurationSec ?? null,
      scope: `${attempt.comparisonKey ?? ''}:dependency:${dependency.nodes.length}:${available}`,
      abortedFirst: 0,
      raw: { first: null, final: unique.passedPoints == null
        ? null : { score: unique.passedPoints, max: available } },
    };
  }
  type FinalLevel = CampaignRunLevelResult & { finalScore: { score: number; max: number } };
  type ScoredLevel = FinalLevel & { firstScore: { score: number; max: number } };
  const levels = (run.levels ?? [])
    .filter((level): level is FinalLevel => level.finalScore !== null);
  if (!levels.length) return null;
  const sum = <Level extends CampaignRunLevelResult>(list: readonly Level[],
    pick: (level: Level) => number): number => list.reduce((total, item) => total + pick(item), 0);
  const scored = levels.filter((level): level is ScoredLevel =>
    level.firstScore !== null && level.firstAbort === null);
  const abortedFirst = levels.filter(level => level.firstAbort).length;
  const firstMax = sum(scored, level => level.firstScore.max);
  const finalMax = sum(levels, level => level.finalScore.max);
  return {
    first: run.firstBuildRate ?? null,
    final: sum(levels, level => level.finalScore.score) / finalMax,
    repairs: sum(levels, level => level.used ?? 0),
    spend: attempt.measuredCost?.status === 'exact' ? attempt.measuredCost.costUsd : null,
    duration: attempt.measuredDurationSec ?? null,
    scope: `${attempt.comparisonKey ?? ''}:levels`,
    abortedFirst,
    // Do not show a partial first-build sum when the complete rate is unknown.
    raw: { first: run.firstBuildRate != null && firstMax ? { score: sum(scored, l => l.firstScore.score), max: firstMax } : null,
      final: { score: sum(levels, l => l.finalScore.score), max: finalMax } },
  };
}

// The plan's own exclusion list decides, as it does when results are published.
export function attemptExcluded(attempt: MetricAttempt,
  excludedOutcomes: ReadonlySet<string> = EXCLUDED_OUTCOMES): string | null {
  const outcome = attempt.execution?.outcome ?? attempt.result?.outcome;
  if (attempt.status === 'invalid') return attempt.execution?.reason ?? outcome ?? 'excluded';
  if (attempt.result?.unreadable && attempt.status !== 'running') return `Result validation failed: ${attempt.result.unreadable}`;
  // 'ungraded' on an attempt still running means "not yet", not "thrown out".
  if (outcome && excludedOutcomes.has(outcome) && attempt.status === 'completed') return outcome;
  return null;
}

// The leaderboard's score, as stackbench.org computes it: the features passed
// over the features selected, across a model's finished valid runs on a stack.
export interface BoardRun {
  features: { passed: number; total: number };
  costUsd: number | null;
}

export interface BoardCell {
  runs: number;
  score: number;
  costUsd: number | null;
}

export function boardCell(runs: readonly BoardRun[]): BoardCell | null {
  if (!runs.length || new Set(runs.map(run => run.features.total)).size > 1) return null;
  const passed = runs.reduce((sum, run) => sum + run.features.passed, 0);
  const costs = runs.map(run => run.costUsd);
  return { runs: runs.length, score: passed / (runs.length * runs[0]!.features.total),
    costUsd: costs.every(cost => cost !== null)
      ? costs.reduce((sum, cost) => sum + cost!, 0) / costs.length : null };
}

// One model's cell on one stack: rows are the batch's models, in plan order.
export function boardCellFor(attempts: ReadonlyArray<{ row: number; board: BoardRun | null }>,
  row: number): BoardCell | null {
  return boardCell(attempts.flatMap(attempt => attempt.row === row && attempt.board ? [attempt.board] : []));
}

// Average and cost cover the stacks a model has results on, weighted by runs.
export function boardRow(cells: ReadonlyArray<BoardCell | null>): { average: number | null; costUsd: number | null } {
  const present = cells.filter((cell): cell is BoardCell => cell !== null);
  const runs = present.reduce((sum, cell) => sum + cell.runs, 0);
  if (!runs) return { average: null, costUsd: null };
  return { average: present.reduce((sum, cell) => sum + cell.score * cell.runs, 0) / runs,
    costUsd: present.every(cell => cell.costUsd !== null)
      ? present.reduce((sum, cell) => sum + cell.costUsd! * cell.runs, 0) / runs : null };
}

export function outputSilentMinutes(attempt: Pick<MetricAttempt,
  'status' | 'paused' | 'activityUpdatedAt'>, now = Date.now()): number {
  if (attempt.status !== 'running' || attempt.paused || !attempt.activityUpdatedAt) return 0;
  const updated = Date.parse(attempt.activityUpdatedAt);
  return Number.isFinite(updated) ? Math.max(0, Math.floor((now - updated) / 60000)) : 0;
}

// Flag observed agent inactivity, never infer it from controller output or scores.
export function attemptStalling(attempt: Pick<MetricAttempt, 'status' | 'paused' | 'activityUpdatedAt'>,
  now = Date.now()): boolean {
  return outputSilentMinutes(attempt, now) >= SILENCE_MINUTES;
}
