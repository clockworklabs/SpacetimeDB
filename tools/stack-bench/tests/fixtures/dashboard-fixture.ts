import assert from 'node:assert/strict';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

import { ARTIFACT_FILE, emptyArtifactIdentities, writeArtifact } from '../../src/evidence/artifacts.js';
import { claimNextAttempt, createCampaignState, finishCampaignExecution }
  from '../../src/campaigns/campaign-scheduler.js';
import type { CampaignState } from '../../src/campaigns/campaign-scheduler.js';
import { campaignProgressionOwner, compileCampaignFile } from '../../src/campaigns/campaign-compiler.js';
import type { CampaignAttemptPlan, CompiledCampaignPlan }
  from '../../src/campaigns/campaign-compiler.js';
import { compileProgressionInput, dependencyRuntimeDefinition }
  from '../../src/progression/progression-definition.js';
import { createCheckEvidence } from '../../src/evidence/check-evidence.js';
import { hashDirectory } from '../../src/evidence/provenance.js';
import { dependencyLevelRepairRecords } from '../../src/progression/dependency-mode.js';
import { liveProgressionStatus } from '../../src/progression/live-progression.js';
import { progressionEngine } from '../../src/progression/progression-engine.js';
import { writeProgressionState } from '../../src/progression/progression-state.js';
import type { ProgressionState } from '../../src/progression/progression-state.js';
import { STACK_BENCH_ROOT } from '../../src/package-root.js';

// The results trees the dashboard tests and the screenshot script read: a week
// at appliance scale, and one campaign whose progression state carries builds,
// repairs and a failure.

export const EXAMPLE_CAMPAIGN = join(STACK_BENCH_ROOT, 'tests', 'fixtures', 'campaign.deterministic.json');
export const DEPENDENCY_CAMPAIGN = join(STACK_BENCH_ROOT, 'appliance', 'plans',
  'ecommerce-progression.json');

const states = new Map<string, CampaignState>();

// Checking a plan against its current inputs is the slow part, so do it once per plan.
export function preparedState(plan: CompiledCampaignPlan,
  { now = new Date().toISOString() }: { now?: string } = {}): CampaignState {
  let state = states.get(plan.contentSha256);
  if (!state) states.set(plan.contentSha256, state = createCampaignState(plan));
  return { ...structuredClone(state), createdAt: now, updatedAt: now };
}

export function writeCampaign(root: string, plan: CompiledCampaignPlan, state: CampaignState): void {
  mkdirSync(root, { recursive: true });
  writeArtifact(join(root, 'plan.json'), { kind: 'campaign_plan', id: `${plan.id}-plan`,
    identities: emptyArtifactIdentities(), payload: plan });
  writeArtifact(join(root, 'state.json'), { kind: 'campaign_state', id: `${plan.id}-state`,
    identities: emptyArtifactIdentities(), payload: state });
}

// A results tree the size of a real appliance week: thirty campaigns, nine
// attempts each, with the artifacts the views actually read.
export const FIXTURE_CAMPAIGNS = 30;

/** Writes the evidence of a run that passed every planned check in one grade and returns its record. */
export function completedRun(output: string, plan: CompiledCampaignPlan,
  attempt: CampaignAttemptPlan) {
  assert.ok(plan.featureCatalog && plan.dependencyPolicy);
  const agent = plan.agents.find(item => item.adapter === attempt.agentAdapter)!;
  const stack = plan.stacks.find(item => item.id === attempt.stack)!;
  const progression = compileProgressionInput(dependencyRuntimeDefinition(
    plan.featureCatalog, plan.dependencyPolicy));
  const initial = progressionEngine.initialize(progression.definition);
  const graded = progressionEngine.gradingSelection(initial);
  const selectionSha256 = 'a'.repeat(64);
  const state = progressionEngine.recordResult(initial, {
    attemptId: `${attempt.id}-grade`, outcome: 'conclusive', selectionSha256,
    nodes: graded.nodeIds.map(id => ({ id, checks: graded.checks.filter(check => check.nodeId === id)
      .map(check => ({ id: check.id, outcome: 'pass' as const })) })),
  });
  assert.equal(state.phase, 'terminal');
  mkdirSync(join(output, 'source'), { recursive: true });
  writeFileSync(join(output, 'source', 'app.js'), 'export const ready = true;\n');
  writeProgressionState(join(output, ARTIFACT_FILE.progressionState), {
    progression,
    featureCatalogIdentity: plan.featureCatalog.identity,
    dependencyPolicyIdentity: plan.dependencyPolicy.identity,
    owner: campaignProgressionOwner(plan, attempt, { workspace: true }),
    state });
  const checks = graded.checks.map(check => ({ stableKey: check.id, points: check.points }));
  const checkKeys = checks.map(check => check.stableKey);
  const max = checks.reduce((total, check) => total + check.points, 0);
  const evidence = createCheckEvidence({ status: 'passed', code: 'completed',
    phase: 'assertion', startedAtMs: 1, completedAtMs: 2 });
  writeArtifact(join(output, 'grading', 'bundle.json'), {
    kind: 'grade_bundle', id: `${attempt.id}-grade-l1`, payload: {
      observation: 'scored', source: { sha256: hashDirectory(join(output, 'source')).sha256 },
      suites: { fixture: { features: [{ id: 'fixture', name: 'Fixture',
        setupEvidence: createCheckEvidence({ status: 'passed', code: 'completed',
          phase: 'setup', startedAtMs: 1, completedAtMs: 2 }),
        criteria: checks.map(check => ({ id: check.stableKey, stableKey: check.stableKey,
          desc: check.stableKey, points: check.points, evidence })) }] } },
      totals: { score: max, max },
      selection: { sha256: selectionSha256, checks, attemptedChecks: checkKeys,
        reportedChecks: checkKeys, notRun: [] },
    },
  });
  const points = liveProgressionStatus(state).score.uniqueChecks;
  return {
    identities: emptyArtifactIdentities({ engine: plan.identities.engine,
      experiment: { id: plan.id, version: plan.version, sha256: plan.contentSha256,
        state: plan.state },
      agentAdapter: agent.identity, stackAdapter: stack }),
    payload: {
      mode: attempt.mode, track: plan.definition.track, backend: attempt.stack,
      model: attempt.model, pricing: attempt.pricing, guidance: attempt.guidance,
      condition: attempt.condition, selectionRequest: plan.definition.selection,
      featureCatalog: attempt.featureCatalog, dependencyPolicy: attempt.dependencyPolicy,
      progressionOwner: campaignProgressionOwner(plan, attempt),
      progressionStatus: liveProgressionStatus(state), skills: attempt.skills,
      runtime: { buildImage: plan.definition.runtime.buildImage },
      validation: { ladder: { policy: 'dependency-graph', requestedLevels: attempt.levels,
        completedLevels: [1], stoppedAfterLevel: null, blockedLevels: [] } },
      totals: { score: points.passedPoints, max: points.availablePoints, costUsd: 0, costComplete: true,
        durationSec: 0 },
      levels: [{ level: 1, graded: true, selection: { sha256: selectionSha256, checks },
        score: max, max, repairs: 0, firstBuild: { score: max, max,
          outcome: { kind: 'passed', inconclusive: [], harnessFailures: [] } },
        repair: { status: 'not-needed', limit: 0, used: 0, stopReason: null,
          nodeRepairs: dependencyLevelRepairRecords(state, 1) },
        durationSec: 900, buildCostUsd: 0,
        outcome: { kind: 'passed', inconclusive: [], harnessFailures: [] } }],
      outcome: { kind: 'passed' },
    },
  };
}

export function writeRunEvidence(output: string, plan: CompiledCampaignPlan,
  attempt: CampaignAttemptPlan, deficit: number): void {
  const { identities, payload } = completedRun(output, plan, attempt);
  const level = payload.levels[0]!;
  const { score, max } = level;
  writeArtifact(join(output, 'run.json'), { kind: 'benchmark_run', id: `${attempt.id}-run`,
    attempt: { id: `${attempt.id}-run`, parentId: attempt.id },
    identities,
    payload: {
      ...payload,
      totals: { ...payload.totals, costUsd: 1.25, durationSec: 900 },
      levels: [{ ...level, buildCostUsd: 1.25, firstBuild: { score: score - deficit, max,
        outcome: { kind: 'app_failure', phase: 'grading', reason: null,
          appFailures: [], inconclusive: [], harnessFailures: [] } } }],
    } });
  writeFileSync(join(output, 'process.stdout.log'),
    `=== ${attempt.stack}-l1-first (${attempt.stack}) ===\n  TOTAL ... ${score - 1}/${max}\n`
    + `--- repair 1/3 ---\n=== ${attempt.stack}-l1-fix1 (${attempt.stack}) ===\n`
    + `  TOTAL ... ${score}/${max}\n`);
}

export function writeFixtureResults(resultsRoot: string, { running = false }: {
  running?: boolean;
} = {}): void {
  const plan = compileCampaignFile(EXAMPLE_CAMPAIGN);
  const now = '2026-08-18T12:00:00.000Z';
  for (let index = 0; index < FIXTURE_CAMPAIGNS; index += 1) {
    const directory = join(resultsRoot, 'campaigns', `fixture-run-${index}`);
    let state = preparedState(plan, { now });
    const claims = [];
    for (;;) {
      const claimed = claimNextAttempt(state, { now, admissionId: `admission-${index}` });
      if (!claimed.claim) break;
      claims.push(claimed.claim);
      state = running && claims.length === 1 ? claimed.state
        : finishCampaignExecution(claimed.state, claimed.claim.executionId,
          { exitCode: 0, run: { outcome: { kind: 'passed' } } }, { now });
    }
    writeCampaign(directory, plan, state);
    claims.forEach((claim, ordinal) => {
      const output = join(directory, claim.output);
      mkdirSync(output, { recursive: true });
      writeRunEvidence(output, plan, claim.attempt, (ordinal % 3) * 4 + 1);
    });
  }
}

export function dependencyProgressionEvidence(plan: CompiledCampaignPlan,
  attempt: CampaignAttemptPlan): ProgressionState {
  assert.ok(plan.featureCatalog && plan.dependencyPolicy);
  const input = compileProgressionInput(dependencyRuntimeDefinition(
    plan.featureCatalog, plan.dependencyPolicy));
  let state = progressionEngine.initialize(input.definition);
  const missed = new Set<string>();
  for (let step = 1; step <= 24; step += 1) {
    if (progressionEngine.nextAction(state).type === 'terminal') break;
    const selection = progressionEngine.gradingSelection(state);
    // One feature per grade misses a check the first time it is graded, so the
    // replay carries repairs as well as builds.
    const target = selection.nodeIds.find(nodeId => !missed.has(nodeId));
    state = progressionEngine.recordResult(state, {
      attemptId: `${attempt.id}-${step}`,
      outcome: 'conclusive',
      nodes: selection.nodeIds.map(nodeId => ({ id: nodeId,
        checks: selection.checks.filter(check => check.nodeId === nodeId).map((check, index) => ({
          id: check.id,
          outcome: nodeId === target && index === 0 ? 'fail' as const : 'pass' as const })) })),
    });
    if (target) missed.add(target);
  }
  return state;
}


// One dependency campaign with a progression state per stack, which is what the
// graph and the replay read.
export function writeDependencyResults(resultsRoot: string, key: string): void {
  const plan = compileCampaignFile(DEPENDENCY_CAMPAIGN);
  assert.ok(plan.featureCatalog && plan.dependencyPolicy);
  const now = '2026-08-25T12:00:00.000Z';
  const directory = join(resultsRoot, 'campaigns', key);
  let state = preparedState(plan, { now });
  const claims = [];
  for (;;) {
    const claimed = claimNextAttempt(state, { now, admissionId: 'admission-1' });
    if (!claimed.claim) break;
    claims.push(claimed.claim);
    state = claimed.state;
  }
  writeCampaign(directory, plan, state);
  const progression = compileProgressionInput(dependencyRuntimeDefinition(
    plan.featureCatalog, plan.dependencyPolicy));
  for (const claim of claims) {
    const output = join(directory, claim.output);
    mkdirSync(join(output, 'source'), { recursive: true });
    writeProgressionState(join(output, ARTIFACT_FILE.progressionState), {
      progression,
      featureCatalogIdentity: plan.featureCatalog.identity,
      dependencyPolicyIdentity: plan.dependencyPolicy.identity,
      owner: { schemaVersion: 1,
        campaign: { id: plan.id, version: plan.version, sha256: plan.contentSha256 },
        attempt: { id: claim.attempt.id, track: plan.definition.track, stack: claim.attempt.stack,
          agentAdapter: claim.attempt.agentAdapter, model: claim.attempt.model,
          conditionSha256: claim.attempt.condition.contentSha256 },
        workspace: { appDirectory: 'source' } },
      state: dependencyProgressionEvidence(plan, claim.attempt) });
  }
}

// Three plans as the Plans page sees them: one frozen and startable, one draft,
// and one file that does not compile.
export function writePlanFixtures(plansRoot: string): void {
  mkdirSync(plansRoot, { recursive: true });
  const frozen = JSON.parse(readFileSync(DEPENDENCY_CAMPAIGN, 'utf8')) as {
    state: string;
    budgets: { maxCostUsdPerAttempt: number | null };
    runtime: { controllerImage: string | null; buildImage: string | null };
  };
  frozen.state = 'frozen';
  frozen.budgets.maxCostUsdPerAttempt = 12;
  const digest = `sha256:${'a1'.repeat(32)}`;
  frozen.runtime.controllerImage = `stack-bench-controller@${digest}`;
  frozen.runtime.buildImage = `stack-bench-build@${digest}`;
  writeFileSync(join(plansRoot, 'ecommerce-progression-reference.json'),
    JSON.stringify(frozen, null, 2));
  writeFileSync(join(plansRoot, 'example.json'), readFileSync(EXAMPLE_CAMPAIGN));
  writeFileSync(join(plansRoot, 'broken.json'), '{');
}
