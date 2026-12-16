import type { Identity, Infer } from 'spacetimedb';
import {
  ScheduleAt,
  SenderError,
  t,
  type InferSchema,
  type ReducerCtx,
} from 'spacetimedb/server';
import { attendance, reaction, roomActivity } from './presenceSchema';
import { scheduleExpiry } from './retention';
import spacetime, { type poll } from './schema';

const roomCode = { code: t.string() };
const reactionKinds = new Set(['heart', 'fire', 'clap', 'wow']);
const reactionCooldownMicros = 800_000n;
const reactionLifetimeMicros = 5_000_000n;
const maxRoomReactions = 128;

type Context = ReducerCtx<InferSchema<typeof spacetime>>;

export function isOnline(db: Context['db'], code: string, attendee: Identity) {
  return !db.attendance.byRoomAttendee.filter([code, attendee]).next().done;
}

type Activity = Infer<typeof roomActivity.rowType>;

// Reopening a poll and upgrading an older room both need one participation count.
export function activitySnapshot(
  db: Context['db'],
  code: string,
  current?: Infer<typeof poll.rowType>
): Activity {
  const online = new Set<string>();
  for (const { attendee } of db.attendance.code.filter(code)) {
    online.add(attendee.toHexString());
  }
  let voted = 0;
  if (current?.total && online.size) {
    for (const { voter } of db.pollVote.pollId.filter(current.id)) {
      if (online.has(voter.toHexString())) voted++;
    }
  }
  return {
    code,
    online: online.size,
    pollId: current?.id,
    voted,
    counts: current?.counts ?? [],
    total: current?.total ?? 0,
  };
}

// Migrate a room on first use, before changing its connections or ballots.
export function activityFor(db: Context['db'], code: string) {
  const activity = db.roomActivity.code.find(code);
  if (activity) return activity;

  const current = db.poll.byRoomAndOpen.filter([code, true]).next().value;
  const row = db.roomActivity.insert(activitySnapshot(db, code, current));
  if (current) db.poll.id.update({ ...current, counts: [], total: 0 });
  return row;
}

// Called before adding a tab or after removing it. Only the first or last tab counts.
function changeAttendance(
  db: Context['db'],
  activity: Activity,
  attendee: Identity,
  delta: 1 | -1
) {
  const { code, pollId } = activity;
  if (isOnline(db, code, attendee)) return;
  const voted =
    pollId !== undefined &&
    !db.pollVote.byRoomVoterAndPoll.filter([code, attendee, pollId]).next()
      .done;
  db.roomActivity.code.update({
    ...activity,
    online: activity.online + delta,
    voted: activity.voted + (voted ? delta : 0),
  });
}

function removeTab(ctx: Context, tab: Infer<typeof attendance.rowType>) {
  const { db } = ctx;
  const activity = activityFor(db, tab.code);
  db.attendance.connectionId.delete(tab.connectionId);
  changeAttendance(db, activity, tab.attendee, -1);
  if (db.attendance.code.filter(tab.code).next().done)
    scheduleExpiry(ctx, tab.code);
}

export const joinRoom = spacetime.reducer(roomCode, (ctx, { code }) => {
  const { connectionId, db, sender } = ctx;
  if (!connectionId) throw new SenderError('Connect to join a room.');
  if (!db.room.code.find(code)) throw new SenderError('Room not found.');

  const current = db.attendance.connectionId.find(connectionId);
  if (current?.code === code && current.attendee.isEqual(sender)) {
    activityFor(db, code);
    return;
  }
  if (current) removeTab(ctx, current);
  const activity = activityFor(db, code);
  if (activity.online === 0) db.roomExpiry.code.delete(code);
  changeAttendance(db, activity, sender, 1);
  db.attendance.insert({ connectionId, code, attendee: sender });
});

function leave(ctx: Context, code?: string) {
  const { connectionId, db, sender } = ctx;
  if (!connectionId) return;
  const tab = db.attendance.connectionId.find(connectionId);
  if (
    tab?.attendee.isEqual(sender) &&
    (code === undefined || tab.code === code)
  ) {
    removeTab(ctx, tab);
  }
}

export const leaveRoom = spacetime.reducer(roomCode, (ctx, { code }) =>
  leave(ctx, code)
);
export const onDisconnect = spacetime.clientDisconnected(ctx => leave(ctx));

export const roomAttendance = spacetime.anonymousView(
  { name: 'room_attendance', public: true },
  roomCode,
  t.array(roomActivity.rowType),
  (ctx, { code }) => ctx.from.roomActivity.where(row => row.code.eq(code))
);

export const react = spacetime.reducer(
  { ...roomCode, kind: t.string() },
  (ctx, { code, kind }) => {
    const { connectionId, db, sender, timestamp } = ctx;
    if (!reactionKinds.has(kind)) throw new SenderError('Unknown reaction.');
    const current =
      connectionId && db.attendance.connectionId.find(connectionId);
    if (current?.code !== code || !current.attendee.isEqual(sender)) {
      throw new SenderError('Join the room to react.');
    }

    const now = timestamp.microsSinceUnixEpoch;
    for (const { sentAt } of db.reaction.sender.filter(sender)) {
      if (now - sentAt.microsSinceUnixEpoch < reactionCooldownMicros) {
        throw new SenderError('Wait before sending another reaction.');
      }
    }

    let count = 0;
    for (const _reaction of db.reaction.code.filter(code)) {
      if (++count >= maxRoomReactions) {
        throw new SenderError('The room is receiving too many reactions.');
      }
    }

    db.reaction.insert({
      id: 0n,
      code,
      sender,
      kind,
      sentAt: timestamp,
      scheduledAt: ScheduleAt.time(now + reactionLifetimeMicros),
    });
  }
);

export const expireReaction = spacetime.reducer(
  { onSchedule: reaction },
  { expired: reaction.rowType },
  ctx => {
    if (!ctx.senderAuth.isInternal) {
      throw new SenderError('Only the scheduler can expire reactions.');
    }
    // SpacetimeDB removes one-shot schedule rows when they run.
  }
);

export const roomReactions = spacetime.anonymousView(
  { name: 'room_reactions', public: true },
  roomCode,
  t.array(
    t.row('RoomReaction', {
      id: t.u64(),
      code: t.string(),
      kind: t.string(),
      sentAt: t.timestamp(),
    })
  ),
  ({ db }, { code }) =>
    Array.from(db.reaction.code.filter(code), ({ id, kind, sentAt }) => ({
      id,
      code,
      kind,
      sentAt,
    }))
);
