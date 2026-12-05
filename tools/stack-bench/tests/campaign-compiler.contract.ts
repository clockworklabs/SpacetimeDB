import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import test from 'node:test';

import { STACK_BENCH_ROOT } from '../src/package-root.js';
import { compileCampaignFile, validateCampaignDefinition,
  validateCompiledCampaignPlan } from '../src/campaigns/campaign-compiler.js';
import { campaignComparisonKey } from '../src/campaigns/campaign-report.js';
import { attemptArgv } from '../src/campaigns/campaign-runner.js';
import { writeArtifact } from '../src/evidence/artifacts.js';
import { parseBenchArguments } from '../commands/bench-arguments.js';

const APPLIANCE = resolve(STACK_BENCH_ROOT, 'appliance', 'plans');

function manifest(name: string): Record<string, unknown> {
  return JSON.parse(readFileSync(join(APPLIANCE, name), 'utf8')) as Record<string, unknown>;
}

// Plan fields that do not depend on depth are checked at level 1, where a compile is quickest.
function levelOneManifest(): Record<string, unknown> {
  const value = manifest('ecommerce-progression.json');
  return { ...value, levels: [1],
    selection: { levels: (value.selection as { levels: unknown[] }).levels.slice(0, 1) } };
}

function compile(value: unknown) {
  const directory = mkdtempSync(join(tmpdir(), 'stack-bench-campaign-'));
  const path = join(directory, 'campaign.json');
  writeFileSync(path, `${JSON.stringify(value, null, 2)}\n`);
  try { return compileCampaignFile(path); }
  finally { rmSync(directory, { recursive: true, force: true }); }
}

test('campaign duration follows safe deadline arithmetic rather than a twelve-hour policy', () => {
  const value = manifest('demo.json');
  for (const minutes of [1, 721, 43_200]) {
    const budgets = { ...(value.budgets as object), attemptTimeoutMinutes: minutes };
    assert.equal(validateCampaignDefinition({ ...value, budgets }).budgets.attemptTimeoutMinutes, minutes);
  }
  for (const minutes of [0, -1, 1.5, Number.MAX_SAFE_INTEGER]) {
    assert.throws(() => validateCampaignDefinition({ ...value,
      budgets: { ...(value.budgets as object), attemptTimeoutMinutes: minutes } }), /attemptTimeoutMinutes/);
  }
});

test('campaign effort is retained per attempt, and campaign choices change campaign identity', () => {
  const value = manifest('demo.json');
  value.stacks = (value.stacks as Array<{ id: string }>).filter(stack => stack.id === 'postgres');
  const agents = value.agents as Array<Record<string, unknown>>;
  const medium = compile({ ...value, agents: agents.map(agent => ({ ...agent, effort: 'medium' })) });
  const high = compile({ ...value, agents: agents.map(agent => ({ ...agent, effort: 'high' })) });
  assert(medium.attempts.every(attempt => attempt.effort === 'medium'));
  assert(high.attempts.every(attempt => attempt.effort === 'high'));
  assert.notEqual(medium.contentSha256, high.contentSha256);
  assert.deepEqual(validateCompiledCampaignPlan(medium), medium);
  assert.throws(() => compile({ ...value,
    agents: agents.map(agent => ({ ...agent, effort: 'invalid' })) }), /effort/);
  const reseeded = compile({ ...value, agents: agents.map(agent => ({ ...agent, effort: 'high' })),
    ordering: { ...(value.ordering as object), seed: 'another-seed' } });
  assert.notEqual(reseeded.contentSha256, high.contentSha256);
});

test('every compiled campaign records its tool policy, and the policy changes campaign identity', () => {
  const value = manifest('demo.json');
  value.stacks = (value.stacks as Array<{ id: string }>).filter(stack => stack.id === 'postgres');
  const byDefault = compile(value);
  assert.deepEqual(byDefault.definition.tools, { webSearch: false, subagents: false });
  assert(byDefault.attempts.every(attempt => attempt.tools?.webSearch === false && attempt.tools.subagents === false));
  assert.deepEqual(validateCompiledCampaignPlan(byDefault), byDefault);
  const explicit = compile({ ...value, tools: { webSearch: false, subagents: false } });
  assert.equal(explicit.contentSha256, byDefault.contentSha256);
  const searching = compile({ ...value, tools: { webSearch: true, subagents: false } });
  assert.notEqual(searching.contentSha256, byDefault.contentSha256);
  // Subagents are refused for every agent until the audit is shown to see their work.
  for (const tools of [{ webSearch: false, subagents: true }, { webSearch: true, subagents: true }]) {
    assert.throws(() => compile({ ...value, tools }), /subagents cannot be on/);
  }
  assert(searching.attempts.every(attempt => attempt.tools?.webSearch === true));
  // Claude Code runs with --bare, so a campaign cannot ask it for tools it does not have.
  const rates = Object.values((value.pricing as { models: Record<string, unknown> }).models)[0];
  const claude = { ...value, agents: [{ adapter: 'claude-code', adapterVersion: '1.17.2', model: 'claude-test' }],
    pricing: { ...(value.pricing as object), models: { 'claude-test': rates } } };
  assert.equal(validateCampaignDefinition({ ...claude, tools: { webSearch: false, subagents: false } }).tools?.webSearch, false);
  assert.throws(() => validateCampaignDefinition({ ...claude, tools: { webSearch: true, subagents: false } }),
    /claude-code webSearch cannot be on: .*--bare/);
  for (const tools of [{ webSearch: 'yes', subagents: false }, { webSearch: true }, { webSearch: true, subagents: false, mcp: true }]) {
    assert.throws(() => validateCampaignDefinition({ ...value, tools }), /tools/);
  }
});

test('campaign repetitions use checked expansion rather than a hundred-run policy', () => {
  const value = manifest('demo.json');
  const expanded = compile({ ...value, repetitions: 101 });
  assert.equal(expanded.attempts.length, 101 * expanded.stacks.length * expanded.agents.length * expanded.conditions.length);
  assert.throws(() => compile({ ...value, repetitions: Number.MAX_SAFE_INTEGER }), /array length limit/);
  assert.throws(() => compile({ ...value, repetitions: 100_000_000 }), /string or available heap capacity/);
  assert.throws(() => validateCampaignDefinition({ ...value, repetitions: Number.MAX_SAFE_INTEGER + 1 }), /repetitions/);
});

test('dependency campaigns bind a graph and feature catalog by stable ID and content hash', () => {
  const plan = compile(manifest('ecommerce-progression.json'));
  assert(plan.featureCatalog && plan.dependencyPolicy);
  assert.match(plan.featureCatalog.identity.contentSha256, /^[a-f0-9]{64}$/);
  assert.match(plan.dependencyPolicy.identity.contentSha256, /^[a-f0-9]{64}$/);
  assert.equal(plan.featureCatalog.identity.id, 'ecommerce.questlines');
  assert(plan.bindings.every(binding => /^[a-f0-9]{64}$/.test(binding.recipe.contentSha256)));
  assert.deepEqual(plan.bindings.map(binding => binding.level), [1, 2, 3, 4, 5, 6]);
  assert.deepEqual(plan.bindings.map(binding => binding.calibration?.id ?? null),
    ['ecommerce.dependency-l3-calibration', 'ecommerce.dependency-l3-calibration',
      'ecommerce.dependency-l3-calibration', null, null, 'ecommerce.dependency-l6-calibration'],
    'the L3 calibration covers its lower levels, and L6 has its own');
  assert(plan.attempts.every(attempt => attempt.featureCatalog?.contentSha256
    === plan.featureCatalog?.identity.contentSha256));
  assert(plan.attempts.every(attempt => attempt.dependencyPolicy?.contentSha256
    === plan.dependencyPolicy?.identity.contentSha256));
});

test('campaign definitions reject versioned authored references', () => {
  const value = manifest('demo.json');
  const selection = value.selection as { levels: Array<{ recipe: string }> };
  selection.levels[0]!.recipe = 'ecommerce.progression-catalog@2.5.0';
  assert.throws(() => validateCampaignDefinition(value), /recipe.*invalid/);
});

test('prior interface retention defaults on in new plans and freezes the JSON opt-out', () => {
  const value = levelOneManifest();
  assert.equal(validateCampaignDefinition(value).mode.retainPriorContracts, undefined,
    'stored definitions without the option must not be reinterpreted');
  const enabled = compile(value);
  assert.equal(enabled.definition.mode.retainPriorContracts, true);
  assert(enabled.attempts.every(attempt => attempt.mode.retainPriorContracts === true));
  const disabled = compile({ ...value,
    mode: { ...(value.mode as object), retainPriorContracts: false } });
  assert.equal(disabled.definition.mode.retainPriorContracts, false);
  assert.notEqual(enabled.contentSha256, disabled.contentSha256);
  assert.deepEqual(enabled.bindings, disabled.bindings, 'the authored grading definition is unchanged');
  assert.deepEqual(validateCompiledCampaignPlan(enabled), enabled);
  assert.deepEqual(validateCompiledCampaignPlan(disabled), disabled);
  const rewritten = structuredClone(enabled);
  rewritten.definition.mode.retainPriorContracts = false;
  assert.throws(() => validateCompiledCampaignPlan(rewritten), /identity|match/);
  const directory = mkdtempSync(join(tmpdir(), 'stack-bench-retained-contracts-'));
  try {
    const path = join(directory, 'plan.json');
    for (const plan of [enabled, disabled]) {
      const attempt = plan.attempts[0]!;
      writeArtifact(path, { kind: 'campaign_plan', id: plan.id, payload: plan });
      const argv = attemptArgv(plan, attempt, join(directory, 'out'), 0, path);
      const parsed = parseBenchArguments(['node', ...argv]);
      assert.equal(parsed.retainPriorContracts, plan === enabled);
    }
  } finally { rmSync(directory, { recursive: true, force: true }); }
});

test('campaign runtime accepts immutable local IDs and registry digests, but rejects tags', () => {
  const value = manifest('paid-l1.json');
  value.state = 'frozen';
  const runtime = value.runtime as Record<string, unknown>;
  const id = `sha256:${'a'.repeat(64)}`;
  runtime.controllerImage = id;
  runtime.buildImage = id;
  for (const field of ['controllerImage', 'buildImage']) {
    for (const image of [id, `stack-bench@${id}`]) {
      runtime[field] = image;
      assert.equal(validateCampaignDefinition(value).runtime[field as 'controllerImage' | 'buildImage'], image);
    }
    for (const image of ['stack-bench:local', 'stack-bench:latest', 'sha256:abc']) {
      runtime[field] = image;
      assert.throws(() => validateCampaignDefinition(value), /exact image digest reference/);
    }
    runtime[field] = id;
  }
});

test('cost/completion thresholds are declared numeric campaign policy, not inferred from results', () => {
  const value = manifest('demo.json');
  const analysis = value.analysis as Record<string, unknown>;
  analysis.spendThresholdsUsd = [0, 2, 5];
  analysis.completionTargets = [0.5, 1];
  assert.deepEqual(validateCampaignDefinition(value).analysis.spendThresholdsUsd, [0, 2, 5]);
  analysis.completionTargets = [1.1];
  assert.throws(() => validateCampaignDefinition(value), /completionTargets/);
  analysis.completionTargets = [1];
  analysis.spendThresholdsUsd = [-1];
  assert.throws(() => validateCampaignDefinition(value), /spendThresholdsUsd/);
});

test('campaigns bind the repeated-finding stop independently of repair allowance', () => {
  const value = levelOneManifest();
  const baseline = compile(value);
  const plan = compile({ ...value, repair: { selection: 'feature', budget: { perFeature: 5 } },
    mode: { ...(value.mode as object), unchangedFailureLimit: 5 } });
  assert.equal(baseline.dependencyPolicy?.definition.unchangedFailureLimit, 3);
  assert.equal(plan.dependencyPolicy?.definition.unchangedFailureLimit, 5);
  assert.deepEqual(plan.definition.repair.budget, { perFeature: 5 });
  assert.notEqual(plan.dependencyPolicy?.identity.contentSha256, baseline.dependencyPolicy?.identity.contentSha256);
  assert.deepEqual(validateCompiledCampaignPlan(plan), plan);
  for (const unchangedFailureLimit of [0, -1, 1.5, '5', Number.MAX_SAFE_INTEGER + 1]) {
    assert.throws(() => validateCampaignDefinition({ ...value,
      mode: { ...(value.mode as object), unchangedFailureLimit } }), /unchangedFailureLimit/);
  }
});

test('OpenRouter fixes one provider route in the campaign and attempt identity', () => {
  const value = manifest('demo.json');
  const rates = Object.values((value.pricing as { models: Record<string, unknown> }).models)[0];
  value.pricing = { ...(value.pricing as object), models: { 'openai/gpt-5.3-codex': rates } };
  const selection = { adapter: 'openrouter', adapterVersion: '1.0.0',
    model: 'openai/gpt-5.3-codex', providerRoute: 'openai', maxOutputTokens: 8192 };
  value.agents = [selection];
  const first = compile(value);
  assert(first.attempts.every(attempt => attempt.providerRoute === 'openai'
    && attempt.maxOutputTokens === 8192));
  for (const maxOutputTokens of [undefined, 0, 262145, 1.5]) {
    assert.throws(() => validateCampaignDefinition({ ...value,
      agents: [{ ...selection, maxOutputTokens }] }), /maxOutputTokens/);
  }
  assert.deepEqual(validateCompiledCampaignPlan(first), first);
  const changed = compile({ ...value, agents: [{ ...selection, providerRoute: 'another-provider' }] });
  assert.notEqual(first.contentSha256, changed.contentSha256);
  assert.notEqual(campaignComparisonKey(first.attempts[0]!), campaignComparisonKey(changed.attempts[0]!));
  const directory = mkdtempSync(join(tmpdir(), 'stack-bench-provider-settings-'));
  try {
    const path = join(directory, 'plan.json');
    writeArtifact(path, { kind: 'campaign_plan', id: first.id, payload: first });
    const argv = attemptArgv(first, first.attempts[0]!, join(directory, 'out'), 0, path);
    const parsed = parseBenchArguments(['node', ...argv]);
    assert.equal(parsed.providerRoute, selection.providerRoute);
    assert.equal(parsed.maxOutputTokens, selection.maxOutputTokens);
    assert.throws(() => parseBenchArguments(['node', ...argv, '--provider-route', 'other']),
      /campaign|cannot/);
    const attemptIndex = argv.indexOf('--campaign-attempt-id') + 1;
    assert.throws(() => parseBenchArguments(['node',
      ...argv.map((item, index) => index === attemptIndex ? 'unknown-attempt' : item)]),
    /--campaign-attempt-id is not in the compiled campaign plan/);
  } finally { rmSync(directory, { recursive: true, force: true }); }
  assert.throws(() => validateCampaignDefinition({ ...value,
    agents: [{ ...selection, providerRoute: undefined }] }), /providerRoute/);
  assert.throws(() => validateCampaignDefinition({ ...value,
    agents: [{ ...selection, providerRoute: 'openai,other' }] }), /providerRoute/);
  assert.throws(() => validateCampaignDefinition({ ...value,
    agents: [{ ...selection, adapter: 'codex' }] }), /providerRoute/);
});
