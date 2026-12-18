import assert from 'node:assert/strict';
import test from 'node:test';
import { startConfiguration } from '../appliance/start.js';

test('start saves only the setup environment and starts only the dashboard', () => {
  const config = startConfiguration(`STACK_BENCH_CONTROLLER_IMAGE=sha256:${'a'.repeat(64)}\n`
    + 'STACK_BENCH_STATE_ROOT=/var/lib/docker/volumes/stack-bench-state/_data\n'
    + 'STACK_BENCH_RELEASE_MANIFEST=\n'
    + 'STACK_BENCH_RELEASE_DEPS_VOLUME=stack-bench-release-deps-aaaaaaaaaaaa\n'
    + 'STACK_BENCH_BUILD_IMAGE=example=value\n', { UNRELATED_SECRET: 'not-saved' });
  assert.equal(config.env.STACK_BENCH_BUILD_IMAGE, 'example=value');
  assert.equal(config.env.UNRELATED_SECRET, 'not-saved');
  assert.doesNotMatch(config.savedEnvironment, /not-saved|UNRELATED_SECRET/);
  assert.match(config.savedEnvironment, /^STACK_BENCH_RELEASE_MANIFEST=$/m);
  assert.equal(config.env.STACK_BENCH_RELEASE_DEPS_VOLUME, 'stack-bench-release-deps-aaaaaaaaaaaa');
  assert.match(config.savedEnvironment, /^STACK_BENCH_RELEASE_DEPS_VOLUME=stack-bench-release-deps-aaaaaaaaaaaa$/m);
  assert.deepEqual(config.dashboard.slice(-5), ['--profile', 'dashboard', 'up', '-d', 'dashboard']);
});

test('start refuses a malformed setup environment', () => {
  assert.throws(() => startConfiguration('invalid\n', {}), /environment/);
});
