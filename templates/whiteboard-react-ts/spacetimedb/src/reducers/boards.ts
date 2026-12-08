import { SenderError, t } from 'spacetimedb/server';
import { presenceOf } from '../board/access';
import * as presence from '../board/presence';
import { CODE_PATTERN } from '../limits';
import spacetimedb from '../schema';

// The client makes the code: `ctx.random` is seeded from the reducer
// timestamp, so a server-made code could be guessed.
export const createBoard = spacetimedb.reducer(
  { code: t.string() },
  (ctx, { code }) => {
    if (!CODE_PATTERN.test(code)) throw new SenderError('Malformed board code');
    if (ctx.db.board.code.find(code)) throw new SenderError('Code is taken');
    const board = ctx.db.board.insert({ id: 0n, code });
    ctx.db.boardUsage.insert({
      boardId: board.id,
      lastActive: ctx.timestamp,
      items: 0,
      links: 0,
      strokePoints: 0,
      topZ: 0,
      stamp: 0n,
    });
  }
);

export const joinBoard = spacetimedb.reducer(
  { code: t.string(), previousPresenceId: t.option(t.u64()) },
  (ctx, { code, previousPresenceId }) =>
    presence.joinBoard(ctx, code, previousPresenceId)
);

export const leaveBoard = spacetimedb.reducer(ctx => {
  const me = presenceOf(ctx);
  if (me) presence.leavePresence(ctx, me.id);
});
