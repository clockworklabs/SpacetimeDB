import { ScheduleAt } from 'spacetimedb';
import {
  SenderError,
  type InferSchema,
  type ReducerCtx,
} from 'spacetimedb/server';
import { ROOM_RETENTION_MICROS } from './limits';
import spacetime, { roomExpiry } from './schema';

type Context = ReducerCtx<InferSchema<typeof spacetime>>;

// Empty rooms have one timer. A room with participants has none.
export function scheduleExpiry(ctx: Context, code: string) {
  ctx.db.roomExpiry.insert({
    scheduledId: 0n,
    scheduledAt: ScheduleAt.time(
      ctx.timestamp.microsSinceUnixEpoch + ROOM_RETENTION_MICROS
    ),
    code,
  });
}

export const expireRoom = spacetime.reducer(
  { onSchedule: roomExpiry },
  { timer: roomExpiry.rowType },
  (ctx, { timer }) => {
    if (!ctx.senderAuth.isInternal)
      throw new SenderError('Only the scheduler can expire a room.');
    const { db } = ctx;
    const { code } = timer;
    const current = db.roomExpiry.code.find(code);
    if (
      current?.scheduledId !== timer.scheduledId ||
      current.scheduledAt.tag !== 'Time' ||
      current.scheduledAt.value.microsSinceUnixEpoch >
        ctx.timestamp.microsSinceUnixEpoch ||
      !db.attendance.code.filter(code).next().done
    )
      return;

    const open = db.poll.byRoomAndOpen.filter([code, true]).next().value;
    if (open) db.pollCloseTimer.pollId.delete(open.id);
    db.reaction.code.delete(code);
    db.pollVote.code.delete(code);
    db.questionUpvote.code.delete(code);
    db.poll.code.delete(code);
    db.draft.code.delete(code);
    db.question.code.delete(code);
    db.roomActivity.code.delete(code);
    db.room.code.delete(code);
  }
);
