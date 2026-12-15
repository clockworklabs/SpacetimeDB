import { t, table } from 'spacetimedb/server';

export const attendance = table(
  { name: 'attendance' },
  {
    connectionId: t.connectionId().primaryKey(),
    code: t.string().index('btree'),
    attendee: t.identity(),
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
