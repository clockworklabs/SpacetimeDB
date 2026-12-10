import { SenderError, t } from 'spacetimedb/server';
import { actOnBoard } from '../board/access';
import * as meeting from '../board/meeting';
import { handlerOf } from '../items';
import { TIMER_STEP, VOTES_EACH } from '../limits';
import spacetimedb, { timerAlarm } from '../schema';

/** Anyone on the board may start, extend or stop the timer. */
export const startTimer = spacetimedb.reducer(
  { seconds: t.u32() },
  (ctx, { seconds }) => {
    const me = actOnBoard(ctx);
    if (seconds < 1) throw new SenderError('Timers run a second at least');
    const micros = BigInt(seconds) * 1_000_000n;
    meeting.runTimer(
      ctx,
      me.boardId,
      ctx.timestamp.microsSinceUnixEpoch + micros
    );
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
  meeting.runTimer(ctx, me.boardId, from + TIMER_STEP);
});

export const stopTimer = spacetimedb.reducer(ctx => {
  meeting.clearTimer(ctx, actOnBoard(ctx).boardId);
});

export const ringTimer = spacetimedb.reducer(
  { onSchedule: timerAlarm },
  { alarm: timerAlarm.rowType },
  (ctx, { alarm }) => {
    if (!ctx.senderAuth.isInternal)
      throw new SenderError('Only the scheduler rings timers');
    meeting.ringTimer(ctx, alarm.boardId);
  }
);

/** Opens a round, clearing the last one. Anyone on the board may run one. */
export const startVoting = spacetimedb.reducer(
  { votesEach: t.u8() },
  (ctx, { votesEach }) => {
    const me = actOnBoard(ctx);
    if (votesEach < 1 || votesEach > VOTES_EACH)
      throw new SenderError(`A round gives 1 to ${VOTES_EACH} votes each`);
    meeting.clearVoting(ctx, me.boardId);
    ctx.db.voteRound.insert({ boardId: me.boardId, votesEach, open: true });
  }
);

/** One vote on an item. A person may put several on one item. */
export const castVote = spacetimedb.reducer(
  { itemId: t.u64() },
  (ctx, { itemId }) => {
    const me = actOnBoard(ctx);
    const round = meeting.openRound(ctx, me.boardId);
    const item = ctx.db.item.id.find(itemId);
    if (item?.boardId !== me.boardId) throw new SenderError('No such item');
    if (!handlerOf(item.kind).votable)
      throw new SenderError('That item takes no votes');
    if (meeting.myVotes(ctx, me.boardId).length >= round.votesEach)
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
    meeting.openRound(ctx, me.boardId);
    const mine = meeting
      .myVotes(ctx, me.boardId)
      .find(v => v.itemId === itemId);
    if (!mine) throw new SenderError('You have no vote there');
    ctx.db.vote.id.delete(mine.id);
  }
);

/** Closes the round and shows the counts. */
export const endVoting = spacetimedb.reducer(ctx => {
  meeting.closeRound(ctx, actOnBoard(ctx).boardId);
});

export const clearVoting = spacetimedb.reducer(ctx => {
  meeting.clearVoting(ctx, actOnBoard(ctx).boardId);
});
