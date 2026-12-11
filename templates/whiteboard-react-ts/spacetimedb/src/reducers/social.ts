import { SenderError, t } from 'spacetimedb/server';
import { olderThan, requireOnBoard } from '../board/access';
import { BUBBLE_LENGTH, CHAT_INTERVAL } from '../limits';
import spacetimedb from '../schema';

/** Shows text beside the tab's cursor. Empty text clears it. */
export const say = spacetimedb.reducer(
  { text: t.string() },
  (ctx, { text }) => {
    const me = requireOnBoard(ctx);
    if (text.length > BUBBLE_LENGTH)
      throw new SenderError('Message is too long');
    const mine = ctx.db.presencePrivate.presenceId.find(me.id)!;
    if (!olderThan(ctx, mine.lastChatAt, CHAT_INTERVAL))
      throw new SenderError('Slow down');
    ctx.db.presencePrivate.presenceId.update({
      ...mine,
      lastChatAt: ctx.timestamp,
    });
    ctx.db.bubble.presenceId.delete(me.id);
    const said = text.trim();
    if (said)
      ctx.db.bubble.insert({
        presenceId: me.id,
        boardId: me.boardId,
        text: said,
      });
  }
);

/** Asks the board to follow this tab. The latest to start takes over. */
export const setSpotlight = spacetimedb.reducer(
  { on: t.bool() },
  (ctx, { on }) => {
    const me = requireOnBoard(ctx);
    if (on) {
      ctx.db.spotlight.boardId.delete(me.boardId);
      ctx.db.spotlight.insert({ boardId: me.boardId, presenceId: me.id });
    } else {
      ctx.db.spotlight.presenceId.delete(me.id);
    }
  }
);

export const setFollowing = spacetimedb.reducer(
  { presenceId: t.option(t.u64()) },
  (ctx, { presenceId }) => {
    const me = requireOnBoard(ctx);
    // Someone who just left may still be followed, so only a known stranger is refused.
    const them =
      presenceId === undefined
        ? undefined
        : ctx.db.presence.id.find(presenceId);
    if (presenceId === me.id || (them && them.boardId !== me.boardId))
      throw new SenderError('Follow someone else on this board');
    if (me.following !== presenceId)
      ctx.db.presence.id.update({ ...me, following: presenceId });
  }
);
