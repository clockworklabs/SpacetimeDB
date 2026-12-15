import { ScheduleAt, SenderError, t } from 'spacetimedb/server';
import { reaction } from './presenceSchema';
import spacetime from './schema';

const roomCode = { code: t.string() };
const reactionKinds = new Set(['heart', 'fire', 'clap', 'wow']);
const reactionCooldownMicros = 800_000n;
const reactionLifetimeMicros = 5_000_000n;
const maxRoomReactions = 128;

export const joinRoom = spacetime.reducer(roomCode, (ctx, { code }) => {
  const { connectionId, db, sender } = ctx;
  if (!connectionId) throw new SenderError('Connect to join a room.');
  if (!db.room.code.find(code)) throw new SenderError('Room not found.');

  const current = db.attendance.connectionId.find(connectionId);
  const next = { connectionId, code, attendee: sender };
  if (!current) {
    db.attendance.insert(next);
  } else if (current.code !== code || !current.attendee.isEqual(sender)) {
    db.attendance.connectionId.update(next);
  }
});

export const leaveRoom = spacetime.reducer(roomCode, (ctx, { code }) => {
  const { connectionId, db, sender } = ctx;
  if (!connectionId) return;

  const current = db.attendance.connectionId.find(connectionId);
  if (current?.code === code && current.attendee.isEqual(sender)) {
    db.attendance.connectionId.delete(connectionId);
  }
});

export const onDisconnect = spacetime.clientDisconnected(ctx => {
  const { connectionId, db, sender } = ctx;
  if (!connectionId) return;

  const current = db.attendance.connectionId.find(connectionId);
  if (current?.attendee.isEqual(sender)) {
    db.attendance.connectionId.delete(connectionId);
  }
});

export const roomAttendance = spacetime.anonymousView(
  { name: 'room_attendance', public: true },
  roomCode,
  t.array(
    t.row('RoomAttendanceSummary', {
      code: t.string(),
      online: t.u32(),
      pollId: t.u64().optional(),
      voted: t.u32(),
    })
  ),
  ({ db }, { code }) => {
    if (!db.room.code.find(code)) return [];

    const pollId = db.poll.byRoomAndOpen.filter([code, true]).next().value?.id;
    const identities = new Set<string>();
    let voted = 0;
    for (const { attendee } of db.attendance.code.filter(code)) {
      const key = attendee.toHexString();
      if (identities.has(key)) continue;
      identities.add(key);
      if (
        pollId !== undefined &&
        !db.pollVote.byRoomVoterAndPoll.filter([code, attendee, pollId]).next()
          .done
      ) {
        voted++;
      }
    }
    return [{ code, pollId, online: identities.size, voted }];
  }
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
