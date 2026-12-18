import { ScheduleAt, Timestamp } from 'spacetimedb';
import type { Ctx, TimerKindTag } from '../schema';

export function secondsFromNow(ctx: Ctx, seconds: number) {
  return new Timestamp(
    ctx.timestamp.microsSinceUnixEpoch + BigInt(Math.round(seconds * 1e6))
  );
}

export function schedule(
  ctx: Ctx,
  gameId: bigint,
  turn: number,
  kind: TimerKindTag,
  seconds: number
) {
  ctx.db.gameTimer.insert({
    scheduledId: 0n,
    scheduledAt: ScheduleAt.time(
      secondsFromNow(ctx, seconds).microsSinceUnixEpoch
    ),
    gameId,
    turn,
    kind: { tag: kind },
  });
}
