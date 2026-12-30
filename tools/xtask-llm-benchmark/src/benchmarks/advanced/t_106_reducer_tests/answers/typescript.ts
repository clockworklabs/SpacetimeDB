import { ConnectionId, type Identity } from 'spacetimedb';
import { TestAuth, createModuleTestHarness } from 'spacetimedb/server/test-utils';
import db, * as mod from './module';

export function check() {
  const test = createModuleTestHarness(db, mod);
  const auth = (sub: string, id: bigint) => TestAuth.fromJwtPayload(
    JSON.stringify({ iss: 'test', sub }), new ConnectionId(id));
  let owner: Identity;
  const verify = (text: string) => {
    const row = test.db.note.id.find(7);
    if (!row || row.text !== text || !row.owner.isEqual(owner)) throw Error('wrong note');
  };
  for (const text of ['one', 'two']) {
    test.withReducerTx(auth('alice', 1n), ctx => {
      owner = ctx.sender;
      mod.save(ctx, { id: 7, text });
    });
    verify(text);
  }
  let rejected = false;
  try {
    test.withReducerTx(auth('bob', 2n), ctx => mod.save(ctx, { id: 7, text: 'bad' }));
  } catch { rejected = true; }
  if (!rejected) throw Error('accepted foreign edit');
  verify('two');
}
