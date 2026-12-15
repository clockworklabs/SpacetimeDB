import { t, table } from 'spacetimedb/server';

export const attendance = table(
  {
    name: 'attendance',
    indexes: [
      {
        accessor: 'byRoomAttendee',
        algorithm: 'btree',
        columns: ['code', 'attendee'],
      },
    ],
  },
  {
    connectionId: t.connectionId().primaryKey(),
    code: t.string().index('btree'),
    attendee: t.identity(),
  }
);

// Votes change this summary without sending the prompt and options again.
export const roomActivity = table(
  { name: 'room_activity' },
  {
    code: t.string().primaryKey(),
    online: t.u32(),
    pollId: t.u64().optional(),
    voted: t.u32(),
    counts: t.array(t.u32()),
    total: t.u32(),
  }
);

export const reaction = table(
  { name: 'reaction' },
  {
    id: t.u64().primaryKey().autoInc(),
    code: t.string().index('btree'),
    sender: t.identity().index('btree'),
    kind: t.string(),
    sentAt: t.timestamp(),
    scheduledAt: t.scheduleAt(),
  }
);
