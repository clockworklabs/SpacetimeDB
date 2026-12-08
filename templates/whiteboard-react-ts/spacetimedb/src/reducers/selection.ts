import { SenderError, t } from 'spacetimedb/server';
import { actOnBoard, checkCount } from '../board/access';
import spacetimedb from '../schema';

/** Replaces the tab's selection, all or nothing. An empty list releases it. */
export const selectItems = spacetimedb.reducer(
  { itemIds: t.array(t.u64()) },
  (ctx, { itemIds }) => {
    const me = actOnBoard(ctx);
    checkCount(itemIds);
    const ids = [...new Set(itemIds)];
    for (const id of ids) {
      if (ctx.db.item.id.find(id)?.boardId !== me.boardId) {
        throw new SenderError('No such item');
      }
      const held = ctx.db.selection.itemId.find(id);
      if (held && held.presenceId !== me.id) {
        throw new SenderError('Someone else has that selected');
      }
    }
    ctx.db.selection.presenceId.delete(me.id);
    for (const itemId of ids) {
      ctx.db.selection.insert({
        itemId,
        presenceId: me.id,
        boardId: me.boardId,
      });
    }
  }
);
