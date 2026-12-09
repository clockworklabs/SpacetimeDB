import { t } from 'spacetimedb/server';
import spacetimedb, {
  board,
  bubble,
  image,
  ink,
  item,
  link,
  player,
  presence,
  selection,
  spotlight,
  strokePoints,
  timer,
  vote,
  voteResult,
  voteRound,
} from './schema';

// Board views take the board code and run in the query engine, so one
// board's writes never re-evaluate another board's views.
const code = { code: t.string() };
type From = Parameters<
  Parameters<typeof spacetimedb.anonymousView>[3]
>[0]['from'];
const boardWithCode = (from: From, value: string) =>
  from.board.where(b => b.code.eq(value));

export const boardByCode = spacetimedb.anonymousView(
  { name: 'board_by_code', public: true },
  code,
  t.array(board.rowType),
  (ctx, { code }) => boardWithCode(ctx.from, code)
);

export const boardItems = spacetimedb.anonymousView(
  { name: 'board_items', public: true },
  code,
  t.array(item.rowType),
  (ctx, { code }) =>
    boardWithCode(ctx.from, code).rightSemijoin(ctx.from.item, (b, r) =>
      b.id.eq(r.boardId)
    )
);

export const boardStrokePoints = spacetimedb.anonymousView(
  { name: 'board_stroke_points', public: true },
  code,
  t.array(strokePoints.rowType),
  (ctx, { code }) =>
    boardWithCode(ctx.from, code).rightSemijoin(ctx.from.strokePoints, (b, r) =>
      b.id.eq(r.boardId)
    )
);

export const boardImages = spacetimedb.anonymousView(
  { name: 'board_images', public: true },
  code,
  t.array(image.rowType),
  (ctx, { code }) =>
    boardWithCode(ctx.from, code).rightSemijoin(ctx.from.image, (b, r) =>
      b.id.eq(r.boardId)
    )
);

export const boardLinks = spacetimedb.anonymousView(
  { name: 'board_links', public: true },
  code,
  t.array(link.rowType),
  (ctx, { code }) =>
    boardWithCode(ctx.from, code).rightSemijoin(ctx.from.link, (b, r) =>
      b.id.eq(r.boardId)
    )
);

export const boardPresence = spacetimedb.anonymousView(
  { name: 'board_presence', public: true },
  code,
  t.array(presence.rowType),
  (ctx, { code }) =>
    boardWithCode(ctx.from, code).rightSemijoin(ctx.from.presence, (b, r) =>
      b.id.eq(r.boardId)
    )
);

export const boardSelection = spacetimedb.anonymousView(
  { name: 'board_selection', public: true },
  code,
  t.array(selection.rowType),
  (ctx, { code }) =>
    boardWithCode(ctx.from, code).rightSemijoin(ctx.from.selection, (b, r) =>
      b.id.eq(r.boardId)
    )
);

export const boardInk = spacetimedb.anonymousView(
  { name: 'board_ink', public: true },
  code,
  t.array(ink.rowType),
  (ctx, { code }) =>
    boardWithCode(ctx.from, code).rightSemijoin(ctx.from.ink, (b, r) =>
      b.id.eq(r.boardId)
    )
);

export const boardBubbles = spacetimedb.anonymousView(
  { name: 'board_bubbles', public: true },
  code,
  t.array(bubble.rowType),
  (ctx, { code }) =>
    boardWithCode(ctx.from, code).rightSemijoin(ctx.from.bubble, (b, r) =>
      b.id.eq(r.boardId)
    )
);

export const boardSpotlight = spacetimedb.anonymousView(
  { name: 'board_spotlight', public: true },
  code,
  t.array(spotlight.rowType),
  (ctx, { code }) =>
    boardWithCode(ctx.from, code).rightSemijoin(ctx.from.spotlight, (b, r) =>
      b.id.eq(r.boardId)
    )
);

export const boardTimer = spacetimedb.anonymousView(
  { name: 'board_timer', public: true },
  code,
  t.array(timer.rowType),
  (ctx, { code }) =>
    boardWithCode(ctx.from, code).rightSemijoin(ctx.from.timer, (b, r) =>
      b.id.eq(r.boardId)
    )
);

export const boardVoteRound = spacetimedb.anonymousView(
  { name: 'board_vote_round', public: true },
  code,
  t.array(voteRound.rowType),
  (ctx, { code }) =>
    boardWithCode(ctx.from, code).rightSemijoin(ctx.from.voteRound, (b, r) =>
      b.id.eq(r.boardId)
    )
);

export const boardVoteResults = spacetimedb.anonymousView(
  { name: 'board_vote_results', public: true },
  code,
  t.array(voteResult.rowType),
  (ctx, { code }) =>
    boardWithCode(ctx.from, code).rightSemijoin(ctx.from.voteResult, (b, r) =>
      b.id.eq(r.boardId)
    )
);

/** The caller's own votes on a board. */
export const myVotes = spacetimedb.view(
  { name: 'my_votes', public: true },
  code,
  t.array(vote.rowType),
  (ctx, { code }) =>
    boardWithCode(ctx.from, code)
      .rightSemijoin(ctx.from.vote, (b, r) => b.id.eq(r.boardId))
      .where(r => r.identity.eq(ctx.sender))
);

export const myPlayer = spacetimedb.view(
  { name: 'my_player', public: true },
  t.array(player.rowType),
  ctx => ctx.from.player.where(row => row.identity.eq(ctx.sender))
);
