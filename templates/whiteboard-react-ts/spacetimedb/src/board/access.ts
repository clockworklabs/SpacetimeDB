import { Timestamp } from 'spacetimedb';
import { SenderError } from 'spacetimedb/server';
import { ACTIVITY_RESOLUTION, ITEMS_PER_CHANGE } from '../limits';
import type { Ctx, Item, Presence } from '../schema';

export const ago = (ctx: Ctx, micros: bigint) =>
  new Timestamp(ctx.timestamp.microsSinceUnixEpoch - micros);

export const olderThan = (ctx: Ctx, at: Timestamp, micros: bigint) =>
  at.microsSinceUnixEpoch < ago(ctx, micros).microsSinceUnixEpoch;

/**
 * The calling tab's presence. A client picks its own connection id, so the
 * identity must match too.
 */
export const presenceOf = (ctx: Ctx): Presence | undefined => {
  if (!ctx.connectionId) return undefined;
  const me = ctx.db.presence.connectionId.find(ctx.connectionId);
  if (!me) return undefined;
  const owner = ctx.db.presencePrivate.presenceId.find(me.id);
  return owner?.identity.isEqual(ctx.sender) ? me : undefined;
};

/** The calling tab's presence. */
export const requireOnBoard = (ctx: Ctx): Presence => {
  const me = presenceOf(ctx);
  if (!me) throw new SenderError('Join a board first');
  return me;
};

/** The calling tab's presence, marked active. Content reducers start here. */
export const actOnBoard = (ctx: Ctx): Presence => {
  const me = requireOnBoard(ctx);
  const row = ctx.db.presencePrivate.presenceId.find(me.id);
  if (row && olderThan(ctx, row.lastActive, ACTIVITY_RESOLUTION)) {
    ctx.db.presencePrivate.presenceId.update({
      ...row,
      lastActive: ctx.timestamp,
    });
  }
  return me;
};

export const checkCount = (ids: readonly unknown[]) => {
  if (ids.length > ITEMS_PER_CHANGE)
    throw new SenderError('Too many items at once');
};

/** The items, which the tab must have selected. */
export const selectedBy = (
  ctx: Ctx,
  me: Presence,
  itemIds: bigint[]
): Item[] => {
  checkCount(itemIds);
  return [...new Set(itemIds)].map(id => {
    const held = ctx.db.selection.itemId.find(id);
    const row = ctx.db.item.id.find(id);
    if (!row || held?.presenceId !== me.id)
      throw new SenderError('Select it first');
    return row;
  });
};
