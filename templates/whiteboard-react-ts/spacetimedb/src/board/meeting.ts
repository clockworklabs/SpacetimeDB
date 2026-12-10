import { ScheduleAt, Timestamp } from 'spacetimedb';
import { SenderError } from 'spacetimedb/server';
import { TIMER_LONGEST } from '../limits';
import type { Ctx } from '../schema';

/** Runs the board's timer until `endsAt`, replacing any alarm it had. */
export const runTimer = (ctx: Ctx, boardId: bigint, endsAt: bigint) => {
  if (endsAt - ctx.timestamp.microsSinceUnixEpoch > TIMER_LONGEST)
    throw new SenderError('Timers run an hour at most');
  clearTimer(ctx, boardId);
  ctx.db.timer.insert({ boardId, endsAt: new Timestamp(endsAt), done: false });
  ctx.db.timerAlarm.insert({
    scheduledId: 0n,
    scheduledAt: ScheduleAt.time(endsAt),
    boardId,
  });
};

/** Marks the timer done, so every tab ends it at the same moment. */
export const ringTimer = (ctx: Ctx, boardId: bigint) => {
  const row = ctx.db.timer.boardId.find(boardId);
  // A stopped or extended timer leaves nothing for an old alarm to ring.
  if (
    !row ||
    row.done ||
    row.endsAt.microsSinceUnixEpoch > ctx.timestamp.microsSinceUnixEpoch
  )
    return;
  ctx.db.timer.boardId.update({ ...row, done: true });
};

export const clearTimer = (ctx: Ctx, boardId: bigint) => {
  ctx.db.timer.boardId.delete(boardId);
  ctx.db.timerAlarm.boardId.delete(boardId);
};

export const myVotes = (ctx: Ctx, boardId: bigint) =>
  [...ctx.db.vote.identity.filter(ctx.sender)].filter(
    v => v.boardId === boardId
  );

export const openRound = (ctx: Ctx, boardId: bigint) => {
  const round = ctx.db.voteRound.boardId.find(boardId);
  if (!round?.open) throw new SenderError('No vote is open');
  return round;
};

/** Closes the open round and stores its counts. */
export const closeRound = (ctx: Ctx, boardId: bigint) => {
  const round = openRound(ctx, boardId);
  const counts = new Map<bigint, number>();
  for (const v of ctx.db.vote.boardId.filter(boardId))
    counts.set(v.itemId, (counts.get(v.itemId) ?? 0) + 1);
  ctx.db.vote.boardId.delete(boardId);
  for (const [itemId, count] of counts)
    ctx.db.voteResult.insert({ itemId, boardId, count });
  ctx.db.voteRound.boardId.update({ ...round, open: false });
};

export const clearVoting = (ctx: Ctx, boardId: bigint) => {
  ctx.db.vote.boardId.delete(boardId);
  ctx.db.voteResult.boardId.delete(boardId);
  ctx.db.voteRound.boardId.delete(boardId);
};
