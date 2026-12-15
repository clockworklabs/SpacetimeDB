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

// Room views stay in the query engine so writes in one room stay scoped to that room.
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

export const myVotes = spacetime.view(
  { name: 'my_votes', public: true },
  roomCode,
  t.array(pollVote.rowType),
  (ctx, { code }) =>
    ctx.from.pollVote.where(row =>
      row.code.eq(code).and(row.voter.eq(ctx.sender))
    )
);

export const myUpvotes = spacetime.view(
  { name: 'my_upvotes', public: true },
  roomCode,
  t.array(questionUpvote.rowType),
  (ctx, { code }) =>
    ctx.from.questionUpvote.where(row =>
      row.code.eq(code).and(row.voter.eq(ctx.sender))
    )
);
