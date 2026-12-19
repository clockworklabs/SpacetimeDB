import { readAttemptTranscript } from './dashboard-transcript.js';
import { closeSync, existsSync, fstatSync, openSync, readSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import type { CampaignAttemptState } from '../src/campaigns/campaign-scheduler.js';
import type { GradeBundlePayload } from '../src/evidence/benchmark-run.js';
import { ARTIFACT_FILE, readArtifactPayload } from '../src/evidence/artifacts.js';
import { redactCredentials } from '../src/evidence/diagnostic-sanitizer.js';
import { CHECK_EVIDENCE_STATUSES, evidenceDisposition, type CheckEvidence }
  from '../src/evidence/check-evidence.js';
import { renderFinding } from '../src/actions/action-findings.js';
import { MAX_LOG_BYTES, contained, walkPublicExecutionArtifacts } from './dashboard-model.js';
import type { DashboardArtifact } from './dashboard-model.js';
import { errorMessage } from '../src/values.js';
import { GRADE_DIRECTORY, LOG_FILE, PROGRESSION_ATTEMPT, campaignDirectory, dashboardCampaignState }
  from './dashboard-campaign-files.js';

function attemptState(directory: string, attemptId: string): CampaignAttemptState {
  const { state } = dashboardCampaignState(directory);
  const attempt = state.attempts.find(item => item.plan.id === attemptId);
  if (!attempt) throw new Error('campaign attempt does not exist');
  return attempt;
}

export interface AttemptCheckGrade {
  id: string;
  level: number | null;
  round: number | null;
  score: { score: number; max: number } | null;
  error?: string;
}

export interface AttemptCheck {
  category?: 'feature' | 'production' | 'interface' | null;
  key: string;
  id: string;
  description: string;
  points: number;
  feature: string;
  // The catalog feature this check belongs to, when the plan has a catalog.
  node: string | null;
  outcome: string;
  regressed: boolean;
  history: string[];
  observations: Array<{ status: string; summary: string | null; expected: string | null; actual: string | null;
    context?: string } | null>;
}

export interface AttemptChecks {
  attemptId: string;
  stack: string;
  grades: AttemptCheckGrade[];
  checks: AttemptCheck[];
}

function checkOutcome(evidence: unknown): string {
  const status = evidence !== null && typeof evidence === 'object' && 'status' in evidence
    ? (evidence as { status?: unknown }).status : null;
  if (status === 'passed') return 'pass';
  if (status === 'failed') return 'fail';
  return 'not-run';
}

function checkObservation(value: unknown): AttemptCheck['observations'][number] {
  if (!value || typeof value !== 'object') return null;
  const evidence = value as Partial<CheckEvidence>;
  if (!evidence.status || !CHECK_EVIDENCE_STATUSES.includes(evidence.status)) return null;
  const status = evidenceDisposition(evidence.status).label;
  if (evidence.sensitivity?.length) return { status, summary: 'Sensitive evidence omitted.', expected: null, actual: null };
  const text = (item: unknown): string | null => {
    if (item == null) return null;
    const result = redactCredentials(typeof item === 'string' ? item : JSON.stringify(item, null, 2));
    return result.length <= 12_000 ? result : `${result.slice(0, 12_000)}\n[Truncated. Full evidence is in Files.]`;
  };
  const last = evidence.actions?.at(-1)?.evidence as {
    status?: string; action?: { id?: string }; sensitivity?: string[];
  } | undefined;
  const failedStep = last?.status && last.status !== 'passed' && !last.sensitivity?.length ? last.action?.id : null;
  const interfaceFailure = evidence.status === 'failed' && evidence.finding
    && ['interface-missing', 'interface-invalid', 'stock-interface-missing'].includes(evidence.finding.kind);
  const context = [
    interfaceFailure ? 'Interface failure; remaining steps were not reached. This does not prove the intended guarantee failed.'
      : evidence.status === 'blocked' ? 'A prerequisite failed; the target check was not reached.' : null,
    failedStep ? `Stopped at ${failedStep}.` : null,
    evidence.finding ? renderFinding(evidence.finding) : null,
  ].filter(Boolean).join(' ');
  return { status, summary: text(evidence.summary), expected: text(evidence.expected), actual: text(evidence.observation),
    ...(context ? { context: text(context)! } : {}) };
}

export function gradeDirectories(executionDirectory: string): AttemptCheckGrade[] {
  if (!existsSync(executionDirectory)) return [];
  const progression = join(executionDirectory, 'progression');
  if (existsSync(progression)) {
    return readdirSync(progression, { withFileTypes: true })
      .filter(entry => entry.isDirectory() && PROGRESSION_ATTEMPT.test(entry.name))
      .map(entry => ({ id: `progression/${entry.name}`,
        level: null, round: Number(PROGRESSION_ATTEMPT.exec(entry.name)?.[1] ?? 0), score: null }))
      .sort((left, right) => (left.round ?? 0) - (right.round ?? 0));
  }
  return readdirSync(executionDirectory, { withFileTypes: true })
    .filter(entry => entry.isDirectory() && GRADE_DIRECTORY.test(entry.name))
    .map(entry => {
      const match = GRADE_DIRECTORY.exec(entry.name);
      const level = match?.[1] ?? match?.[2] ?? null;
      return { id: entry.name, level: level === null ? null : Number(level),
        round: match?.[3] === undefined ? 0 : Number(match[3]), score: null };
    })
    // The final `grading` directory has no level and comes after every level's grades.
    .sort((left, right) => (left.level ?? Infinity) - (right.level ?? Infinity)
      || (left.round ?? 0) - (right.round ?? 0));
}

// Per-check outcome and the history of every grade that reported it: the
// question "did this ever pass" has no other answer in the evidence.
export function attemptChecks(resultsRoot: string, key: string, attemptId: string): AttemptChecks {
  const directory = campaignDirectory(resultsRoot, key);
  const attempt = attemptState(directory, attemptId);
  const execution = attempt.executions.at(-1) ?? null;
  if (!execution) return { attemptId, stack: attempt.plan.stack, grades: [], checks: [] };
  const executionDirectory = contained(directory, execution.output, 'campaign execution');
  const grades = gradeDirectories(executionDirectory);
  const { plan } = dashboardCampaignState(directory);
  const metadata = new Map(plan.featureCatalog?.definition.nodes.flatMap(node =>
    node.gradingChecks.map(check => [check.id, { category: check.category, node: node.id }] as const)) ?? []);
  const checks = new Map<string, AttemptCheck>();
  grades.forEach((grade, index) => {
    const path = join(executionDirectory, grade.id, ARTIFACT_FILE.gradeBundle);
    if (!existsSync(path)) {
      grade.error = 'grade bundle is missing';
      return;
    }
    let payload;
    try {
      payload = readArtifactPayload<GradeBundlePayload>(path, { expectedKind: 'grade_bundle' });
    } catch (error) {
      grade.error = redactCredentials(errorMessage(error));
      return;
    }
    grade.score = payload.totals?.score == null || payload.totals.max == null
      ? null : { score: payload.totals.score, max: payload.totals.max };
    for (const suite of Object.values(payload.suites ?? {})) {
      for (const feature of suite.features ?? []) {
        for (const criterion of feature.criteria ?? []) {
          const stableKey = criterion.stableKey ?? `${feature.name ?? ''}.${criterion.id ?? ''}`;
          const entry = checks.get(stableKey) ?? { key: stableKey, id: criterion.id ?? stableKey,
            description: criterionDescription(criterion), points: criterion.points ?? 0,
            category: metadata.get(stableKey)?.category ?? null,
            feature: feature.name ?? '', node: metadata.get(stableKey)?.node ?? null, outcome: 'not-run', regressed: false,
            history: grades.map(() => 'not-run'), observations: grades.map(() => null) };
          entry.history[index] = checkOutcome(criterion.evidence);
          entry.observations[index] = checkObservation(criterion.evidence);
          checks.set(stableKey, entry);
        }
      }
    }
  });
  for (const check of checks.values()) {
    const conclusive = check.history.filter(outcome => outcome !== 'not-run');
    check.outcome = conclusive.at(-1) ?? 'not-run';
    check.regressed = conclusive.some((outcome, index) =>
      outcome === 'fail' && conclusive.slice(0, index).includes('pass'));
  }
  return { attemptId, stack: attempt.plan.stack, grades, checks: [...checks.values()] };
}

// The grade bundle names the criterion text `desc`.
function criterionDescription(criterion: object): string {
  const record = criterion as { desc?: unknown; description?: unknown };
  if (typeof record.desc === 'string') return record.desc;
  return typeof record.description === 'string' ? record.description : '';
}

export interface AttemptPackage {
  attemptId: string;
  stack: string;
  executions: Array<{
    executionId: string;
    ordinal: number;
    status: string;
    artifacts: DashboardArtifact[];
    visuals: DashboardArtifact[];
    truncated: boolean;
  }>;
}

export function attemptPackage(resultsRoot: string, key: string,
  attemptId: string): AttemptPackage {
  const directory = campaignDirectory(resultsRoot, key);
  const attempt = attemptState(directory, attemptId);
  return {
    attemptId,
    stack: attempt.plan.stack,
    executions: attempt.executions.map(execution => {
      const scanned = walkPublicExecutionArtifacts(directory,
        contained(directory, execution.output, 'campaign execution'));
      return { executionId: execution.id, ordinal: execution.ordinal, status: execution.status,
        artifacts: scanned.artifacts,
        visuals: scanned.artifacts.filter(artifact => artifact.kind === 'visual'),
        truncated: scanned.truncated };
    }),
  };
}

export interface AttemptLogSlice {
  attemptId: string;
  from: number;
  offset: number;
  size: number;
  text: string;
}

// Bytes after an offset, so a following view pays for growth rather than for
// the whole log on every poll.
export function attemptLogSlice(resultsRoot: string, key: string, attemptId: string,
  fromOffset = 0): AttemptLogSlice {
  const directory = campaignDirectory(resultsRoot, key);
  const attempt = attemptState(directory, attemptId);
  const execution = attempt.executions.at(-1) ?? null;
  const path = execution
    ? join(contained(directory, execution.output, 'campaign execution'), LOG_FILE) : null;
  if (!path || !existsSync(path)) {
    return { attemptId, from: fromOffset, offset: 0, size: 0, text: '' };
  }
  const descriptor = openSync(path, 'r');
  try {
    const size = fstatSync(descriptor).size;
    // A rotated or truncated log invalidates the caller's offset.
    const start = Math.min(Math.max(0, fromOffset), size);
    const length = Math.min(size - start, MAX_LOG_BYTES);
    const buffer = Buffer.alloc(length);
    if (length) readSync(descriptor, buffer, 0, length, start);
    return { attemptId, from: fromOffset, offset: start + length, size,
      text: redactCredentials(buffer.toString('utf8')) };
  } finally {
    closeSync(descriptor);
  }
}

export function attemptTranscript(resultsRoot: string, key: string, attemptId: string,
  session: string, before?: number) {
  const directory = campaignDirectory(resultsRoot, key);
  const attempt = attemptState(directory, attemptId);
  return readAttemptTranscript(attempt.executions.map((execution, index) => ({
    directory: contained(directory, execution.output, 'campaign execution'),
    label: `Execution ${index + 1}`,
  })), attempt.plan.agentAdapter, session, before);
}
