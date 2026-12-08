import { SenderError, t } from 'spacetimedb/server';
import { olderThan, presenceOf } from '../board/access';
import { expiryOf } from '../board/boards';
import * as presence from '../board/presence';
import { BOARD_CREATE_INTERVAL, CODE_PATTERN } from '../limits';
import spacetimedb from '../schema';

// The client makes the code: `ctx.random` is seeded from the reducer
// timestamp, so a server-made code could be guessed.
// shortcut: limits one identity, and identities are free. Limit connections at the edge.
export const createBoard = spacetimedb.reducer(
  { code: t.string() },
  (ctx, { code }) => {
    if (!CODE_PATTERN.test(code)) throw new SenderError('Malformed board code');
    const player = ctx.db.player.identity.find(ctx.sender);
    if (!player) throw new SenderError('Choose a name first');
    if (ctx.db.board.code.find(code)) throw new SenderError('Code is taken');
    if (!olderThan(ctx, player.lastBoardAt, BOARD_CREATE_INTERVAL))
      throw new SenderError('Slow down');
    ctx.db.player.identity.update({ ...player, lastBoardAt: ctx.timestamp });
    const board = ctx.db.board.insert({ id: 0n, code });
    ctx.db.boardUsage.insert({
      boardId: board.id,
      expiresAt: expiryOf(ctx, { items: 0 }),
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
