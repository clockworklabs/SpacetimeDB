import { SenderError, t } from 'spacetimedb/server';
import { actOnBoard } from '../board/access';
import { record } from '../board/history';
import { editBoard } from '../board/store';
import spacetimedb from '../schema';

export const addLink = spacetimedb.reducer(
  { fromItemId: t.u64(), toItemId: t.u64() },
  (ctx, { fromItemId, toItemId }) => {
    const me = actOnBoard(ctx);
    record(
      ctx,
      me,
      editBoard(ctx, me.boardId, board => board.link(fromItemId, toItemId))
    );
  }
);

export const deleteLink = spacetimedb.reducer(
  { linkId: t.u64() },
  (ctx, { linkId }) => {
    const me = actOnBoard(ctx);
    const change = editBoard(ctx, me.boardId, board => {
      const row = board.linkById(linkId);
      if (!row) throw new SenderError('No such arrow');
      board.unlink(row);
    });
    record(ctx, me, change);
  }
);
