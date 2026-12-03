import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { seedPlans } from '../appliance/seed-plans.js';
import { prepareStateVolume, writeStateSecret } from '../appliance/state-volume.js';
import { DATABASE_IMAGES } from '../src/stacks/database-containers.js';
import { stackReleaseImages } from '../src/stacks/stack-identities.js';
import { STACK_BENCH_ROOT } from '../src/package-root.js';
import { compileCampaignFile } from '../src/campaigns/campaign-compiler.js';

test('setup uses the daemon volume path and exact local images without disclosing secrets', () => {
  const calls: readonly string[][] = [];
  const root = '/var/lib/docker/volumes/stack-bench-state/_data';
  const id = `sha256:${'a'.repeat(64)}`;
  const env = prepareStateVolume({}, args => {
    (calls as string[][]).push([...args]);
    if (args[0] === 'version') return 'linux';
    if (args[0] === 'image') return id;
    if (args[0] === 'volume' && args[1] === 'inspect') return root;
    return '';
  });
  assert.match(env, new RegExp(`STACK_BENCH_STATE_ROOT=${root}`));
  assert.match(env, new RegExp(`STACK_BENCH_CONTROLLER_IMAGE=${id}`));
  const initialization = calls.find(args => args[0] === 'run');
  assert(initialization?.includes(`type=volume,source=stack-bench-state,target=${root}`));
  assert.doesNotMatch(env, /ANTHROPIC_API_KEY=|CLAUDE_CODE_OAUTH_TOKEN=/);
  assert.equal(calls.filter(args => args[0] === 'pull').length, 0, 'installed exact images need no pull');
  assert.throws(() => prepareStateVolume({}, () => 'windows'), /Linux containers/);
});

test('setup removes unattached dependency volumes from other images and nothing else', () => {
  const id = `sha256:${'a'.repeat(64)}`;
  const current = `stack-bench-release-deps-${'a'.repeat(12)}`;
  const stale = `stack-bench-release-deps-${'b'.repeat(12)}`;
  const claimed = `stack-bench-release-deps-${'c'.repeat(12)}`;
  const removed: string[] = [];
  const env = prepareStateVolume({}, args => {
    if (args[0] === 'version') return 'linux';
    if (args[0] === 'image') return id;
    if (args[0] === 'volume' && args[1] === 'inspect') return '/state';
    if (args[0] === 'volume' && args[1] === 'ls') {
      return [current, stale, claimed, 'stack-bench-release-deps', 'stack-bench-state',
        'stack-bench-agy-login', 'stack-bench-appliance-pgdata', ''].join('\n');
    }
    if (args[0] === 'volume' && args[1] === 'rm') {
      if (args[2] === claimed) throw new Error('volume is in use');
      removed.push(args[2]!);
    }
    return '';
  });
  assert.deepEqual(removed, [stale]);
  assert.match(env, new RegExp(`STACK_BENCH_RELEASE_DEPS_VOLUME=${current}`));
});

test('setup installs the starter plans and never rebinds a plan or preset bound to images', () => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-setup-'));
  const controller = `sha256:${'a'.repeat(64)}`;
  const build = `sha256:${'b'.repeat(64)}`;
  const stacks = ['spacetime', 'convex', 'supabase', 'postgres', 'mongodb'];
  try {
    seedPlans(root, controller, build);
    for (const name of ['demo.json', 'reference-check.json', 'ecommerce-progression.json']) {
      const installed = readFileSync(join(root, 'results/plans', name), 'utf8');
      assert.equal(installed, readFileSync(join(STACK_BENCH_ROOT, 'appliance/plans', name), 'utf8'));
      assert.equal(JSON.parse(installed).mode.id, 'dependency');
    }
    const paidPath = join(root, 'results/plans/paid-l1.json');
    const paid = JSON.parse(readFileSync(paidPath, 'utf8'));
    assert.deepEqual(paid.stacks.map((stack: { id: string }) => stack.id), stacks);
    assert.equal(paid.budgets.maxCostUsdPerAttempt, 10);
    assert.equal(paid.runtime.controllerImage, controller);
    assert.equal(paid.runtime.buildImage, build);
    const compiled = compileCampaignFile(paidPath);
    assert.equal(compiled.state, 'frozen');
    assert.deepEqual(compiled.definition.runtime, paid.runtime);
    const bound = new Map([[paidPath, readFileSync(paidPath, 'utf8')]]);
    for (const id of ['ecommerce-progressive-l3', 'ecommerce-progressive', 'ecommerce-single-build']) {
      const path = join(root, 'results/run-presets', `${id}.json`);
      bound.set(path, readFileSync(path, 'utf8'));
      const preset = JSON.parse(bound.get(path)!);
      assert.equal(preset.runtime.controllerImage, controller);
      assert.equal(preset.runtime.buildImage, build);
      assert.equal(preset.agents[0].adapter, 'claude-code');
      assert.equal(preset.repair.budget.total, 0);
      assert.equal(preset.conditions.length, 4);
      assert.equal(preset.mode.id, 'dependency');
      assert.equal(preset.mode.workSelection, id === 'ecommerce-single-build' ? 'all-at-once' : 'progressive');
      assert.deepEqual(preset.budgets, { attemptTimeoutMinutes: 240, maxCostUsdPerAttempt: 50 });
      assert.equal(preset.parallelism, preset.stacks.length);
      if (id !== 'ecommerce-progressive') {
        assert.deepEqual(preset.levels, [1, 2, 3]);
        assert.deepEqual(preset.stacks.map((stack: { id: string }) => stack.id), stacks);
      }
    }
    const leaderboardPath = join(root, 'results/run-presets/stackbench-1-2.json');
    bound.set(leaderboardPath, readFileSync(leaderboardPath, 'utf8'));
    const leaderboard = JSON.parse(bound.get(leaderboardPath)!);
    assert.equal(leaderboard.runtime.controllerImage, controller);
    assert.deepEqual(leaderboard.budgets, { attemptTimeoutMinutes: 240, maxCostUsdPerAttempt: 100 });
    assert.equal(compileCampaignFile(leaderboardPath).state, 'frozen');
    writeFileSync(join(root, 'results/plans/demo.json'), '{}');
    seedPlans(root, `sha256:${'c'.repeat(64)}`, build);
    for (const [path, bytes] of bound) assert.equal(readFileSync(path, 'utf8'), bytes, path);
    assert.notEqual(readFileSync(join(root, 'results/plans/demo.json'), 'utf8'), '{}', 'setup refreshes its drafts');
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test('setup pulls each absent pinned native backend image before state initialization', () => {
  const pinned = [...Object.values(DATABASE_IMAGES), ...stackReleaseImages().map(image => image.reference)];
  assert(pinned.some(reference => reference.startsWith('supabase/postgres@sha256:')));
  const missing = new Set(pinned);
  const pulls: string[][] = [];
  prepareStateVolume({}, args => {
    if (args[0] === 'version') return 'linux';
    if (args[0] === 'image') {
      if (missing.has(args.at(-1)!)) throw new Error('No such image');
      return `sha256:${'a'.repeat(64)}`;
    }
    if (args[0] === 'pull') {
      pulls.push([...args]);
      missing.delete(args.at(-1)!);
    }
    if (args[0] === 'volume' && args[1] === 'inspect') return '/var/lib/docker/volumes/stack-bench-state/_data';
    if (args[0] === 'run') assert.equal(missing.size, 0);
    return '';
  });
  assert.deepEqual(pulls, pinned.map(reference => ['pull', '--platform', 'linux/amd64', reference]));
});

test('a failed native image pull stops setup before it initializes shared state', () => {
  const calls: readonly string[][] = [];
  assert.throws(() => prepareStateVolume({}, args => {
    (calls as string[][]).push([...args]);
    if (args[0] === 'version') return 'linux';
    if (args[0] === 'image' && args.at(-1) === DATABASE_IMAGES.postgres) throw new Error('No such image');
    if (args[0] === 'image') return `sha256:${'a'.repeat(64)}`;
    if (args[0] === 'pull') throw new Error('registry unavailable');
    return '';
  }), /registry unavailable/);
  assert.equal(calls.some(args => ['run', 'volume'].includes(args[0]!)), false);
});

test('secret input is restricted to named private files and never needs a shell argument value', () => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-secret-'));
  try {
    assert.throws(() => writeStateSecret('../other', 'secret', root), /secret name/);
    assert.throws(() => writeStateSecret('anthropic_api_key', 'a\nb', root), /one non-empty line/);
    assert.throws(() => writeStateSecret('codex_auth', '{invalid', root), /valid JSON/);
    assert.throws(() => writeStateSecret('codex_auth', '{"OPENAI_API_KEY":"test-key"}', root), /ChatGPT account sign-in/);
    writeStateSecret('codex_auth', '{\n  "auth_mode": "chatgpt",\n  "tokens": {"access_token": "t", "account_id": "a"}\n}', root);
    assert.equal(readFileSync(join(root, 'secrets', 'codex_auth'), 'utf8'),
      '{"auth_mode":"chatgpt","tokens":{"access_token":"t","account_id":"a"}}\n');
    writeStateSecret('openrouter_api_key', 'test-openrouter', root);
    assert.equal(readFileSync(join(root, 'secrets', 'openrouter_api_key'), 'utf8'), 'test-openrouter\n');
    writeStateSecret('openai_api_key', 'test-openai', root);
    assert.equal(readFileSync(join(root, 'secrets', 'openai_api_key'), 'utf8'), 'test-openai\n');
    writeStateSecret('anthropic_api_key', '  test-key\n', root);
    const path = join(root, 'secrets', 'anthropic_api_key');
    assert.equal(readFileSync(path, 'utf8'), 'test-key\n');
    if (process.platform !== 'win32') assert.equal(statSync(path).mode & 0o777, 0o600);
  } finally { rmSync(root, { recursive: true, force: true }); }
});
