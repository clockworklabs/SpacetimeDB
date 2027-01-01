import assert from 'node:assert/strict';
import test from 'node:test';
import { RunSelection } from '../example/src/selection.js';

test('a tab recognizes its command when the procedure reply is lost', async () => {
  const tab = new RunSelection();
  let key = '';
  await assert.rejects(
    tab.submit(1n, 'print(1)', async args => {
      key = args.requestKey;
      throw Error('lost');
    }),
    /lost/
  );
  assert.equal(
    tab.confirm({ id: 1n, sandboxId: 1n, requestKey: 'other-tab' }),
    false
  );
  assert.equal(tab.confirm({ id: 2n, sandboxId: 1n, requestKey: key }), true);
  assert.equal(tab.selected, 2n);
  await tab.submit(1n, 'print(1)', async args => {
    assert.notEqual(args.requestKey, key);
    tab.confirm({ ...args, id: 3n });
    throw Error('lost');
  });
  assert.equal(tab.selected, 3n);
});
