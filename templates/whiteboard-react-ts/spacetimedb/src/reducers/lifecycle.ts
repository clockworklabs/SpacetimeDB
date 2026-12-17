import { ScheduleAt } from 'spacetimedb';
import { presenceOf } from '../board/access';
import { disconnectPresence } from '../board/presence';
import { SWEEP_INTERVAL } from '../limits';
import spacetimedb from '../schema';

export const init = spacetimedb.init(ctx => {
  ctx.db.sweepTimer.insert({
    scheduledId: 0n,
    scheduledAt: ScheduleAt.interval(SWEEP_INTERVAL),
  });
});

export const clientDisconnected = spacetimedb.clientDisconnected(ctx => {
  const me = presenceOf(ctx);
  if (me) disconnectPresence(ctx, me.id);
});
