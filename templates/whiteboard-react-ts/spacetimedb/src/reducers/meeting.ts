import { ScheduleAt, Timestamp } from 'spacetimedb';
import { SenderError, t } from 'spacetimedb/server';
import { actOnBoard } from '../board/access';
import { handlerOf } from '../items';
import { TIMER_LONGEST, TIMER_STEP, VOTES_EACH } from '../limits';
import spacetimedb, { timerAlarm, type Ctx } from '../schema';

/** Runs the board's timer until `endsAt`, replacing any alarm it had. */
const runTimer = (ctx: Ctx, boardId: bigint, endsAt: bigint) => {
  if (endsAt - ctx.timestamp.microsSinceUnixEpoch > TIMER_LONGEST)
    throw new SenderError('Timers run an hour at most');
  ctx.db.timer.boardId.delete(boardId);
  ctx.db.timer.insert({ boardId, endsAt: new Timestamp(endsAt), done: false });
  ctx.db.timerAlarm.boardId.delete(boardId);
  ctx.db.timerAlarm.insert({
    scheduledId: 0n,
    scheduledAt: ScheduleAt.time(endsAt),
    boardId,
  });
};

/** Anyone on the board may start, extend or stop the timer. */
export const startTimer = spacetimedb.reducer(
  { seconds: t.u32() },
  (ctx, { seconds }) => {
    const me = actOnBoard(ctx);
    if (seconds < 1) throw new SenderError('Timers run a second at least');
    const micros = BigInt(seconds) * 1_000_000n;
    runTimer(ctx, me.boardId, ctx.timestamp.microsSinceUnixEpoch + micros);
  }
);

/** A finished timer starts again from now. */
export const extendTimer = spacetimedb.reducer(ctx => {
  const me = actOnBoard(ctx);
  const row = ctx.db.timer.boardId.find(me.boardId);
  if (!row) throw new SenderError('No timer is running');
  const from = row.done
    ? ctx.timestamp.microsSinceUnixEpoch
    : row.endsAt.microsSinceUnixEpoch;
  runTimer(ctx, me.boardId, from + TIMER_STEP);
});

export const stopTimer = spacetimedb.reducer(ctx => {
  const me = actOnBoard(ctx);
  ctx.db.timer.boardId.delete(me.boardId);
  ctx.db.timerAlarm.boardId.delete(me.boardId);
});

/** Marks the timer done, so every tab ends it at the same moment. */
export const ringTimer = spacetimedb.reducer(
  { onSchedule: timerAlarm },
  { alarm: timerAlarm.rowType },
  (ctx, { alarm }) => {
    if (!ctx.senderAuth.isInternal)
      throw new SenderError('Only the scheduler rings timers');
    const row = ctx.db.timer.boardId.find(alarm.boardId);
    // A stopped or extended timer leaves nothing for an old alarm to ring.
    if (
      !row ||
      row.done ||
      row.endsAt.microsSinceUnixEpoch > ctx.timestamp.microsSinceUnixEpoch
    )
      return;
    ctx.db.timer.boardId.update({ ...row, done: true });
  }
);

const myVotes = (ctx: Ctx, boardId: bigint) =>
  [...ctx.db.vote.identity.filter(ctx.sender)].filter(
    v => v.boardId === boardId
  );

const openRound = (ctx: Ctx, boardId: bigint) => {
  const round = ctx.db.voteRound.boardId.find(boardId);
  if (!round?.open) throw new SenderError('No vote is open');
  return round;
};

const clearVotes = (ctx: Ctx, boardId: bigint) => {
  ctx.db.vote.boardId.delete(boardId);
  ctx.db.voteResult.boardId.delete(boardId);
};

/** Opens a round, clearing the last one. Anyone on the board may run one. */
export const startVoting = spacetimedb.reducer(
  { votesEach: t.u8() },
  (ctx, { votesEach }) => {
    const me = actOnBoard(ctx);
    if (votesEach < 1 || votesEach > VOTES_EACH)
      throw new SenderError(`A round gives 1 to ${VOTES_EACH} votes each`);
    clearVotes(ctx, me.boardId);
    ctx.db.voteRound.boardId.delete(me.boardId);
    ctx.db.voteRound.insert({ boardId: me.boardId, votesEach, open: true });
  }
);

/** One vote on an item. A person may put several on one item. */
export const castVote = spacetimedb.reducer(
  { itemId: t.u64() },
  (ctx, { itemId }) => {
    const me = actOnBoard(ctx);
    const round = openRound(ctx, me.boardId);
    const item = ctx.db.item.id.find(itemId);
    if (item?.boardId !== me.boardId) throw new SenderError('No such item');
    if (!handlerOf(item.kind).votable)
      throw new SenderError('That item takes no votes');
    if (myVotes(ctx, me.boardId).length >= round.votesEach)
      throw new SenderError('No votes left');
    ctx.db.vote.insert({
      id: 0n,
      boardId: me.boardId,
      itemId,
      identity: ctx.sender,
    });
  }
);

export const retractVote = spacetimedb.reducer(
  { itemId: t.u64() },
  (ctx, { itemId }) => {
    const me = actOnBoard(ctx);
    openRound(ctx, me.boardId);
    const mine = myVotes(ctx, me.boardId).find(v => v.itemId === itemId);
    if (!mine) throw new SenderError('You have no vote there');
    ctx.db.vote.id.delete(mine.id);
  }
);

/** Closes the round and shows the counts. */
export const endVoting = spacetimedb.reducer(ctx => {
  const me = actOnBoard(ctx);
  const round = openRound(ctx, me.boardId);
  const counts = new Map<bigint, number>();
  for (const v of ctx.db.vote.boardId.filter(me.boardId))
    counts.set(v.itemId, (counts.get(v.itemId) ?? 0) + 1);
  ctx.db.vote.boardId.delete(me.boardId);
  for (const [itemId, count] of counts)
    ctx.db.voteResult.insert({ itemId, boardId: me.boardId, count });
  ctx.db.voteRound.boardId.update({ ...round, open: false });
});

export const clearVoting = spacetimedb.reducer(ctx => {
  const me = actOnBoard(ctx);
  clearVotes(ctx, me.boardId);
  ctx.db.voteRound.boardId.delete(me.boardId);
});
