import type { Ctx, Presence } from '../schema';

export const heldByOther = (ctx: Ctx, me: Presence, itemId: bigint) => {
  const held = ctx.db.selection.itemId.find(itemId);
  return !!held && held.presenceId !== me.id;
};

/** Replaces the tab's selection. */
export const select = (ctx: Ctx, me: Presence, itemIds: readonly bigint[]) => {
  ctx.db.selection.presenceId.delete(me.id);
  for (const itemId of itemIds) {
    ctx.db.selection.insert({ itemId, presenceId: me.id, boardId: me.boardId });
  }
};
