import { t } from 'spacetimedb/server';
import spacetime, {
  draft,
  poll,
  pollVote,
  question,
  questionUpvote,
  room,
} from './schema';

const roomCode = { code: t.string() };

export const roomByCode = spacetime.anonymousView(
  { name: 'room_by_code', public: true },
  roomCode,
  t.array(room.rowType),
  (ctx, { code }) => ctx.from.room.where(row => row.code.eq(code))
);

export const roomPolls = spacetime.anonymousView(
  { name: 'room_polls', public: true },
  roomCode,
  t.array(poll.rowType),
  (ctx, { code }) => ctx.from.poll.where(row => row.code.eq(code))
);

export const myDrafts = spacetime.view(
  { name: 'my_drafts', public: true },
  roomCode,
  t.array(draft.rowType),
  (ctx, { code }) =>
    ctx.from.room
      .where(row => row.code.eq(code).and(row.host.eq(ctx.sender)))
      .rightSemijoin(ctx.from.draft, (room, draft) => room.code.eq(draft.code))
);

export const roomQuestions = spacetime.anonymousView(
  { name: 'room_questions', public: true },
  roomCode,
  t.array(question.rowType),
  (ctx, { code }) => ctx.from.question.where(row => row.code.eq(code))
);

// Exact index lookups let a vote refresh only that voter's view in this room.
export const myVotes = spacetime.view(
  { name: 'my_votes', public: true },
  roomCode,
  t.array(pollVote.rowType),
  (ctx, { code }) =>
    Array.from(ctx.db.pollVote.byRoomAndVoter.filter([code, ctx.sender]))
);

export const myUpvotes = spacetime.view(
  { name: 'my_upvotes', public: true },
  roomCode,
  t.array(questionUpvote.rowType),
  (ctx, { code }) =>
    Array.from(ctx.db.questionUpvote.byRoomAndVoter.filter([code, ctx.sender]))
);
