import { SenderError, t } from 'spacetimedb/server';
import { actOnBoard, checkCount } from '../board/access';
import { heldByOther, select } from '../board/selection';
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
      if (heldByOther(ctx, me, id)) {
        throw new SenderError('Someone else has that selected');
      }
    }
    select(ctx, me, ids);
  }
);
