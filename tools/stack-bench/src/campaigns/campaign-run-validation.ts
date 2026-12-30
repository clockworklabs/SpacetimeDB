import { existsSync, readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';

import { canonicalDefinitionJson } from '../composition/definition-plan.js';
import { AGENT_ADAPTER_REGISTRY } from '../agents/agent-adapters.js';
import type { ToolPolicy } from '../agents/tool-policy.js';
import { ARTIFACT_FILE, readArtifact, readArtifactPayload } from '../evidence/artifacts.js';
import { checkpointChecks, checkpointSchema } from '../evidence/run-checkpoints.js';
import { checkCompletion } from '../evidence/check-completion.js';
import type { RunCheckpoint } from '../evidence/run-checkpoints.js';
import type { GradeBundlePayload } from '../evidence/benchmark-run.js';
import { durableCostLedger } from '../evidence/cost-proof.js';
import { aggregateRunOutcome, classifyBundle } from '../evidence/outcomes.js';
import type { OutcomeBundle, RunOutcome as EvidenceRunOutcome } from '../evidence/outcomes.js';
import type { BenchmarkRunRecord, GradeBundleSelection, RunLevelRecord }
  from '../evidence/benchmark-run.js';
import { sha256 } from '../evidence/provenance.js';
import { matchRecordedSourceIdentity } from '../runtime/source-snapshot.js';
import { dependencyLevelRepairRecords } from '../progression/dependency-mode.js';
import { liveProgressionStatus } from '../progression/live-progression.js';
import { DEPENDENCY_MODE_POLICY } from '../progression/dependency-definition.js';
import { compileProgressionInput, dependencyRuntimeDefinition }
  from '../progression/progression-definition.js';
import { readProgressionState } from '../progression/progression-state.js';
import { campaignProgressionOwner } from './campaign-compiler.js';
import type { CompiledCampaignPlan } from './campaign-compiler.js';
import type { CampaignExtensionSeed } from './campaign-scheduler.js';
import { validateDepthPauseEvidence } from './campaign-depth-pause.js';
import { GRADING_WAIT_RECEIPT_FILE, recordedGradingWaitMs } from '../runtime/backend-lease.js';

type UnknownRecord = Record<string, unknown>;
const integer = (value: unknown): value is number =>
  typeof value === 'number' && Number.isInteger(value);
const safeInteger = (value: unknown): value is number =>
  typeof value === 'number' && Number.isSafeInteger(value);
const finite = (value: unknown): value is number =>
  typeof value === 'number' && Number.isFinite(value);
const record = (value: unknown): value is UnknownRecord =>
  value !== null && typeof value === 'object' && !Array.isArray(value);

export interface RunOutcome extends Partial<EvidenceRunOutcome>, UnknownRecord {
  provider?: { providerStatus?: number | null };
}

interface RunRegression { score?: number; max?: number }
interface RunSelection extends Partial<GradeBundleSelection>, UnknownRecord {}

function validDependencyScore(level: RunLevel): boolean {
  return safeInteger(level.score) && safeInteger(level.max)
    && level.max >= 0 && level.score >= 0 && level.score <= level.max
    && (level.max > 0 || (safeInteger(level.regression?.score)
      && safeInteger(level.regression?.max) && level.regression.max > 0
      && level.regression.score >= 0 && level.regression.score <= level.regression.max));
}

interface RunLevel extends Omit<Partial<RunLevelRecord>,
'selection' | 'outcome' | 'firstBuild' | 'regression' | 'repair'>, UnknownRecord {
  level: number;
  score?: number;
  max?: number;
  graded?: boolean;
  repairs?: number;
  contractPass?: boolean;
  selection?: RunSelection;
  outcome?: RunOutcome;
  repair?: { status?: string; limit?: number; used?: number; stopReason?: string;
    nodeRepairs?: Array<{ nodeId?: string; used?: number; exhaustionReason?: string | null }> };
  regression?: RunRegression | null;
  firstBuild?: {
    score?: number;
    max?: number;
    outcome?: RunOutcome;
    source?: { sha256?: string };
  };
}

export interface BenchmarkRun extends Partial<Pick<BenchmarkRunRecord,
'parentAttemptId' | 'mode' | 'track' | 'backend' | 'model' | 'pricing' | 'guidance'
| 'condition' | 'selectionRequest' | 'featureCatalog' | 'dependencyPolicy' | 'gradingWaitMs'
>>, UnknownRecord {
  id?: string | null;
  progressionResume?: { inheritedLevels?: readonly number[] };
  artifactEnvelope?: {
    attempt?: { parentId?: string };
    identities?: {
      agentAdapter?: { sha256?: string };
      engine?: { sha256?: string };
      experiment?: { id?: string; version?: string; sha256?: string; state?: string };
      stackAdapter?: { id?: string; version?: string };
    };
  };
  mode?: unknown;
  track?: string;
  backend?: string;
  model?: string;
  pricing?: unknown;
  guidance?: string;
  condition?: unknown;
  selectionRequest?: unknown;
  featureCatalog?: unknown;
  dependencyPolicy?: unknown;
  progressionOwner?: unknown;
  progressionStatus?: unknown;
  progressionSeed?: unknown;
  skills?: unknown;
  levels?: RunLevel[];
  outcome?: RunOutcome;
  validation?: { ladder?: {
    policy?: string;
    requestedLevels?: unknown;
    completedLevels?: unknown;
    stoppedAfterLevel?: unknown;
    blockedLevels?: unknown;
  } };
  runtime?: { buildImage?: string | null };
  totals?: { score?: number; max?: number; costUsd?: number | null; costComplete?: boolean;
    pausedDurationSec?: number; gradingWaitSec?: number };
  backendLease?: { runId?: string; backend?: string; state?: string;
    ownership?: { markerSha256?: string } };
  contaminated?: boolean;
  contamination?: { verdict?: string };
}

interface GradeBundle extends UnknownRecord {
  source?: { sha256?: string };
  selection?: { sha256?: string };
  totals?: { score?: number; max?: number; regression?: RunRegression | null };
}

interface ValidationCondition {
  contentSha256: string;
  requested?: CompiledCampaignPlan['conditions'][number]['requested'];
}

interface CampaignValidationAttempt {
  id: string;
  stack: string;
  model: string;
  providerRoute?: string;
  maxOutputTokens?: number;
  tools?: ToolPolicy;
  guidance: string;
  levels: number[];
  agentAdapter: string;
  skills: unknown;
  pricing?: unknown;
  mode: { id?: string; [key: string]: unknown };
  condition: ValidationCondition;
  featureCatalog?: CompiledCampaignPlan['attempts'][number]['featureCatalog'];
  dependencyPolicy?: CompiledCampaignPlan['attempts'][number]['dependencyPolicy'];
}

interface CampaignValidationPlan {
  id: string;
  version: string;
  state: string;
  contentSha256: string;
  definition: {
    track: string;
    selection: unknown;
    runtime: { buildImage: string | null };
    budgets: { maxCostUsdPerAttempt: number | null };
  };
  identities: { engine: { sha256: string | null } };
  agents: Array<{ adapter: string; model: string; providerRoute?: string; maxOutputTokens?: number; costLimit: string;
    identity: { sha256: string | null } }>;
  stacks: Array<{ id: string; version: string | null }>;
  conditions: ValidationCondition[];
  featureCatalog: CompiledCampaignPlan['featureCatalog'];
  dependencyPolicy: CompiledCampaignPlan['dependencyPolicy'];
}

export function expectedDependencyRunOutcomeKind(
  levels: Array<{ level?: number; outcome?: { kind?: string } }>,
  terminalOutcome: { kind?: string } | null | undefined): string | null {
  const expected = aggregateRunOutcome(levels.map((level, index) => ({
    level: level.level ?? index + 1,
    ...(typeof level.outcome?.kind === 'string' ? { outcome: { kind: level.outcome.kind } } : {}),
  })), terminalOutcome).kind;
  if (!terminalOutcome && expected === 'passed') return null;
  return expected;
}

type Mismatch = (condition: unknown, field: string) => void;

function validateDependencyRepairSummary(
  state: ReturnType<typeof readProgressionState>['state'],
  level: RunLevel,
  mismatch: Mismatch,
): void {
  const at = `levels.L${level.level}.repair`;
  const repairAttempts = state.attempts.filter(attempt =>
    attempt.level === level.level && attempt.repair);
  const repair = level.repair;
  mismatch(!repair, at);
  if (!repair) return;

  const used = repairAttempts.length;
  const priorRepairs = level.priorRepairs ?? 0;
  mismatch(repair.used !== used, `${at}.used`);
  mismatch(!integer(level.repairs) || level.repairs < 0
    || !integer(priorRepairs) || priorRepairs < 0
    || priorRepairs + level.repairs !== used,
  `levels.L${level.level}.repairs`);
  if (level.cumulativeRepairs !== undefined) {
    mismatch(level.cumulativeRepairs !== used, `levels.L${level.level}.cumulativeRepairs`);
  }
  mismatch(canonicalDefinitionJson(repair.nodeRepairs)
    !== canonicalDefinitionJson(dependencyLevelRepairRecords(state, level.level)),
  `${at}.nodeRepairs`);
}

function validatePackageEvidence(run: BenchmarkRun, resultDir: string | null,
  finalGradedLevel: RunLevel | null, mismatch: Mismatch): void {
  if (resultDir === null || !finalGradedLevel
    || !['passed', 'app_failure'].includes(run.outcome?.kind ?? '')) return;
  if (!resultDir) {
    mismatch(true, 'packageEvidence');
    return;
  }
  let sourcePath: string | null = join(resolve(resultDir), 'source');
  let grading = null;
  if (!existsSync(sourcePath)) {
    sourcePath = null;
    mismatch(true, 'packageEvidence.source');
  }
  try {
    const bundlePath = join(resolve(resultDir), 'grading', ARTIFACT_FILE.gradeBundle);
    if (!existsSync(bundlePath)) throw new Error('missing grading bundle');
    grading = readArtifactPayload(bundlePath, { expectedKind: 'grade_bundle' }) as GradeBundle;
  } catch {
    mismatch(true, 'packageEvidence.grading');
  }
  if (!sourcePath || !grading) return;
  let source;
  try {
    source = matchRecordedSourceIdentity(sourcePath, { sha256: String(grading.source?.sha256 ?? '') });
  } catch {
    mismatch(true, 'packageEvidence.source');
    return;
  }
  mismatch(grading.source?.sha256 !== source.sha256,
    'packageEvidence.grading.sourceSha256');
  mismatch(grading.selection?.sha256 !== finalGradedLevel.selection?.sha256,
    'packageEvidence.grading.selectionSha256');
  mismatch(grading.totals?.score !== finalGradedLevel.score
    || grading.totals?.max !== finalGradedLevel.max, 'packageEvidence.grading.score');
  mismatch(canonicalDefinitionJson(grading.totals?.regression ?? null)
    !== canonicalDefinitionJson(finalGradedLevel.regression ?? null), 'packageEvidence.grading.regression');
  const gradingOutcome = classifyBundle(grading as OutcomeBundle);
  mismatch(gradingOutcome.kind !== finalGradedLevel.outcome?.kind
    || canonicalDefinitionJson(gradingOutcome.appFailures)
      !== canonicalDefinitionJson(finalGradedLevel.outcome?.appFailures ?? [])
    || canonicalDefinitionJson(gradingOutcome.inconclusive)
      !== canonicalDefinitionJson(finalGradedLevel.outcome?.inconclusive ?? [])
    || canonicalDefinitionJson(gradingOutcome.harnessFailures)
      !== canonicalDefinitionJson(finalGradedLevel.outcome?.harnessFailures ?? []),
  'packageEvidence.grading.outcome');
}

function validateDependencyEvidence(plan: CampaignValidationPlan,
  attempt: CampaignValidationAttempt, run: BenchmarkRun, resultDir: string | null,
  expectedLevels: number[], interruptedPrefix: boolean, mismatch: Mismatch): void {
  if (typeof resultDir !== 'string' || !resultDir) {
    mismatch(true, 'progressionState');
    return;
  }
  try {
    const owner = campaignProgressionOwner(plan, attempt, { workspace: true });
    const featureCatalog = plan.featureCatalog!;
    const dependencyPolicy = plan.dependencyPolicy!;
    const progression = compileProgressionInput(dependencyRuntimeDefinition(
      featureCatalog, dependencyPolicy));
    const stored = readProgressionState(join(resolve(resultDir), ARTIFACT_FILE.progressionState), {
      progression,
      featureCatalogIdentity: featureCatalog.identity,
      dependencyPolicyIdentity: dependencyPolicy.identity,
      owner,
    });
    const storedStatus = liveProgressionStatus(stored.state);
    mismatch(canonicalDefinitionJson(run.progressionStatus)
      !== canonicalDefinitionJson(storedStatus), 'progressionStatus');
    const ladder = run.validation?.ladder;
    mismatch(canonicalDefinitionJson(ladder?.requestedLevels)
      !== canonicalDefinitionJson(expectedLevels), 'validation.ladder.requestedLevels');
    const conclusiveLevels = [...new Set(stored.state.attempts
      .filter(item => item.outcome === 'conclusive').map(item => item.level))];
    mismatch(canonicalDefinitionJson(ladder?.completedLevels)
      !== canonicalDefinitionJson(conclusiveLevels), 'validation.ladder.completedLevels');
    for (const level of run.levels ?? []) {
      const matching = [...stored.state.attempts].reverse().find(item =>
        item.level === level.level && item.selectionSha256 === level.selection?.sha256);
      mismatch(!matching, `levels.L${level.level}.progressionAttempt`);
      if (!matching) continue;
      const validScore = validDependencyScore(level);
      mismatch(matching.outcome === 'conclusive' && !validScore, `levels.L${level.level}.score`);
      mismatch(matching.outcome === 'inconclusive' && level.graded !== false,
        `levels.L${level.level}.graded`);
      const codingInterruption = matching.outcome === 'inconclusive'
        && ['coding-session', 'cost-cap'].includes(level.outcome?.phase ?? '');
      mismatch(codingInterruption && matching.category !== level.outcome?.kind,
        `levels.L${level.level}.progressionAttempt.category`);
      mismatch(codingInterruption && matching.reason !== level.outcome?.reason,
        `levels.L${level.level}.progressionAttempt.reason`);
      if (matching.outcome === 'conclusive' || level.repair !== undefined
        || stored.state.attempts.some(item => item.level === level.level && item.repair)) {
        validateDependencyRepairSummary(stored.state, level, mismatch);
      }
    }
    if (stored.state.phase === 'terminal') {
      const points = storedStatus.score.uniqueChecks;
      mismatch(run.totals?.score !== points.passedPoints
        || run.totals?.max !== points.availablePoints, 'totals.score');
      const expectedOutcome = expectedDependencyRunOutcomeKind(
        run.levels ?? [], stored.state.terminalOutcome);
      mismatch(expectedOutcome === null || run.outcome?.kind !== expectedOutcome, 'outcome.kind');
    } else if (!interruptedPrefix) {
      const seed = record(run.progressionSeed) ? run.progressionSeed : null;
      const stoppedLevel = run.levels?.at(-1);
      const stoppedDuringRecheck = seed !== null && safeInteger(seed.fromDepth)
        && Array.isArray(seed.validatedDepths)
        && seed.validatedDepths.length < seed.fromDepth
        && stoppedLevel !== undefined && stoppedLevel.level <= seed.fromDepth
        && stoppedLevel.outcome?.kind === 'app_failure';
      mismatch(!stoppedDuringRecheck
        && stored.state.attempts.at(-1)?.outcome !== 'inconclusive', 'progressionState.phase');
    }
  } catch {
    mismatch(true, 'progressionState');
  }
}

export function validateCampaignRun(plan: CampaignValidationPlan, attempt: CampaignValidationAttempt,
  input: unknown, {
  buildImage = null, resultDir = null, progressionSeed = null,
}: { buildImage?: string | null; resultDir?: string | null;
  progressionSeed?: CampaignExtensionSeed | null } = {}): BenchmarkRun {
  if (!record(input)) throw new Error('campaign run must be an object');
  const run = input as BenchmarkRun;
  const pauseDepth = attempt.mode.pauseAfterDepth;
  if (run.pausedDurationMs !== undefined) {
    if (!safeInteger(pauseDepth) || !safeInteger(run.pausedDurationMs)
      || run.pausedDurationMs < 0 || !resultDir) {
      throw new Error('run paused time requires a planned boundary and evidence directory');
    }
    validateDepthPauseEvidence(resultDir, { campaignSha256: plan.contentSha256,
      attemptId: attempt.id, depth: pauseDepth, durationMs: run.pausedDurationMs });
    if (run.totals?.pausedDurationSec !== run.pausedDurationMs / 1000) {
      throw new Error('run paused duration total does not match its receipt');
    }
  } else if (safeInteger(pauseDepth) && run.levels?.some(level => level.level > pauseDepth)
    && !run.progressionResume?.inheritedLevels?.includes(pauseDepth)) {
    // A continuation that inherited the pause depth was released with its cohort.
    throw new Error('run advanced beyond its planned boundary without pause evidence');
  }
  if (run.gradingWaitMs !== undefined) {
    if (!safeInteger(run.gradingWaitMs) || run.gradingWaitMs <= 0 || !resultDir) {
      throw new Error('run grading wait requires a positive duration and evidence directory');
    }
    // A run killed after waiting may record less than its receipt, never more.
    if (run.gradingWaitMs > recordedGradingWaitMs(join(resultDir, GRADING_WAIT_RECEIPT_FILE))) throw new Error('run grading wait exceeds its receipt');
    if (run.totals?.gradingWaitSec !== run.gradingWaitMs / 1000) {
      throw new Error('run grading wait total does not match its record');
    }
  }
  const agent = plan.agents.find(item => item.adapter === attempt.agentAdapter
    && item.model === attempt.model && item.providerRoute === attempt.providerRoute
    && item.maxOutputTokens === attempt.maxOutputTokens);
  const condition = plan.conditions.find(item =>
    item.contentSha256 === attempt.condition?.contentSha256);
  const expectedLevels = [...attempt.levels].sort((a, b) => a - b);
  const actualLevels = (run.levels ?? []).map(level => level.level).sort((a, b) => a - b);
  const exactLevels = canonicalDefinitionJson(actualLevels) === canonicalDefinitionJson(expectedLevels);
  const allAtOnceLevels = attempt.mode?.workSelection === 'all-at-once'
    && actualLevels.length === 1 && actualLevels[0] === expectedLevels.at(-1);
  const interruptedPrefix = actualLevels.length < expectedLevels.length
    && actualLevels.every((level, index) => level === expectedLevels[index])
    && ['provider_failure', 'harness_failure', 'ungraded'].includes(run.outcome?.kind ?? '');
  const dependencyPrefix = actualLevels.length > 0
    && actualLevels.length <= expectedLevels.length
    && actualLevels.every((level, index) => level === expectedLevels[index])
    && run.validation?.ladder?.policy === DEPENDENCY_MODE_POLICY;
  const mismatches: string[] = [];
  const mismatch = (condition: unknown, field: string): void => {
    if (condition) mismatches.push(field);
  };
  const progressionStatus = run.progressionStatus && typeof run.progressionStatus === 'object'
    && !Array.isArray(run.progressionStatus) ? run.progressionStatus as UnknownRecord : null;
  const progressionLevel = integer(progressionStatus?.level)
    ? progressionStatus.level : null;
  const gradedLevels = (run.levels ?? []).filter(validDependencyScore);
  const finalGradedLevel = progressionLevel === null
    ? gradedLevels.at(-1) ?? null
    : gradedLevels.find(level => level.level === progressionLevel) ?? null;
  validatePackageEvidence(run, resultDir, finalGradedLevel, mismatch);
  mismatch(run.artifactEnvelope?.attempt?.parentId !== attempt.id, 'attempt.parentId');
  mismatch(canonicalDefinitionJson(run.mode ?? null)
    !== canonicalDefinitionJson(attempt.mode), 'mode');
  mismatch(run.track !== plan.definition.track, 'track');
  mismatch(run.backend !== attempt.stack, 'backend');
  mismatch(run.model !== attempt.model, 'model');
  mismatch(run.providerRoute !== attempt.providerRoute, 'providerRoute');
  mismatch(run.maxOutputTokens !== attempt.maxOutputTokens, 'maxOutputTokens');
  // A coding agent records the tool policy it ran with, which must be the plan's.
  const setup = record(run.setup) ? run.setup : null;
  const recordedTools = setup?.tools;
  mismatch((recordedTools !== undefined || (setup && AGENT_ADAPTER_REGISTRY.get(attempt.agentAdapter)?.provider))
    && canonicalDefinitionJson(recordedTools ?? null) !== canonicalDefinitionJson(attempt.tools ?? null), 'tools');
  mismatch(canonicalDefinitionJson(run.pricing ?? null)
    !== canonicalDefinitionJson(attempt.pricing ?? null), 'pricing');
  mismatch(run.guidance !== attempt.guidance, 'guidance');
  mismatch(!condition || canonicalDefinitionJson(run.condition)
    !== canonicalDefinitionJson(attempt.condition), 'condition');
  mismatch(canonicalDefinitionJson(run.selectionRequest)
    !== canonicalDefinitionJson(plan.definition.selection), 'selectionRequest');
  mismatch(canonicalDefinitionJson(run.featureCatalog ?? null)
    !== canonicalDefinitionJson(attempt.featureCatalog ?? null), 'featureCatalog');
  mismatch(canonicalDefinitionJson(run.dependencyPolicy ?? null)
    !== canonicalDefinitionJson(attempt.dependencyPolicy ?? null), 'dependencyPolicy');
  const expectedProgressionOwner = attempt.dependencyPolicy
    ? campaignProgressionOwner(plan, attempt) : null;
  mismatch(canonicalDefinitionJson(run.progressionOwner ?? null)
    !== canonicalDefinitionJson(expectedProgressionOwner), 'progressionOwner');
  mismatch(canonicalDefinitionJson(run.skills) !== canonicalDefinitionJson(attempt.skills), 'skills');
  const actualSeed = record(run.progressionSeed) ? run.progressionSeed : null;
  const expectedSeed = progressionSeed === null ? null
    : Object.fromEntries(Object.entries(progressionSeed).filter(([field]) => field !== 'source'));
  const validatedDepths = actualSeed?.validatedDepths;
  mismatch(canonicalDefinitionJson(actualSeed === null ? null
    : Object.fromEntries(Object.entries(actualSeed).filter(([field]) => field !== 'validatedDepths')))
    !== canonicalDefinitionJson(expectedSeed), 'progressionSeed');
  if (progressionSeed !== null) {
    const passedRechecks = (run.levels ?? []).filter(level => level.level <= progressionSeed.fromDepth
      && level.graded === true && level.outcome?.kind === 'passed').map(level => level.level);
    mismatch(canonicalDefinitionJson(validatedDepths)
      !== canonicalDefinitionJson(passedRechecks), 'progressionSeed.validatedDepths');
  }
  mismatch(!exactLevels && !allAtOnceLevels && !interruptedPrefix && !dependencyPrefix, 'levels');
  mismatch(run.artifactEnvelope?.identities?.agentAdapter?.sha256 !== agent?.identity.sha256,
    'identities.agentAdapter.sha256');
  mismatch(run.artifactEnvelope?.identities?.engine?.sha256 !== plan.identities.engine.sha256,
    'identities.engine.sha256');
  mismatch(run.artifactEnvelope?.identities?.experiment?.id !== plan.id
    || run.artifactEnvelope?.identities?.experiment?.version !== plan.version
    || run.artifactEnvelope?.identities?.experiment?.sha256 !== plan.contentSha256
    || run.artifactEnvelope?.identities?.experiment?.state !== plan.state,
  'identities.experiment');
  mismatch(run.artifactEnvelope?.identities?.stackAdapter?.id !== attempt.stack,
    'identities.stackAdapter.id');
  mismatch(run.artifactEnvelope?.identities?.stackAdapter?.version
    !== plan.stacks.find(item => item.id === attempt.stack)?.version,
    'identities.stackAdapter.version');
  mismatch(plan.definition.runtime.buildImage !== null
    && run.runtime?.buildImage !== plan.definition.runtime.buildImage, 'runtime.buildImage');
  mismatch(plan.definition.runtime.buildImage === null && buildImage !== null
    && run.runtime?.buildImage !== buildImage, 'runtime.buildImage');
  validateDependencyEvidence(plan, attempt, run, resultDir, expectedLevels,
    interruptedPrefix, mismatch);
  if (plan.definition.budgets.maxCostUsdPerAttempt !== null) {
    const cost = run.totals?.costUsd;
    const missingAllowed = interruptedPrefix && actualLevels.length === 0 && cost == null;
    mismatch(!missingAllowed && (!finite(cost)
      || cost > plan.definition.budgets.maxCostUsdPerAttempt), 'totals.costUsd');
  }
  if (agent?.costLimit === 'native') {
    const agentFailed = ['provider_failure', 'harness_failure'].includes(run.outcome?.kind ?? '');
    mismatch(!agentFailed && run.totals?.costComplete !== true, 'totals.costComplete');
    if (!agentFailed) {
      try { mismatch(!durableCostLedger(run as Parameters<typeof durableCostLedger>[0], 'execution').complete, 'costEvidence'); }
      catch { mismatch(true, 'costEvidence'); }
    }
  }
  let priorChecks: RunCheckpoint['checks'] = [];
  const checkpointScope = (condition?.requested?.levels ?? []).flatMap(level =>
    (level.selection.scoredChecks ?? []).map(check => ({ id: check.stableKey, points: check.points })));
  if (Array.isArray(run.checkpoints)) for (const [index, value] of run.checkpoints.entries()) {
    const parsed = checkpointSchema.safeParse(value);
    mismatch(!parsed.success, `checkpoints[${index}]`);
    if (!parsed.success) continue;
    const checkpoint = parsed.data;
    mismatch(checkpoint.sequence !== index + 1, `checkpoints[${index}].sequence`);
    const checkMap = new Map(checkpoint.checks.map(check => [check.id, check.status]));
    mismatch(canonicalDefinitionJson(checkpoint.completion) !== canonicalDefinitionJson(checkCompletion(checkpointScope, checkMap)),
      `checkpoints[${index}].completion`);
    if (resultDir) {
      try {
        const artifact = readArtifact(join(resultDir, checkpoint.evidence.path), { expectedKind: 'grade_bundle' });
        mismatch(sha256(readFileSync(join(resultDir, checkpoint.evidence.path))) !== checkpoint.evidence.sha256,
          `checkpoints[${index}].evidence.sha256`);
        const bundle = artifact.payload as GradeBundlePayload;
        const initial = index === 0 && run.progressionResume ? checkpoint.checks : priorChecks;
        mismatch(canonicalDefinitionJson(checkpoint.checks) !== canonicalDefinitionJson(checkpointChecks(checkpointScope, initial, bundle)),
          `checkpoints[${index}].checks`);
        mismatch(bundle.source?.sha256 !== checkpoint.sourceSha256
          || bundle.selection?.sha256 !== checkpoint.selectionSha256, `checkpoints[${index}].identity`);
      } catch { mismatch(true, `checkpoints[${index}].evidence`); }
    }
    if (checkpoint.accepted) priorChecks = checkpoint.checks;
  }
  if (mismatches.length) {
    throw new Error(`${ARTIFACT_FILE.run} does not match its planned campaign attempt: ${mismatches.join(', ')}`);
  }
  return run;
}
