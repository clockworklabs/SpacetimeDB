import assert from 'node:assert/strict';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync,
  writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import test from 'node:test';

import { STACK_BENCH_ROOT } from '../src/package-root.js';
import { readCampaignTimeBudget, requestCampaignTimeGrant } from '../src/campaigns/campaign-time-grant.js';
import { campaignProgressionOwner, compileCampaignFile } from '../src/campaigns/campaign-compiler.js';
import type { CampaignAttemptPlan, CompiledCampaignPlan }
  from '../src/campaigns/campaign-compiler.js';
import { emptyArtifactIdentities, readArtifact,
  writeArtifact, writeRunJson } from '../src/evidence/artifacts.js';
import { borrowCampaignReservation, delegateCampaignReservation, runCampaignAdmission }
  from '../src/campaigns/campaign-admission.js';
import { backendResourceLockKeys, createBackendLease, readBackendLease, writeBackendLease }
  from '../src/runtime/backend-lease.js';
import { loadTrack, portsFor } from '../src/composition/tracks.js';
import { campaignStateSummary } from '../commands/campaign-cli.js';
import { campaignChildPath } from '../src/campaigns/campaign-path.js';
import { attemptArgv, campaignRetryAuthority,
  executeCampaign, reconcileCampaign,
  processFailureDetail, publicRecoveryProvesCleanup, remainingAttemptCostBudget } from '../src/campaigns/campaign-runner.js';
import { expectedDependencyRunOutcomeKind, validateCampaignRun }
  from '../src/campaigns/campaign-run-validation.js';
import { createCheckEvidence } from '../src/evidence/check-evidence.js';
import { compileProgressionInput, dependencyRuntimeDefinition }
  from '../src/progression/progression-definition.js';
import { progressionEngine } from '../src/progression/progression-engine.js';
import { liveProgressionStatus } from '../src/progression/live-progression.js';
import { writeProgressionState } from '../src/progression/progression-state.js';
import { claimNextAttempt, initializeCampaignDirectory, readCampaignState,
  writeCampaignState } from '../src/campaigns/campaign-scheduler.js';
import type { CampaignState } from '../src/campaigns/campaign-scheduler.js';
import { completedRun } from './fixtures/dashboard-fixture.js';

type UnknownRecord = Record<string, unknown>;

test('campaign paths reject escapes and existing symbolic-link segments', () => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-campaign-path-'));
  const outside = mkdtempSync(join(tmpdir(), 'stack-bench-campaign-path-outside-'));
  try {
    assert.equal(campaignChildPath(root, join('attempts', 'one'), 'attempt output'),
      join(root, 'attempts', 'one'));
    assert.throws(() => campaignChildPath(root, '..', 'attempt output'),
      /not a child of the campaign directory/);
    symlinkSync(outside, join(root, 'linked'), 'junction');
    assert.throws(() => campaignChildPath(root, join('linked', 'one'), 'attempt output'),
      /contains a symbolic link/);
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(outside, { recursive: true, force: true });
  }
});
type CampaignExecute = NonNullable<NonNullable<Parameters<typeof executeCampaign>[2]>['execute']>;
type ExecuteCall = {
  command: Parameters<CampaignExecute>[0];
  argv: Parameters<CampaignExecute>[1];
  options: Parameters<CampaignExecute>[2];
};
type AdmissionOptions = NonNullable<Parameters<typeof runCampaignAdmission>[2]>;
type PreflightRequest = Parameters<NonNullable<AdmissionOptions['preflight']>>[0];
interface MutableOutcome extends UnknownRecord {
  kind: string;
  phase?: string;
  reason?: string | null;
  appFailures?: string[];
  inconclusive?: unknown[];
  harnessFailures?: unknown[];
}
interface MutableLevel extends UnknownRecord {
  level: number;
  score?: number | null;
  max?: number | null;
  graded?: boolean;
  error?: string;
  buildSessions?: Array<UnknownRecord & { costReceipts?: unknown[] }>;
  outcome?: MutableOutcome;
}
interface MutableRun extends UnknownRecord {
  artifactEnvelope: { attempt: { parentId: string }; identities: UnknownRecord };
  levels: MutableLevel[];
  outcome: MutableOutcome;
  totals?: { costUsd?: number; costComplete?: boolean };
}

const example = join(STACK_BENCH_ROOT, 'tests', 'fixtures', 'campaign.deterministic.json');
const dependencyModelFree = resolve(STACK_BENCH_ROOT, 'tests', 'fixtures',
  'dependency-model-free-campaign.json');
const compiledExample = compileCampaignFile(example);
const compiledDependencyModelFree = compileCampaignFile(dependencyModelFree);
const examplePlan = (): CompiledCampaignPlan => structuredClone(compiledExample);
const dependencyExamplePlan = (): CompiledCampaignPlan =>
  structuredClone(compiledDependencyModelFree);

const experimentIdentity = (plan: CompiledCampaignPlan) => ({ id: plan.id, version: plan.version,
  sha256: plan.contentSha256, state: plan.state });

// A run that stopped before its first grade, with the progression state it leaves behind.
function interruptedRun(output: string, plan: CompiledCampaignPlan, attempt: CampaignAttemptPlan,
  record = (state: ReturnType<typeof progressionEngine.initialize>) => state) {
  const progression = compileProgressionInput(dependencyRuntimeDefinition(
    plan.featureCatalog!, plan.dependencyPolicy!));
  const state = record(progressionEngine.initialize(progression.definition));
  writeProgressionState(join(output, 'progression-state.json'), {
    progression, featureCatalogIdentity: plan.featureCatalog!.identity,
    dependencyPolicyIdentity: plan.dependencyPolicy!.identity,
    owner: campaignProgressionOwner(plan, attempt, { workspace: true }), state,
  });
  return { mode: attempt.mode, track: plan.definition.track, backend: attempt.stack,
    model: attempt.model, pricing: attempt.pricing, guidance: attempt.guidance,
    condition: attempt.condition, selectionRequest: plan.definition.selection,
    featureCatalog: attempt.featureCatalog, dependencyPolicy: attempt.dependencyPolicy,
    progressionOwner: campaignProgressionOwner(plan, attempt),
    progressionStatus: liveProgressionStatus(state), skills: attempt.skills,
    runtime: { buildImage: 'test-build-image' },
    validation: { ladder: { policy: 'dependency-graph', requestedLevels: attempt.levels,
      completedLevels: [], stoppedAfterLevel: null, blockedLevels: [] } },
    levels: [] as MutableLevel[] };
}

function runEnvelope(plan: CompiledCampaignPlan, attempt: CampaignAttemptPlan): MutableRun['artifactEnvelope'] {
  const agent = plan.agents.find(item => item.adapter === attempt.agentAdapter)!;
  const stack = plan.stacks.find(item => item.id === attempt.stack)!;
  return { attempt: { parentId: attempt.id },
    identities: emptyArtifactIdentities({ engine: plan.identities.engine,
      experiment: experimentIdentity(plan), agentAdapter: agent.identity, stackAdapter: stack }) };
}

test('campaign failures prefer the last explicit error over stack and exit noise', () => {
  assert.equal(processFailureDetail({ error: new Error('invalid planned process pause'),
    stdoutTail: 'removed the leased run container x' }), 'invalid planned process pause');
  assert.equal(processFailureDetail({ stdoutTail: 'wiped app\ninterrupted by SIGTERM' }), '');
  const stderrTail = [
    'Error: Command failed: node agent.mjs --large-private-request',
    '[reference-agent] starting',
    'Error: reference source contains an unsupported generated link',
    '    at prepareReferenceSource (reference-agent.js:102:3)',
    '[reference-agent] beforeExit code=1',
    '[reference-agent] exit code=1',
  ].join('\n');
  assert.equal(processFailureDetail({ stderrTail }),
    'Error: reference source contains an unsupported generated link');
  assert.equal(processFailureDetail({ stdoutTail: 'ABORTED: contract lint produced no report\nremoved build container\nsummary saved' }),
    'ABORTED: contract lint produced no report');
});

test('dependency completion does not hide a whole-app failure', () => {
  assert.equal(expectedDependencyRunOutcomeKind([
    { outcome: { kind: 'passed' } },
    { outcome: { kind: 'app_failure' } },
    { outcome: { kind: 'passed' } },
  ], { kind: 'passed' }), 'app_failure');
  assert.equal(expectedDependencyRunOutcomeKind([
    { outcome: { kind: 'passed' } },
  ], { kind: 'passed' }), 'passed');
  assert.equal(expectedDependencyRunOutcomeKind([
    { outcome: { kind: 'passed' } },
  ], { kind: 'partial' }), 'app_failure');
});

test('attempt argv is derived completely from the compiled campaign plan', () => {
  const plan = examplePlan();
  assert.throws(() => attemptArgv(plan, { ...plan.attempts[0], condition: {
    ...plan.attempts[0].condition, guidance: { ...plan.attempts[0].condition.guidance,
      documents: {} },
  } }, '/campaign/attempt', 0, '/campaign/plan.json'), /has no guidance document/);
  assert.throws(() => attemptArgv(plan, { ...plan.attempts[0], pricing: {
    ...plan.attempts[0].pricing,
    rates: { ...plan.attempts[0].pricing.rates, input: 1 },
  } }, '/campaign/attempt', 0, '/campaign/plan.json'), /pricing does not match/);
  assert.throws(() => attemptArgv(plan, plan.attempts[0], '/campaign/attempt'), /requires a run slot/);
  const admitted = attemptArgv(plan, plan.attempts[0], '/campaign/attempt', 0,
    '/campaign/plan.json', null, 'admission-1');
  assert.equal(admitted[admitted.indexOf('--campaign-admission-id') + 1], 'admission-1');
  const capped = structuredClone(plan);
  capped.definition.budgets.maxCostUsdPerAttempt = 10;
  const resumed = attemptArgv(capped, capped.attempts[0], '/campaign/attempt', 0,
    '/campaign/plan.json', null, 'admission-1', 6.5);
  assert.equal(resumed[resumed.indexOf('--max-budget-usd') + 1], '6.5');
  assert.throws(() => attemptArgv(capped, capped.attempts[0], '/campaign/attempt', 0,
    '/campaign/plan.json', null, 'admission-1', 10.5), /invalid remaining cost budget/);

  const dependencyPlan = dependencyExamplePlan();
  const attempt = dependencyPlan.attempts[0];
  const resumedArgv = attemptArgv(dependencyPlan, attempt, '/campaign/dependency-2', 0,
    '/campaign/plan.json', '/campaign/dependency-1');
  assert.equal(resumedArgv[resumedArgv.indexOf('--progression-resume-from') + 1],
    resolve('/campaign/dependency-1'));
  const extension = { fromDepth: 1, source: `.private/extensions/${attempt.id}/source`,
    sourceSha256: 'a'.repeat(64), sourceFiles: 4,
    parent: { campaignId: 'parent', campaignSha256: 'b'.repeat(64),
      attemptId: 'parent-attempt', executionId: 'execution-1', runId: 'run-1',
      runSha256: 'c'.repeat(64) } };
  const extendedArgv = attemptArgv(dependencyPlan, attempt, '/campaign/dependency-3', 0,
    '/campaign/plan.json', null, null, undefined, extension);
  assert.equal(extendedArgv[extendedArgv.indexOf('--seed-through') + 1], '1');
  assert.equal(extendedArgv[extendedArgv.indexOf('--seed-from') + 1],
    resolve('/campaign/.private/extensions', attempt.id, 'source'));
  assert.throws(() => attemptArgv(dependencyPlan, attempt, '/campaign/dependency', 0),
    /requires its compiled campaign plan path/);
  assert.throws(() => attemptArgv(dependencyPlan, { ...attempt,
    mode: { id: 'other' },
  }, '/campaign/dependency', 0, '/campaign/plan.json'),
  /mode and dependency policy do not match/);
});

test('campaign retry budget subtracts every prior execution cost', () => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-campaign-cost-'));
  try {
    const output = join(root, 'attempts', 'one', 'execution-1');
    mkdirSync(output, { recursive: true });
    const receipt = { complete: true, reconciled: true, error: null, exact: true, costUsd: 3.25 };
    writeArtifact(join(output, 'run.json'), { kind: 'benchmark_run', id: 'prior-run',
      payload: { totals: { costUsd: 3.25, costComplete: true },
        levels: [{ level: 1, buildSessions: [{ costUsd: 3.25, costComplete: true,
          costReceipts: [{ invocation: 1, receipt }] }] }] } });
    const campaign = { definition: { budgets: { maxCostUsdPerAttempt: 10 } } };
    const claim = { attempt: { id: 'one' }, priorOutputs: ['attempts/one/execution-1'] };
    assert.equal(remainingAttemptCostBudget(campaign, claim, root), 6.75);
    // A priced part is only a lower bound, so no remaining budget is promised.
    writeArtifact(join(output, 'run.json'), { kind: 'benchmark_run', id: 'prior-run',
      payload: { totals: { costUsd: 3.25, costComplete: true },
        levels: [{ level: 1, buildSessions: [{ costUsd: 3.25, costComplete: true,
          costReceipts: [{ invocation: 1, receipt: { ...receipt, exact: false, estimatedRequests: 0,
            unpricedRequests: 1 } }] }] }] } });
    assert.throws(() => remainingAttemptCostBudget(campaign, claim, root),
      /unpriced requests \(at least \$3\.25\)/);
    writeArtifact(join(output, 'run.json'), { kind: 'benchmark_run', id: 'prior-run',
      payload: { totals: { costUsd: 3.25, costComplete: true },
        levels: [{ level: 1, buildSessions: [{ costUsd: 3.25, costComplete: true,
          costReceipts: [{ invocation: 1, receipt }] }] }] } });

    const artifact = readArtifact<{ totals: { costUsd: number; costComplete: boolean } }>(
      join(output, 'run.json'));
    artifact.payload.totals.costComplete = false;
    writeFileSync(join(output, 'run.json'), `${JSON.stringify(artifact)}\n`);
    assert.throws(() => remainingAttemptCostBudget(campaign, claim, root),
      /prior provider spend is unknown/);

    artifact.payload.totals = { costUsd: 1, costComplete: true };
    writeFileSync(join(output, 'run.json'), `${JSON.stringify(artifact)}\n`);
    assert.throws(() => remainingAttemptCostBudget(campaign, claim, root),
      /prior provider spend is unknown/);
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test('campaign validation binds a run to its planned attempt', () => {
  const plan = examplePlan();
  const attempt = plan.attempts[0];
  const resultDir = mkdtempSync(join(tmpdir(), 'stack-bench-campaign-run-'));
  try {
    const run: MutableRun = { artifactEnvelope: runEnvelope(plan, attempt),
      ...interruptedRun(resultDir, plan, attempt), totals: { costUsd: 0 },
      outcome: { kind: 'harness_failure', reason: 'provider-session-error' } };
    const options = { buildImage: 'test-build-image', resultDir };
    assert.equal(validateCampaignRun(plan, attempt, run, options), run);
    const waits = mkdtempSync(join(tmpdir(), 'grading-waits-'));
    try {
      writeFileSync(join(waits, 'grading-waits.json'), JSON.stringify([{ startedAt: 0, resumedAt: 2_000 }]));
      const queued = { ...run, gradingWaitMs: 3_000, totals: { ...run.totals, gradingWaitSec: 3 } };
      assert.throws(() => validateCampaignRun(plan, attempt, queued, { buildImage: 'test-build-image' }),
        /requires a positive duration and evidence directory/);
      assert.throws(() => validateCampaignRun(plan, attempt, queued, { buildImage: 'test-build-image', resultDir: waits }),
        /exceeds its receipt/);
      assert.throws(() => validateCampaignRun(plan, attempt, { ...queued, gradingWaitMs: 2_000 },
        { buildImage: 'test-build-image', resultDir: waits }), /does not match its record/);
    } finally { rmSync(waits, { recursive: true, force: true }); }
    // A continuation that inherited the pause depth advances without pausing again.
    const paused = { ...attempt, mode: { ...attempt.mode, pauseAfterDepth: 1 } };
    const beyond = { ...run, mode: paused.mode, levels: [...run.levels, { level: 2 }] };
    assert.throws(() => validateCampaignRun(plan, paused, beyond, options),
      /beyond its planned boundary/);
    // This fixture plans no level 2, so later level checks may still refuse the run.
    try {
      validateCampaignRun(plan, paused, { ...beyond, progressionResume: { inheritedLevels: [1] } } as typeof beyond,
        options);
    } catch (error) { assert.doesNotMatch(String(error), /beyond its planned boundary/); }
    assert.throws(() => validateCampaignRun(plan, attempt, { ...run,
      condition: { ...attempt.condition, productionQuality: !attempt.condition.productionQuality } },
    options), /does not match.*condition/);
    for (const changedSettings of [{ providerRoute: 'other' }, { maxOutputTokens: 1 }]) {
      assert.throws(() => validateCampaignRun(plan, attempt, { ...run, ...changedSettings },
        options), /does not match.*(?:providerRoute|maxOutputTokens)/);
    }
    // A run records the tool policy it used, which must be the plan's.
    assert.deepEqual(attempt.tools, { webSearch: false, subagents: false });
    const recorded = { ...run, setup: { tools: attempt.tools } };
    assert.equal(validateCampaignRun(plan, attempt, recorded, options), recorded);
    assert.throws(() => validateCampaignRun(plan, attempt, { ...run, setup: { tools: { webSearch: true, subagents: false } } },
      options), /does not match.*tools/);
    assert.throws(() => validateCampaignRun(plan, attempt,
      { ...run, mode: { id: 'dependency', version: '3.2.0' } }, options), /does not match.*mode/);
    assert.throws(() => validateCampaignRun(plan, attempt, { ...run,
      artifactEnvelope: { ...run.artifactEnvelope, identities: {
        ...run.artifactEnvelope.identities,
        experiment: { ...(run.artifactEnvelope.identities.experiment as UnknownRecord),
          sha256: 'a'.repeat(64) },
      } } }, options), /does not match.*identities\.experiment/);
    assert.throws(() => validateCampaignRun(plan, attempt,
      { ...run, levels: [{ level: 1 }] }, options), error => {
      assert(error instanceof Error);
      assert.match(error.message, /levels\.L1\.progressionAttempt/);
      assert.doesNotMatch(error.message, /canonical JSON data/);
      return true;
    });
    assert.throws(() => validateCampaignRun(plan, attempt,
      { ...run, outcome: { kind: 'app_failure' } }, options), /does not match.*levels/);
  } finally { rmSync(resultDir, { recursive: true, force: true }); }
});

test('campaign validation accepts a zero-level interrupted run without invented cost totals', () => {
  const compiled = examplePlan();
  const plan = { ...compiled, definition: { ...compiled.definition,
    budgets: { ...compiled.definition.budgets, maxCostUsdPerAttempt: 100 } } };
  const attempt = plan.attempts[0];
  const resultDir = mkdtempSync(join(tmpdir(), 'stack-bench-campaign-run-'));
  try {
    const run: MutableRun = { artifactEnvelope: runEnvelope(plan, attempt),
      ...interruptedRun(resultDir, plan, attempt),
      outcome: { kind: 'ungraded', reason: 'coding session did not run' } };
    const options = { buildImage: 'test-build-image', resultDir };
    assert.equal(validateCampaignRun(plan, attempt, run, options), run);
    assert.throws(() => validateCampaignRun(plan, attempt,
      { ...run, outcome: { kind: 'app_failure' } }, options),
    /does not match.*levels.*totals\.costUsd/);
    assert.throws(() => validateCampaignRun(plan, attempt,
      { ...run, backend: 'wrong' }, options),
    /does not match.*backend/);
  } finally { rmSync(resultDir, { recursive: true, force: true }); }
});

test('paid campaign validation requires cost evidence unless the agent failed', () => {
  const plan = examplePlan();
  const attempt = plan.attempts[0];
  const agent = plan.agents.find(item => item.adapter === attempt.agentAdapter)!;
  agent.costLimit = 'native';
  const receipt = { complete: true, reconciled: true, error: null, costUsd: 1.25 };
  const resultDir = mkdtempSync(join(tmpdir(), 'stack-bench-campaign-run-'));
  try {
    const run: MutableRun = {
      artifactEnvelope: runEnvelope(plan, attempt),
      ...interruptedRun(resultDir, plan, attempt, state => progressionEngine.recordResult(state, {
        attemptId: 'paid-failure', outcome: 'inconclusive',
        category: 'harness_failure', reason: 'provider-session-error',
      })),
      totals: { costUsd: 1.25, costComplete: true },
      levels: [{ level: 1, graded: false, score: null, max: null,
        outcome: { kind: 'harness_failure', phase: 'coding-session', reason: 'provider-session-error' },
        buildSessions: [{ costUsd: 1.25, costComplete: true,
          costReceipts: [{ invocation: 1, receipt }] }] }],
      outcome: { kind: 'harness_failure', reason: 'provider-session-error' },
    };
    const options = { buildImage: 'test-build-image', resultDir };

    assert.equal(validateCampaignRun(plan, attempt, run, options), run);
    assert.doesNotThrow(() => validateCampaignRun(plan, attempt, {
      ...run, totals: { ...run.totals, costComplete: false },
    }, options));
    assert.throws(() => validateCampaignRun(plan, attempt, {
      ...run, outcome: { kind: 'app_failure', reason: 'app is incomplete' },
      totals: { ...run.totals, costComplete: false },
    }, options), /totals\.costComplete.*costEvidence/);
    assert.throws(() => validateCampaignRun(plan, attempt, {
      ...run, outcome: { kind: 'app_failure', reason: 'app is incomplete' },
      levels: [{ ...run.levels[0]!, buildSessions: [{
        ...run.levels[0]!.buildSessions?.[0], costReceipts: [],
      }] }],
    }, options), /costEvidence/);
    assert.throws(() => validateCampaignRun(plan, attempt, {
      ...run, outcome: { kind: 'app_failure', reason: 'app is incomplete' },
      levels: [{ ...run.levels[0]!, buildSessions: [{
        ...run.levels[0]!.buildSessions?.[0], costReceipts: [{ invocation: 1,
          receipt: { ...receipt, reconciled: false, error: 'not reconciled' } }],
      }] }],
    }, options), /costEvidence/);
  } finally { rmSync(resultDir, { recursive: true, force: true }); }
});

test('dependency validation keeps a conclusive grade when its repair session is interrupted', () => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-dependency-interrupted-'));
  try {
    const plan = dependencyExamplePlan();
    const attempt = plan.attempts[0];
    const agent = plan.agents.find(item => item.adapter === attempt.agentAdapter)!;
    const stack = plan.stacks.find(item => item.id === attempt.stack)!;
    const owner = { schemaVersion: 1,
      campaign: { id: plan.id, version: plan.version, sha256: plan.contentSha256 },
      attempt: { id: attempt.id, track: plan.definition.track, stack: attempt.stack,
        agentAdapter: attempt.agentAdapter, model: attempt.model,
        conditionSha256: attempt.condition.contentSha256 },
      workspace: { appDirectory: 'source' } };
    const progression = compileProgressionInput(dependencyRuntimeDefinition(
      plan.featureCatalog!, plan.dependencyPolicy!));
    let state = progressionEngine.initialize(progression.definition);
    const selection = progressionEngine.gradingSelection(state);
    state = progressionEngine.recordResult(state, {
      attemptId: 'grade-before-agent-failure', outcome: 'conclusive',
      nodes: selection.nodeIds.map(id => ({ id,
        checks: selection.checks.filter(check => check.nodeId === id)
          .map(check => ({ id: check.id, outcome: 'fail' })) })),
    });
    writeProgressionState(join(root, 'progression-state.json'), {
      progression, featureCatalogIdentity: plan.featureCatalog!.identity,
      dependencyPolicyIdentity: plan.dependencyPolicy!.identity, owner, state,
    });
    const run: MutableRun = {
      artifactEnvelope: { attempt: { parentId: attempt.id },
        identities: emptyArtifactIdentities({ engine: plan.identities.engine,
          experiment: experimentIdentity(plan), agentAdapter: agent.identity, stackAdapter: stack }) },
      mode: attempt.mode, track: plan.definition.track, backend: attempt.stack, model: attempt.model,
      pricing: attempt.pricing,
      guidance: attempt.guidance, condition: attempt.condition,
      selectionRequest: plan.definition.selection, featureCatalog: attempt.featureCatalog,
      dependencyPolicy: attempt.dependencyPolicy,
      progressionOwner: { schemaVersion: 1, campaign: owner.campaign, attempt: owner.attempt },
      progressionStatus: liveProgressionStatus(state), skills: attempt.skills,
      runtime: { buildImage: 'test-build-image' },
      validation: { ladder: { policy: 'dependency-graph', requestedLevels: attempt.levels,
        completedLevels: [1], stoppedAfterLevel: null, blockedLevels: [1] } },
      levels: [], outcome: { kind: 'harness_failure', phase: 'agent-fix',
        reason: 'repair process exited before completion' },
    };
    assert.equal(validateCampaignRun(plan, attempt, run, {
      buildImage: 'test-build-image', resultDir: root,
    }), run);
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test('dependency validation requires a matching pre-grade failure attempt', () => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-dependency-pre-grade-failure-'));
  try {
    const plan = dependencyExamplePlan();
    const attempt = plan.attempts[0];
    const agent = plan.agents.find(item => item.adapter === attempt.agentAdapter)!;
    const stack = plan.stacks.find(item => item.id === attempt.stack)!;
    const owner = { schemaVersion: 1,
      campaign: { id: plan.id, version: plan.version, sha256: plan.contentSha256 },
      attempt: { id: attempt.id, track: plan.definition.track, stack: attempt.stack,
        agentAdapter: attempt.agentAdapter, model: attempt.model,
        conditionSha256: attempt.condition.contentSha256 },
      workspace: { appDirectory: 'source' } };
    const progression = compileProgressionInput(dependencyRuntimeDefinition(
      plan.featureCatalog!, plan.dependencyPolicy!));
    const emptyState = progressionEngine.initialize(progression.definition);
    const state = progressionEngine.recordResult(emptyState, {
      attemptId: 'pre-grade-harness-failure', outcome: 'inconclusive',
      category: 'harness_failure', reason: 'coding-session-failed',
    });
    writeProgressionState(join(root, 'progression-state.json'), {
      progression, featureCatalogIdentity: plan.featureCatalog!.identity,
      dependencyPolicyIdentity: plan.dependencyPolicy!.identity, owner, state,
    });
    const run: MutableRun = {
      artifactEnvelope: { attempt: { parentId: attempt.id },
        identities: emptyArtifactIdentities({ engine: plan.identities.engine,
          experiment: experimentIdentity(plan), agentAdapter: agent.identity,
          stackAdapter: stack }) },
      mode: attempt.mode, track: plan.definition.track, backend: attempt.stack,
      model: attempt.model, pricing: attempt.pricing, guidance: attempt.guidance,
      condition: attempt.condition, selectionRequest: plan.definition.selection,
      featureCatalog: attempt.featureCatalog, dependencyPolicy: attempt.dependencyPolicy,
      progressionOwner: { schemaVersion: 1, campaign: owner.campaign, attempt: owner.attempt },
      progressionStatus: liveProgressionStatus(state), skills: attempt.skills,
      runtime: { buildImage: 'test-build-image' },
      validation: { ladder: { policy: 'dependency-graph', requestedLevels: attempt.levels,
        completedLevels: [], stoppedAfterLevel: null, blockedLevels: [] } },
      levels: [{ level: state.level, graded: false, score: null, max: null,
        error: 'coding-session-failed',
        outcome: { kind: 'harness_failure', phase: 'coding-session',
          reason: 'coding-session-failed' } }],
      outcome: { kind: 'harness_failure', phase: 'coding-session',
        reason: 'coding-session-failed' },
    };
    assert.equal(validateCampaignRun(plan, attempt, run, {
      buildImage: 'test-build-image', resultDir: root,
    }), run);
    writeProgressionState(join(root, 'progression-state.json'), {
      progression, featureCatalogIdentity: plan.featureCatalog!.identity,
      dependencyPolicyIdentity: plan.dependencyPolicy!.identity, owner, state: emptyState,
    });
    const withoutAttempt = { ...run, progressionStatus: liveProgressionStatus(emptyState) };
    assert.throws(() => validateCampaignRun(plan, attempt, withoutAttempt, {
      buildImage: 'test-build-image', resultDir: root,
    }), /levels\.L1\.progressionAttempt/);

    const gradingState = progressionEngine.recordResult(emptyState, {
      attemptId: 'inconclusive-grading', outcome: 'inconclusive',
      category: 'inconclusive_evidence', reason: 'one selected check could not be measured',
    });
    writeProgressionState(join(root, 'progression-state.json'), {
      progression, featureCatalogIdentity: plan.featureCatalog!.identity,
      dependencyPolicyIdentity: plan.dependencyPolicy!.identity, owner, state: gradingState,
    });
    const gradingRun = structuredClone(run);
    gradingRun.progressionStatus = liveProgressionStatus(gradingState);
    gradingRun.levels[0] = { level: gradingState.level, graded: false,
      score: null, max: null, outcome: { kind: 'inconclusive', phase: 'grading',
        reason: 'bundle contains inconclusive evidence' } };
    gradingRun.outcome = { kind: 'inconclusive', phase: 'grading',
      reason: 'bundle contains inconclusive evidence' };
    assert.equal(validateCampaignRun(plan, attempt, gradingRun, {
      buildImage: 'test-build-image', resultDir: root,
    }), gradingRun);
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test('campaign validation requires package evidence, scores, and repairs that match the grade', () => {
  const plan = examplePlan();
  const attempt = plan.attempts[0];
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-completed-run-'));
  try {
    const resultDir = join(root, 'result');
    const { identities, payload } = completedRun(resultDir, plan, attempt);
    const run = { artifactEnvelope: { attempt: { parentId: attempt.id }, identities }, ...payload };
    assert.equal(validateCampaignRun(plan, attempt, run, { resultDir }), run);
    assert.throws(() => validateCampaignRun(plan, attempt, { ...run,
      totals: { ...run.totals, score: 0 } }, { resultDir }), /totals\.score/);
    const level = run.levels[0]!;
    assert.throws(() => validateCampaignRun(plan, attempt, { ...run,
      levels: [{ ...level, repair: { ...level.repair, used: 1 } }] }, { resultDir }), /levels\.L1\.repair\.used/);
    assert.throws(() => validateCampaignRun(plan, attempt, { ...run,
      levels: [{ ...level, score: -1 }] }, { resultDir }), /levels\.L1\.score/);

    const bundlePath = join(resultDir, 'grading', 'bundle.json');
    const bundle = readArtifact<{ suites: Record<string, { features: Array<{ criteria: UnknownRecord[] }> }> }>(bundlePath);
    bundle.payload.suites.fixture!.features[0]!.criteria[0]!.evidence = createCheckEvidence({ status: 'failed',
      code: 'test_result', phase: 'assertion', startedAtMs: 1, completedAtMs: 2 });
    writeArtifact(bundlePath, bundle);
    assert.throws(() => validateCampaignRun(plan, attempt, run, { resultDir }),
      /packageEvidence\.grading\.outcome/);

    rmSync(join(resultDir, 'source'), { recursive: true });
    rmSync(join(resultDir, 'grading'), { recursive: true });
    assert.throws(() => validateCampaignRun(plan, attempt, run, { resultDir }),
      /packageEvidence\.source.*packageEvidence\.grading/);
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test('ordinary campaign execution refuses draft plans', async () => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-campaign-runner-draft-'));
  try {
    await assert.rejects(() => executeCampaign(example, root, { execute: async () => {
      throw new Error('must not launch');
    } }), /requires a complete test plan/);
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test('campaign trials accept only non-billable draft plans with zero pricing', async () => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-campaign-runner-trial-policy-'));
  try {
    const paid = JSON.parse(readFileSync(example, 'utf8'));
    paid.agents = [{ adapter: 'claude-code', adapterVersion: '1.17.2', model: 'claude-sonnet-5' }];
    paid.pricing.models = { 'claude-sonnet-5': {
      input: 0, output: 0, cacheWrite5m: 0, cacheWrite1h: 0, cacheRead: 0,
    } };
    const paidPath = join(root, 'paid.json');
    writeFileSync(paidPath, `${JSON.stringify(paid, null, 2)}\n`);
    await assert.rejects(() => executeCampaign(paidPath, join(root, 'paid'), {
      mode: 'model-free-trial',
      execute: async () => { throw new Error('must not launch'); },
    }), /requires non-billable agent adapters/);

    const priced = JSON.parse(readFileSync(example, 'utf8'));
    priced.pricing.models.deterministic.input = 1;
    const pricedPath = join(root, 'priced.json');
    writeFileSync(pricedPath, `${JSON.stringify(priced, null, 2)}\n`);
    await assert.rejects(() => executeCampaign(pricedPath, join(root, 'priced'), {
      mode: 'model-free-trial',
      execute: async () => { throw new Error('must not launch'); },
    }), /requires zero pricing/);
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test('failed campaign admission leaves every attempt pending and unclaimed', async () => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-campaign-runner-admission-fail-'));
  try {
    await assert.rejects(() => executeCampaign(example, root, { mode: 'model-free-trial',
      admit: () => ({ id: 'failed-admission', payload: { ok: false }, runIndices: [] }),
      execute: async () => { throw new Error('must not launch'); },
    }), /admission failed/);
    const { readCampaignState } = await import('../src/campaigns/campaign-scheduler.js');
    const state = readCampaignState(root).state;
    assert.equal(state.status, 'prepared');
    assert.equal(state.summary.executions, 0);
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test('only explicit transient provider failures receive campaign retry authority', () => {
  const clean = { recoveryClean: true };
  assert.deepEqual(campaignRetryAuthority({ outcome: { kind: 'harness_failure',
    phase: 'coding-session', reason: 'coding-session-failed',
    provider: { providerStatus: 503 } } }, clean), {
    transient: false, recoveryClean: true, budgetKnown: true, cause: null,
  });
  assert.equal(campaignRetryAuthority({ outcome: { kind: 'harness_failure',
    phase: 'coding-session', reason: 'coding-session-failed',
    provider: { providerStatus: 503 } } }, { ...clean, requireCostReceipt: true }).budgetKnown, false);
  assert.equal(campaignRetryAuthority({ outcome: { kind: 'harness_failure',
    phase: 'coding-session', reason: 'coding-session-failed', provider: { providerStatus: 503 } },
    totals: { costUsd: 1.25, costComplete: true } },
  { ...clean, requireCostReceipt: true }).budgetKnown, true);
  assert.deepEqual(campaignRetryAuthority({ outcome: { kind: 'provider_failure',
    phase: 'coding-session', reason: 'provider-connection-error',
    provider: { providerStatus: null } } }, clean), {
    transient: true, recoveryClean: true, budgetKnown: true,
    cause: 'provider-connection-error',
  });
  for (const outcome of [
    { kind: 'provider_failure', phase: 'coding-session', reason: 'provider-api-error',
      provider: { providerStatus: 529 } },
    { kind: 'harness_failure', phase: 'coding-session', reason: 'coding-process-killed',
      provider: { providerStatus: null } },
    { kind: 'harness_failure', phase: 'preflight', reason: 'configuration invalid' },
    { kind: 'harness_failure', phase: 'coding-session', reason: 'provider-throttle-exhausted',
      provider: { providerStatus: 529 } },
  ]) {
    assert.equal(campaignRetryAuthority({ outcome }, clean).transient, false);
  }
});

test('model-free campaign execution checkpoints an authorized retry and every completed attempt', async () => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-campaign-runner-'));
  const calls: ExecuteCall[] = [];
  const planned = examplePlan();
  try {
    const state = await executeCampaign(example, root, { mode: 'model-free-trial',
      admit: () => ({ id: 'admission-1', payload: { ok: true }, runIndices: [0] }),
      execute: async (command, argv, options) => {
        assert(options.env);
        calls.push({ command, argv, options });
        const output = argv[argv.indexOf('--out') + 1]!;
        assert.equal(existsSync(output), true,
          'every execution, including a retry, must have a preflight-mountable output directory');
        assert.deepEqual(options.logs, {
          stdout: join(output, 'process.stdout.log'), stderr: join(output, 'process.stderr.log'),
        });
        const parent = argv[argv.indexOf('--campaign-attempt-id') + 1]!;
        const { emptyArtifactIdentities, writeRunJson } = await import('../src/evidence/artifacts.js');
        const completedAt = new Date().toISOString();
        const attempt = planned.attempts.find(item => item.id === parent)!;
        const agent = planned.agents.find(item => item.adapter === attempt.agentAdapter)!;
        const stack = planned.stacks.find(item => item.id === attempt.stack)!;
        if (calls.length === 1) {
          writeRunJson(join(output, 'run.json'), { id: 'fake-provider-failure',
            parentAttemptId: parent, startedAt: completedAt, completedAt,
            identities: emptyArtifactIdentities({ experiment: experimentIdentity(planned),
              agentAdapter: agent.identity,
              stackAdapter: stack }),
            ...interruptedRun(output, planned, attempt),
            runtime: { buildImage: options.env.STACK_BENCH_IMAGE },
            backendLease: { runId: 'fake-provider-failure', backend: attempt.stack,
              state: 'released' },
            outcome: { kind: 'provider_failure', phase: 'coding-session',
              reason: 'coding-session-failed', provider: { providerStatus: 503 } } });
          writeArtifact(join(output, 'recovery.json'), { kind: 'recovery',
            id: 'fake-provider-failure-recovery',
            attempt: { id: 'fake-provider-failure-recovery', parentId: 'fake-provider-failure' },
            identities: emptyArtifactIdentities({ stackAdapter: { id: attempt.stack } }),
            payload: { schemaVersion: 1, status: 'clean', runId: 'fake-provider-failure',
              backend: attempt.stack, reason: null,
              cleanup: { succeeded: true, retained: false },
              resources: { backendState: 'released', buildContainer: { running: false },
                listenerProcesses: [], locks: [{ key: 'slot:test', released: true }] },
              instructions: ['No recovery action is required.'] } });
          return { code: 3, timedOut: false };
        }
        const { identities, payload } = completedRun(output, planned, attempt);
        writeRunJson(join(output, 'run.json'), { id: `fake-${calls.length}`,
          parentAttemptId: parent, startedAt: completedAt, completedAt, identities, ...payload,
          runtime: { buildImage: options.env.STACK_BENCH_IMAGE } });
        return { code: 0, timedOut: false };
      } });
    assert.equal(state.status, 'completed');
    assert.equal(state.summary.completed, 9);
    assert.equal(state.summary.executions, 10);
    assert.deepEqual(state.attempts[0]!.executions.map(item => item.status), ['invalid', 'completed']);
    assert.equal(calls.every(call => call.options.timeoutMs !== null
      && call.options.timeoutMs > 0 && call.options.timeoutMs <= 240 * 60_000), true);
    const processArtifact = readArtifact(join(root,
      state.attempts[0]!.executions[0]!.output, 'process.json'),
      { expectedKind: 'campaign_process' });
    assert.equal(processArtifact.payload.executionId, state.attempts[0]!.executions[0]!.id);
    assert.equal(processArtifact.payload.exitCode, 3);
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test('campaign cancellation stops new claims and reaches the active process tree', async () => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-campaign-cancel-'));
  const cancellation = new AbortController();
  let calls = 0;
  try {
    const state = await executeCampaign(example, root, { mode: 'model-free-trial',
      signal: cancellation.signal,
      admit: () => ({ id: 'cancel-admission', payload: { ok: true }, runIndices: [0] }),
      execute: async (_command, argv, options) => {
        calls += 1;
        assert.equal(options.signal?.aborted, false);
        const attemptId = argv[argv.indexOf('--campaign-attempt-id') + 1]!;
        const request = { attemptId, grantId: 'live-extra', minutes: 60 };
        assert(options.timeoutMs !== null, 'campaign supervisor requires a finite deadline');
        assert.equal(requestCampaignTimeGrant(root, request).disposition, 'pending');
        assert.equal(options.refreshTimeoutMs!(options.timeoutMs, true), options.timeoutMs + 60 * 60_000);
        assert.equal(readCampaignTimeBudget(root, attemptId).extensionCount, 1,
          'owner persisted acceptance before exposing the new deadline');
        assert.equal(requestCampaignTimeGrant(root, request).disposition, 'accepted');
        cancellation.abort();
        assert.equal(options.signal?.aborted, true);
        requestCampaignTimeGrant(root, { ...request, grantId: 'after-cancel' });
        options.refreshTimeoutMs!(options.timeoutMs + 60 * 60_000, false);
        assert.equal(readCampaignTimeBudget(root, attemptId).grants.at(-1)!.disposition, 'rejected');
        return { code: null, signal: 'SIGTERM', timedOut: false, cancelled: true };
      },
    });
    assert.equal(calls, 1);
    assert.equal(state.summary.executions, 1);
    assert.equal(state.summary.running, 0);
    assert.equal(state.summary.invalid, 1);
    assert.equal(state.attempts[0]!.executions[0]!.outcome, 'scheduler_interrupted');
    assert.match(state.attempts[0]!.executions[0]!.reason!, /cancellation requested/);
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test('signal interruption preserves unknown cause and supervisor errors remain harness failures', async () => {
  const root = mkdtempSync(join(tmpdir(), 'campaign-signals-'));
  try {
    const state = await executeCampaign(example, root, { mode: 'model-free-trial',
      admit: () => ({ id: 'signal-admission', payload: { ok: true }, runIndices: [0] }),
      execute: async () => ({ code: 143, timedOut: false,
        stdoutTail: 'removed the leased run container x' }) });
    assert.equal(state.attempts[0]!.executions[0]!.outcome, 'interrupted');
    assert.match(state.attempts[0]!.executions[0]!.reason!, /SIGTERM; source unknown/);
    // Unknown interruption stops further dispatch. Test supervisor failure in
    // a separate campaign so it does not depend on resuming interrupted work.
    const failureRoot = join(root, 'supervisor-failure');
    const failureState = await executeCampaign(example, failureRoot, { mode: 'model-free-trial',
      admit: () => ({ id: 'failure-admission', payload: { ok: true }, runIndices: [0] }),
      execute: async () => ({ code: 0, timedOut: false,
        error: new Error('invalid planned process pause') }) });
    const failed = failureState.attempts[0]!.executions[0]!;
    assert.equal(failed.outcome, 'harness_failure');
    assert.match(failed.reason!, /invalid planned process pause/);
    const evidence = readArtifact(join(failureRoot, failed.output, 'process.json'), { expectedKind: 'campaign_process' });
    assert.equal(evidence.payload.error, 'invalid planned process pause');
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test('one campaign runs multiple attempts of the same stack concurrently in isolated slots', async () => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-campaign-parallel-'));
  try {
    const definition = JSON.parse(readFileSync(example, 'utf8'));
    definition.id = 'postgres-parallel-proof';
    definition.repetitions = 1;
    definition.parallelism = 3;
    definition.stacks = [definition.stacks.find((stack: UnknownRecord) => stack.id === 'postgres')];
    definition.stacks[0].repetitions = 3;
    const campaignPath = join(root, 'campaign.json');
    const results = join(root, 'results');
    writeFileSync(campaignPath, `${JSON.stringify(definition, null, 2)}\n`);
    const planned = compileCampaignFile(campaignPath);
    let active = 0;
    let maxActive = 0;
    const started: Array<{ parent: string; runIndex: number }> = [];
    let releaseFirstWave: (() => void) | null = null;
    const firstWave = new Promise<void>(resolve => { releaseFirstWave = resolve; });
    const state = await executeCampaign(campaignPath, results, { mode: 'model-free-trial',
      admit: (_plan, _directory, options) => ({ id: 'parallel-admission', payload: { ok: true },
        runIndices: [[3, 4, 5].find(index => !options.excludedRunIndices.includes(index))!] }),
      execute: async (_command, argv, options) => {
        assert(options.env);
        const runIndex = Number(argv[argv.indexOf('--run-index') + 1]);
        const parent = argv[argv.indexOf('--campaign-attempt-id') + 1]!;
        const output = argv[argv.indexOf('--out') + 1]!;
        active += 1;
        maxActive = Math.max(maxActive, active);
        started.push({ parent, runIndex });
        if (started.length === 3) releaseFirstWave?.();
        await firstWave;
        const attempt = planned.attempts.find(item => item.id === parent)!;
        const completedAt = new Date().toISOString();
        const { identities, payload } = completedRun(output, planned, attempt);
        writeRunJson(join(output, 'run.json'), { id: `parallel-${runIndex}`,
          parentAttemptId: parent, startedAt: completedAt, completedAt, identities, ...payload,
          runtime: { buildImage: options.env.STACK_BENCH_IMAGE } });
        active -= 1;
        return { code: 0, timedOut: false };
      } });
    assert.equal(maxActive, 3);
    assert.deepEqual(started.map(item => item.runIndex).sort((a, b) => a - b), [3, 4, 5]);
    assert.equal(new Set(started.map(item => item.parent)).size, 3);
    assert(state.attempts.every(attempt => attempt.status === 'completed'));
    assert(state.attempts.every(attempt => attempt.executions[0]!.runIndex >= 3
      && attempt.executions[0]!.runIndex <= 5));
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test('failed cleanup leaves supervisor authority reconcilable instead of finalizing the attempt', { skip: process.platform !== 'linux' ? 'Resource admission requires Linux flock' : false }, async () => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-campaign-cleanup-'));
  try {
    const definition = JSON.parse(readFileSync(example, 'utf8'));
    definition.repetitions = 1;
    definition.parallelism = 1;
    definition.stacks = [definition.stacks[0]];
    definition.agents = [definition.agents[0]];
    definition.conditions = [definition.conditions[0]];
    const campaignPath = join(root, 'campaign.json');
    const results = join(root, 'results');
    writeFileSync(campaignPath, `${JSON.stringify(definition, null, 2)}\n`);
    const state = await executeCampaign(campaignPath, results, { mode: 'model-free-trial',
      admit: (plan, directory) => runCampaignAdmission(plan, directory, {
        env: { STACK_BENCH_RUNNER_CAPACITY: '64', STACK_BENCH_RESOURCE_LOCK_DIR: join(root, 'locks') }, now: '2026-08-12T00:00:30.000Z', uuid: () => 'cleanup',
        preflight: request => ({ schemaVersion: 1, generatedAt: '2026-08-12T00:00:30.000Z',
          request: { backends: request.backends, track: request.track, levels: request.levelList,
            runIndex: request.runIndex, parallelism: request.parallelism,
            agentAdapter: request.agentAdapter,
            packs: request.packIds, checks: request.checkKeys, image: request.image,
            resultsDir: request.resultsDir, smoke: request.smoke },
          ok: true, summary: { passed: 0, failed: 0, warnings: 0 }, checks: [] }),
      }),
      execute: async (_command, _argv, options) => {
        assert(options.env);
        mkdirSync(join(results, '.private'), { recursive: true });
        writeFileSync(options.env.STACK_BENCH_SUPERVISOR_STATE!, '{}');
        return { code: 1, timedOut: false };
      },
      rescue: () => { throw new Error('runtime still owns a process'); },
    });
    assert.equal(state.status, 'running');
    assert.equal(state.summary.running, 1);
    assert.equal(state.summary.invalid, 0);

    const rescued: unknown[] = [];
    const reconciled = reconcileCampaign(campaignPath, results, {
      rescue: supervisor => { rescued.push(supervisor); },
    });
    assert.equal(rescued.length, 1);
    assert.equal(reconciled.summary.running, 0);
    assert.equal(reconciled.summary.invalid, 1);
    assert.equal(reconciled.attempts[0]!.executions[0]!.outcome, 'scheduler_interrupted');
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test('interrupted parallel work advances only after every exact cleanup is proven', async () => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-campaign-reconcile-'));
  try {
    // Coding stacks admit one run at a time; the stub starts no coding
    // container, so it can exercise parallel scheduling.
    const definition = JSON.parse(readFileSync(dependencyModelFree, 'utf8'));
    definition.parallelism = 2;
    definition.repetitions = 2;
    const campaignPath = join(root, 'parallel.json');
    writeFileSync(campaignPath, `${JSON.stringify(definition, null, 2)}\n`);
    const plan = compileCampaignFile(campaignPath);
    const initialized = initializeCampaignDirectory(plan, root,
      { now: '2026-08-12T00:00:00.000Z' });
    const admission = await runCampaignAdmission(plan, root, {
      env: { STACK_BENCH_RUNNER_CAPACITY: '64', STACK_BENCH_RESOURCE_LOCK_DIR: join(root, 'locks') }, now: '2026-08-12T00:00:30.000Z', uuid: () => 'reconcile',
      preflight: request => ({ schemaVersion: 1, generatedAt: '2026-08-12T00:00:30.000Z',
        request: { backends: request.backends, track: request.track, levels: request.levelList,
          runIndex: request.runIndex, parallelism: request.parallelism,
          agentAdapter: request.agentAdapter,
          packs: request.packIds, checks: request.checkKeys, image: request.image,
          resultsDir: request.resultsDir, smoke: request.smoke },
        ok: true, summary: { passed: 0, failed: 0, warnings: 0 }, checks: [] }),
    });
    let running = claimNextAttempt(initialized.state, { now: '2026-08-12T00:01:00.000Z',
      admissionId: admission.id }).state;
    running = claimNextAttempt(running, { now: '2026-08-12T00:01:01.000Z',
      admissionId: admission.id }).state;
    writeCampaignState(initialized.paths.state, plan, running);
    assert.throws(() => reconcileCampaign(campaignPath, root, { rescue: () => {} }),
      /neither private supervisor authority nor public clean recovery proof/);
    const privateDir = join(root, '.private');
    mkdirSync(privateDir);
    const executions = running.attempts.filter(attempt => attempt.status === 'running')
      .map(attempt => attempt.executions.at(-1));
    for (const execution of executions) {
      assert(execution);
      writeFileSync(join(privateDir, `${execution.id}.supervisor.json`), '{}');
    }
    const rescued: unknown[] = [];
    const state = reconcileCampaign(campaignPath, root,
      { rescue: supervisor => { rescued.push(supervisor); } });
    assert.equal(rescued.length, 2);
    assert.equal(state.summary.invalid, 2);
    assert(state.attempts.filter(attempt => attempt.status === 'invalid')
      .every(attempt => attempt.executions[0]!.outcome === 'scheduler_interrupted'));
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test('reconciliation accepts the clean public proof left by authenticated recovery', { skip: process.platform !== 'linux' ? 'Resource admission requires Linux flock' : false }, async () => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-campaign-recovered-'));
  try {
    const plan = examplePlan();
    const initialized = initializeCampaignDirectory(plan, root,
      { now: '2026-08-12T00:00:00.000Z' });
    const admission = await runCampaignAdmission(plan, root, {
      env: { STACK_BENCH_RUNNER_CAPACITY: '64', STACK_BENCH_RESOURCE_LOCK_DIR: join(root, 'locks') }, now: '2026-08-12T00:00:30.000Z', uuid: () => 'recovered',
      preflight: request => ({ schemaVersion: 1, generatedAt: '2026-08-12T00:00:30.000Z',
        request: { backends: request.backends, track: request.track, levels: request.levelList,
          runIndex: request.runIndex, parallelism: request.parallelism,
          agentAdapter: request.agentAdapter,
          packs: request.packIds, checks: request.checkKeys, image: request.image,
          resultsDir: request.resultsDir, smoke: request.smoke },
        ok: true, summary: { passed: 0, failed: 0, warnings: 0 }, checks: [] }),
    });
    const running = claimNextAttempt(initialized.state, { now: '2026-08-12T00:01:00.000Z',
      admissionId: admission.id }).state;
    writeCampaignState(initialized.paths.state, plan, running);
    const execution = running.attempts[0]!.executions[0]!;
    const output = join(root, execution.output);
    mkdirSync(output, { recursive: true });
    const attempt = running.attempts[0]!;
    writeRunJson(join(output, 'run.json'), { id: 'recovered-run',
      parentAttemptId: attempt.plan.id, backend: attempt.plan.stack,
      backendLease: { runId: 'recovered-run', backend: attempt.plan.stack,
        state: 'released' } });
    writeArtifact(join(output, 'process.json'), { kind: 'campaign_process',
      id: `${execution.id}-process`,
      attempt: { id: execution.id, parentId: attempt.plan.id },
      identities: emptyArtifactIdentities(),
      payload: { schemaVersion: 1, executionId: execution.id, runIndex: execution.runIndex,
        exitCode: 3, signal: null, timedOut: false, streams: null } });
    writeArtifact(join(output, 'recovery.json'), { kind: 'recovery', id: 'recovered-run-recovery',
      attempt: { id: 'recovered-run-recovery', parentId: 'recovered-run' },
      identities: emptyArtifactIdentities({ stackAdapter: { id: attempt.plan.stack } }),
      payload: { schemaVersion: 1, status: 'clean', runId: 'recovered-run',
        backend: attempt.plan.stack, reason: null,
        cleanup: { succeeded: true, retained: false },
        resources: { backendState: 'released', buildContainer: { id: 'container-id',
          name: 'container-name', running: false }, listenerProcesses: [],
        locks: [{ key: 'slot:test', released: true }] },
        instructions: ['No recovery action is required.'] } });
    const state = reconcileCampaign(example, root, {
      rescue: () => { throw new Error('private recovery must not run without private authority'); },
    });
    assert.equal(state.attempts[0]!.status, 'invalid');
    assert.equal(state.attempts[0]!.executions[0]!.outcome, 'scheduler_interrupted');
    const interrupted = readArtifact<{ backendLease: { state: string; ownership?: { markerSha256: string } } }>(join(output, 'run.json'));
    interrupted.payload.backendLease.state = 'acquired';
    interrupted.payload.backendLease.ownership = { markerSha256: 'a'.repeat(64) };
    writeArtifact(join(output, 'run.json'), interrupted);
    const original = readFileSync(join(output, 'run.json'), 'utf8');
    assert.equal(publicRecoveryProvesCleanup(output, attempt.plan.stack, attempt.plan.id, execution.id), false);
    const recovered = readArtifact<{ ownershipMarkerSha256?: string }>(join(output, 'recovery.json'));
    recovered.payload.ownershipMarkerSha256 = 'b'.repeat(64);
    writeArtifact(join(output, 'recovery.json'), recovered);
    assert.equal(publicRecoveryProvesCleanup(output, attempt.plan.stack, attempt.plan.id, execution.id), false);
    recovered.payload.ownershipMarkerSha256 = 'a'.repeat(64);
    writeArtifact(join(output, 'recovery.json'), recovered);
    assert.equal(publicRecoveryProvesCleanup(output, attempt.plan.stack, attempt.plan.id, execution.id), true);
    assert.equal(readFileSync(join(output, 'run.json'), 'utf8'), original);
  } finally { rmSync(root, { recursive: true, force: true }); }
});

async function admittedPostgresAttempt(root: string, uuid: string) {
  const definition = JSON.parse(readFileSync(example, 'utf8'));
  definition.repetitions = 1;
  definition.parallelism = 1;
  definition.stacks = [definition.stacks.find((stack: UnknownRecord) => stack.id === 'postgres')];
  const campaignPath = join(root, 'campaign.json');
  const results = join(root, 'results');
  writeFileSync(campaignPath, `${JSON.stringify(definition, null, 2)}\n`);
  const plan = compileCampaignFile(campaignPath);
  const initialized = initializeCampaignDirectory(plan, results, { now: '2026-08-12T00:00:00.000Z' });
  const admission = await runCampaignAdmission(plan, results, {
    env: { STACK_BENCH_RUNNER_CAPACITY: '64', STACK_BENCH_RESOURCE_LOCK_DIR: join(root, 'locks') }, now: '2026-08-12T00:00:30.000Z', uuid: () => uuid,
    preflight: request => ({ schemaVersion: 1, generatedAt: '2026-08-12T00:00:30.000Z',
      request: { backends: request.backends, track: request.track, levels: request.levelList,
        runIndex: request.runIndex, parallelism: request.parallelism,
        agentAdapter: request.agentAdapter,
        packs: request.packIds, checks: request.checkKeys, image: request.image,
        resultsDir: request.resultsDir, smoke: request.smoke },
      ok: true, summary: { passed: 0, failed: 0, warnings: 0 }, checks: [] }),
  });
  const running = claimNextAttempt(initialized.state, { now: '2026-08-12T00:01:00.000Z',
    admissionId: admission.id, runIndex: admission.runIndices[0] }).state;
  writeCampaignState(initialized.paths.state, plan, running);
  const attempt = running.attempts[0]!;
  const execution = attempt.executions[0]!;
  const output = join(results, execution.output);
  mkdirSync(output, { recursive: true });
  return { campaignPath, results, plan, admission, attempt, execution, output };
}

test('reconciliation records a run that finished before the controller recorded it', { skip: process.platform !== 'linux' ? 'Resource admission requires Linux flock' : false }, async () => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-campaign-finished-'));
  try {
    const { campaignPath, results, plan, attempt, execution, output } =
      await admittedPostgresAttempt(root, 'finished');
    const completedAt = new Date().toISOString();
    const { identities, payload } = completedRun(output, plan, attempt.plan);
    writeRunJson(join(output, 'run.json'), { id: 'finished-run',
      parentAttemptId: attempt.plan.id, startedAt: completedAt, completedAt, identities, ...payload });
    writeArtifact(join(output, 'process.json'), { kind: 'campaign_process',
      id: `${execution.id}-process`,
      attempt: { id: execution.id, parentId: attempt.plan.id },
      identities: emptyArtifactIdentities(),
      payload: { schemaVersion: 1, executionId: execution.id, runIndex: execution.runIndex,
        exitCode: 0, signal: null, timedOut: false, streams: null } });
    writeFileSync(join(results, '.private', `${execution.id}.supervisor.json`), '{}');
    const rescued: string[] = [];
    const state = reconcileCampaign(campaignPath, results,
      { rescue: supervisor => { rescued.push(supervisor); } });
    assert.equal(rescued.length, 1);
    assert.equal(state.attempts[0]!.status, 'completed');
    assert.equal(state.attempts[0]!.executions[0]!.outcome, 'passed');
    assert.equal(state.attempts[0]!.executions[0]!.exitCode, 0);
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test('reconciliation releases a consumed child delegation that has no supervisor state', { skip: process.platform !== 'linux' ? 'Resource admission requires Linux flock' : false }, async () => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-campaign-delegated-'));
  try {
    const { campaignPath, results, plan, admission, attempt, execution, output } =
      await admittedPostgresAttempt(root, 'delegated');
    assert(admission.reservation);
    const env = delegateCampaignReservation(admission.reservation, results, {
      campaignSha256: plan.contentSha256, admissionId: admission.id, executionId: execution.id,
      output, backend: attempt.plan.stack, runIndex: execution.runIndex });
    const lease = createBackendLease({ runId: 'delegated-child', backend: attempt.plan.stack,
      track: plan.definition.track, runIndex: execution.runIndex, database: 'test',
      container: { name: 'unused', id: 'unused' } });
    const leasePath = join(root, 'child-runtime', 'backend-lease.json');
    assert.equal(borrowCampaignReservation({ env, campaignSha256: plan.contentSha256,
      admissionId: admission.id, executionId: execution.id, output, leasePath, lease,
      keys: backendResourceLockKeys(lease, portsFor(loadTrack(lease.track), lease.backend,
        lease.runIndex)) }), true);
    lease.state = 'released';
    writeBackendLease(leasePath, lease);
    const delegationPath = join(results, '.private', `${execution.id}.delegation.json`);
    const state = reconcileCampaign(campaignPath, results, {
      rescue: () => { throw new Error('private recovery must not run without supervisor state'); },
    });
    assert.equal(readBackendLease(delegationPath).state, 'released');
    assert.equal(readBackendLease(admission.reservation.path).state, 'released');
    assert.equal(state.attempts[0]!.status, 'invalid');
    assert.equal(state.attempts[0]!.executions[0]!.outcome, 'scheduler_interrupted');
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test('failed cleanup reason stays on the running execution and in the campaign summary', { skip: process.platform !== 'linux' ? 'Campaign control requires Linux flock' : false }, async () => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-campaign-cleanup-reason-'));
  try {
    const state = await executeCampaign(example, root, { mode: 'model-free-trial',
      admit: () => ({ id: 'cleanup-admission', payload: { ok: true }, runIndices: [0] }),
      execute: async (_command, _argv, options) => {
        assert(options.env);
        mkdirSync(join(root, '.private'), { recursive: true });
        writeFileSync(options.env.STACK_BENCH_SUPERVISOR_STATE!, '{}');
        return { code: 1, timedOut: false };
      },
      rescue: () => { throw new Error('runtime still owns a process'); },
    });
    const execution = state.attempts[0]!.executions[0]!;
    assert.equal(execution.status, 'running');
    assert.match(execution.cleanupFailure!, /attempt cleanup failed: runtime still owns a process/);
    const stored = readArtifact<CampaignState>(join(root, 'state.json')).payload;
    assert.equal(stored.attempts[0]!.executions[0]!.cleanupFailure, execution.cleanupFailure);
    const { plan } = readCampaignState(root);
    assert.deepEqual(campaignStateSummary(plan, stored).failures, [{ attempt: state.attempts[0]!.plan.id,
      status: 'running', execution: execution.id, outcome: 'cleanup failed',
      reason: execution.cleanupFailure }]);
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test('campaign admission covers every stack once per distinct agent adapter and writes typed evidence', { skip: process.platform !== 'linux' ? 'Resource admission requires Linux flock' : false }, async () => {
  const cases: Array<{ plan: CompiledCampaignPlan; check: (admission: Awaited<ReturnType<typeof runCampaignAdmission>>,
    call: PreflightRequest) => void }> = [
    { plan: examplePlan(), check: (admission, call) => {
      assert.deepEqual(admission.payload.runtime, examplePlan().definition.runtime);
      assert.deepEqual([...call.backends].sort(), ['mongodb', 'postgres', 'spacetime']);
      assert.equal(new Set(call.backends).size, 3);
      assert.equal(call.smoke, false);
      assert.equal(readArtifact(admission.path,
        { expectedKind: 'campaign_admission' }).payload.campaignSha256, examplePlan().contentSha256);
    } },
    // The reference fixture uses real stacks, so admission runs preflight for them.
    { plan: compileCampaignFile(join(STACK_BENCH_ROOT, 'appliance', 'plans', 'reference-check.json')), check: (_admission, call) => {
      assert.deepEqual(call.packIds, []);
      assert.deepEqual(call.checkKeys, []);
      const scope = call.requestedScopes[0] as { levels: Array<{
        selection: { schemaVersion: number } }> };
      assert.equal(scope.levels[0]!.selection.schemaVersion, 3);
    } },
  ];
  for (const { plan, check } of cases) {
    const root = mkdtempSync(join(tmpdir(), 'stack-bench-campaign-admission-'));
    try {
      const calls: PreflightRequest[] = [];
      const admission = await runCampaignAdmission(plan, root, {
        env: { STACK_BENCH_RUNNER_CAPACITY: '64', STACK_BENCH_RESOURCE_LOCK_DIR: join(root, 'locks') }, now: '2026-08-12T00:00:00.000Z', uuid: () => 'test',
        preflight: request => {
          calls.push(request);
          return { schemaVersion: 1, generatedAt: '2026-08-12T00:00:00.000Z',
            request: { backends: request.backends, track: request.track, levels: request.levelList,
              runIndex: request.runIndex, parallelism: request.parallelism,
              agentAdapter: request.agentAdapter,
              packs: request.packIds, checks: request.checkKeys, image: request.image,
              resultsDir: request.resultsDir, smoke: request.smoke },
            ok: true, summary: { passed: 0, failed: 0, warnings: 0 }, checks: [] };
        },
      });
      assert.equal(admission.payload.ok, true);
      assert.equal(calls.length, plan.summary.parallelism, 'one preflight per run index');
      check(admission, calls[0]!);
    } finally { rmSync(root, { recursive: true, force: true }); }
  }
});

test('resource wait is explicit, keeps attempts pending, and wakes on cancellation', async () => {
  const { CampaignResourceUnavailable } = await import('../src/campaigns/campaign-admission.js');
  const root = mkdtempSync(join(tmpdir(), 'campaign-capacity-policy-'));
  try {
    let launched = false;
    const admit = () => { throw new CampaignResourceUnavailable('all actual ports are owned'); };
    const execute = async () => { launched = true; return { code: 0, timedOut: false }; };
    await assert.rejects(executeCampaign(example, join(root, 'fail'), {
      mode: 'model-free-trial', admit, execute }), /all actual ports/);
    const controller = new AbortController();
    let waits = 0;
    const state = await executeCampaign(example, join(root, 'wait'), {
      mode: 'model-free-trial', admit, execute, capacityPolicy: 'wait', signal: controller.signal,
      onCapacityWait: reason => { assert.match(reason!, /actual ports/); waits++; controller.abort(); },
    });
    assert.equal(waits, 1);
    assert.equal(launched, false);
    assert.equal(state.summary.executions, 0);
    assert.equal(state.summary.pending, state.summary.total);
  } finally { rmSync(root, { recursive: true, force: true }); }
});


test('failed dispatch drains and records already active attempts before returning failure', async () => {
  const root = mkdtempSync(join(tmpdir(), 'campaign-dispatch-failure-'));
  try {
    const definition = JSON.parse(readFileSync(example, 'utf8'));
    definition.parallelism = 2;
    const path = join(root, 'plan.json');
    writeFileSync(path, JSON.stringify(definition));
    let admissions = 0;
    const directory = join(root, 'results');
    await assert.rejects(executeCampaign(path, directory, { mode: 'model-free-trial',
      admit: () => {
        if (++admissions === 2) throw new Error('second worker unavailable');
        return { id: 'first-admission', payload: { ok: true }, runIndices: [0] };
      },
      execute: async () => ({ code: 1, timedOut: false }),
    }), /second worker unavailable/);
    const { readCampaignState } = await import('../src/campaigns/campaign-scheduler.js');
    const state = readCampaignState(directory).state;
    assert.equal(state.summary.running, 0);
    assert.equal(state.summary.executions, 1);
    assert.equal(state.summary.invalid, 1);
    assert.equal(state.summary.pending, state.summary.total - 1);
  } finally { rmSync(root, { recursive: true, force: true }); }
});


test('capacity wait retries while an existing attempt is active and wakes on cancellation', { timeout: 30_000 }, async t => {
  const { CampaignResourceUnavailable } = await import('../src/campaigns/campaign-admission.js');
  const root = mkdtempSync(join(tmpdir(), 'campaign-active-capacity-wait-'));
  try {
    const definition = JSON.parse(readFileSync(example, 'utf8'));
    definition.parallelism = 2;
    const path = join(root, 'plan.json');
    writeFileSync(path, JSON.stringify(definition));
    for (const cancel of [false, true]) {
      const controller = new AbortController();
      let releaseFirst!: () => void;
      const first = new Promise<void>(resolve => { releaseFirst = resolve; });
      let admissions = 0, started = 0, waits = 0;
      try {
        const state = await executeCampaign(path, join(root, cancel ? 'cancel' : 'resume'), {
          mode: 'model-free-trial', capacityPolicy: 'wait', signal: AbortSignal.any([controller.signal, t.signal]),
          admit: (_plan, _directory, options) => {
            admissions++;
            if (admissions === 2) throw new CampaignResourceUnavailable('another campaign owns the slot');
            return { id: `admission-${admissions}`, payload: { ok: true },
              runIndices: [options.excludedRunIndices.includes(0) ? 1 : 0] };
          },
          onCapacityWait: reason => {
            if (reason) { waits++; if (cancel) controller.abort(); }
          },
          execute: async (_command, _argv, options) => {
            started++;
            if (started === 1) {
              // A real attempt's child process keeps the event loop alive while it runs.
              const child = setInterval(() => {}, 60_000);
              options.signal?.addEventListener('abort', releaseFirst, { once: true });
              await first;
              clearInterval(child);
              options.signal?.removeEventListener('abort', releaseFirst);
            } else releaseFirst();
            return { code: 1, timedOut: false, cancelled: cancel };
          },
        });
        assert.equal(waits, 1);
        assert.equal(started, cancel ? 1 : 2);
        assert.equal(state.summary.running, 0);
        assert.equal(state.summary.executions, started);
      } finally { releaseFirst(); }
    }
  } finally { rmSync(root, { recursive: true, force: true }); }
});


test('direct execution rejects unknown credential targets before admission', async () => {
  const root = mkdtempSync(join(tmpdir(), 'campaign-credential-targets-'));
  try {
    for (const executionCredentials of [{ adapters: { typo: 'work' } }, { attempts: { typo: 'work' } }]) {
      await assert.rejects(executeCampaign(example, root, { mode: 'model-free-trial', executionCredentials,
        admit: () => { throw new Error('admission must not run'); },
      }), /unknown (adapter|attempt)/);
    }
    assert.equal(existsSync(join(root, 'state.json')), false);
  } finally { rmSync(root, { recursive: true, force: true }); }
});
