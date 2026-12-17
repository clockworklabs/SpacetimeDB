import { schema, t, table } from 'spacetimedb/server';
import { attendance, reaction, roomActivity } from './presenceSchema';

export const room = table(
  { name: 'room' },
  {
    code: t.string().primaryKey(),
    title: t.string(),
    host: t.identity(),
  }
);

export const roomExpiry = table(
  { name: 'room_expiry' },
  {
    scheduledId: t.u64().primaryKey().autoInc(),
    scheduledAt: t.scheduleAt(),
    code: t.string().unique(),
  }
);

export const poll = table(
  {
    name: 'poll',
    indexes: [
      {
        accessor: 'byRoomAndOpen',
        algorithm: 'btree',
        columns: ['code', 'open'],
      },
    ],
  },
  {
    id: t.u64().primaryKey().autoInc(),
    code: t.string().index('btree'),
    prompt: t.string(),
    options: t.array(t.string()),
    // Final results only. Live totals belong to roomActivity.
    counts: t.array(t.u32()),
    open: t.bool(),
    hidden: t.bool(),
    total: t.u32(),
    seconds: t.u32(),
    openedAt: t.timestamp(),
    endsAt: t.timestamp().optional(),
  }
);

export const draft = table(
  { name: 'draft' },
  {
    id: t.u64().primaryKey().autoInc(),
    code: t.string().index('btree'),
    prompt: t.string(),
    options: t.array(t.string()),
    hidden: t.bool(),
    seconds: t.u32(),
  }
);

export const pollCloseTimer = table(
  { name: 'poll_close_timer' },
  {
    scheduledId: t.u64().primaryKey().autoInc(),
    scheduledAt: t.scheduleAt(),
    pollId: t.u64().unique(),
  }
);

export const question = table(
  { name: 'question' },
  {
    id: t.u64().primaryKey().autoInc(),
    code: t.string().index('btree'),
    text: t.string(),
    upvotes: t.u32(),
    answered: t.bool(),
  }
);

export const pollVote = table(
  {
    name: 'poll_vote',
    indexes: [
      {
        accessor: 'byRoomAndVoter',
        algorithm: 'btree',
        columns: ['code', 'voter'],
      },
      {
        accessor: 'byRoomVoterAndPoll',
        algorithm: 'btree',
        columns: ['code', 'voter', 'pollId'],
      },
    ],
  },
  {
    id: t.u64().primaryKey().autoInc(),
    code: t.string().index('btree'),
    voter: t.identity(),
    pollId: t.u64().index('btree'),
    choice: t.u32(),
  }
);

export const questionUpvote = table(
  {
    name: 'question_upvote',
    indexes: [
      {
        accessor: 'byRoomAndVoter',
        algorithm: 'btree',
        columns: ['code', 'voter'],
      },
      {
        accessor: 'byRoomVoterAndQuestion',
        algorithm: 'btree',
        columns: ['code', 'voter', 'questionId'],
      },
    ],
  },
  {
    id: t.u64().primaryKey().autoInc(),
    code: t.string().index('btree'),
    voter: t.identity(),
    questionId: t.u64(),
  }
);

export default schema({
  room,
  roomExpiry,
  poll,
  draft,
  pollCloseTimer,
  question,
  pollVote,
  questionUpvote,
  attendance,
  roomActivity,
  reaction,
});
