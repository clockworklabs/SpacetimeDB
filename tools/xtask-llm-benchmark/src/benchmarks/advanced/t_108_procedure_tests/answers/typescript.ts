import { TestAuth, createModuleTestHarness } from 'spacetimedb/server/test-utils';
import db, * as mod from './module';

export function check() {
  for (const code of [200, 503, null]) {
    const test = createModuleTestHarness(db, mod);
    const requests: string[] = [];
    const ctx = test.procedureContextBuilder(TestAuth.internal()).http((_, req) => {
      requests.push(req.uri);
      if (code === null) throw Error('offline');
      return { code, headers: { entries: [] }, version: { tag: 'Http11' }, body: '' };
    }).build();
    mod.probe(ctx, {});
    if (requests.length !== 1 || requests[0] !== 'https://example.invalid/status') throw Error('wrong request');
    if (test.db.failure.count() !== (code === 200 ? 0n : 1n)) throw Error('wrong failure count');
  }
}
