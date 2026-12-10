import { SenderError, t } from 'spacetimedb/server';
import { actOnBoard } from '../board/access';
import { edit } from '../board/history';
import spacetimedb from '../schema';

export const addLink = spacetimedb.reducer(
  { fromItemId: t.u64(), toItemId: t.u64() },
  (ctx, { fromItemId, toItemId }) => {
    const me = actOnBoard(ctx);
    edit(ctx, me, board => board.link(fromItemId, toItemId));
  }
);

export const deleteLink = spacetimedb.reducer(
  { linkId: t.u64() },
  (ctx, { linkId }) => {
    const me = actOnBoard(ctx);
    edit(ctx, me, board => {
      const row = board.linkById(linkId);
      if (!row) throw new SenderError('No such arrow');
      board.unlink(row);
    });
  }
);
