import assert from 'node:assert/strict';
import test from 'node:test';
import { resultLabel } from '../example/src/result.js';

const run = (fields: object) =>
  ({
    id: 1n,
    sandboxId: 1n,
    requestKey: 'key',
    finished: false,
    hasOutput: false,
    cancelRequested: false,
    ...fields,
  }) as Parameters<typeof resultLabel>[0];

test('an unfinished command shows its error', () => {
  const state = { tag: 'Queued' };
  assert.equal(resultLabel(run({ state }), false), 'Queued');
  assert.equal(
    resultLabel(run({ state, error: 'daytona.untrusted_toolbox' }), false),
    'Queued: daytona.untrusted_toolbox'
  );
});

test('a finished command says when its output was shortened', () => {
  const failed = run({ state: { tag: 'Failed' }, finished: true, exitCode: 1 });
  assert.equal(resultLabel(failed, false), 'Exit code 1');
  assert.equal(resultLabel(failed, true), 'Exit code 1, output shortened');
  const succeeded = run({ state: { tag: 'Succeeded' }, finished: true });
  assert.equal(resultLabel(succeeded, true), 'Output shortened');
});
