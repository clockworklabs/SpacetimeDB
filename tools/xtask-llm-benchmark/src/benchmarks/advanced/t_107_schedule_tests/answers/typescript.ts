import { ScheduleAt, Timestamp } from 'spacetimedb';
import { TestAuth, createModuleTestHarness } from 'spacetimedb/server/test-utils';
import db, * as mod from './module';

export function check() {
  const test = createModuleTestHarness(db, mod);
  const deadline = new Timestamp(100n);
  for (const id of [1, 2]) {
    test.db.reservation.insert({ id, deadline, cancelled: id === 2, expired: false });
  }
  const timer = { scheduledId: 1n, scheduledAt: ScheduleAt.interval(1n) };
  for (const now of [99n, 100n, 101n]) {
    test.clock.set(new Timestamp(now));
    test.withReducerTx(TestAuth.internal(), ctx => mod.expire(ctx, { timer }));
    if (test.db.reservation.id.find(1)?.expired !== (now >= 100n)) throw Error('wrong expiry');
    if (test.db.reservation.id.find(2)?.expired !== false) throw Error('cancelled');
  }
}
