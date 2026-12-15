import { SenderError, t } from 'spacetimedb/server';
import { olderThan, requireOnBoard } from '../board/access';
import { clearPreview } from '../board/presence';
import { withinCoordLimit } from '../board/store';
import { knownColor, knownThickness } from '../items/checks';
import { INK_POINTS_PER_TAB, REACTION_INTERVAL, REACTIONS } from '../limits';
import spacetimedb, {
  PointerAction,
  StrokePoint,
  type Ctx,
  type Presence,
} from '../schema';

type Check<A extends PointerAction> = (
  ctx: Ctx,
  me: Presence,
  action: A
) => void;

const holdsSomething = (ctx: Ctx, me: Presence) => {
  if (ctx.db.selection.presenceId.filter(me.id).next().done)
    throw new SenderError('Nothing selected');
};

const checkSize = (width: number, height: number) => {
  if (
    !withinCoordLimit(width) ||
    !withinCoordLimit(height) ||
    width < 1 ||
    height < 1
  )
    throw new SenderError('Size is out of range');
};

const CHECKS: {
  [K in PointerAction['tag']]: Check<Extract<PointerAction, { tag: K }>>;
} = {
  Move: () => {},
  Laser: () => {},
  React(ctx, me, { value: reaction }) {
    if (reaction >= REACTIONS) throw new SenderError('Unknown reaction');
    const mine = ctx.db.presencePrivate.presenceId.find(me.id)!;
    if (!olderThan(ctx, mine.lastReactionAt, REACTION_INTERVAL))
      throw new SenderError('Slow down');
    ctx.db.presencePrivate.presenceId.update({
      ...mine,
      lastReactionAt: ctx.timestamp,
    });
  },
  Drag(ctx, me, { value: { dx, dy } }) {
    holdsSomething(ctx, me);
    if (!withinCoordLimit(dx) || !withinCoordLimit(dy))
      throw new SenderError('Drag is too far');
  },
  Resize(ctx, me, { value: box }) {
    holdsSomething(ctx, me);
    if (!withinCoordLimit(box.x) || !withinCoordLimit(box.y))
      throw new SenderError('Box is off the board');
    checkSize(box.width, box.height);
  },
  View: (_ctx, _me, { value }) => checkSize(value.width, value.height),
};

// Pointer traffic doesn't count as activity, so an open but idle tab still
// releases its selection.
// shortcut: no rate limit, since one would add a stored write to every call.
// The client throttles; limit messages per connection at the edge.
export const movePointer = spacetimedb.reducer(
  { x: t.i32(), y: t.i32(), action: PointerAction },
  (ctx, { x, y, action }) => {
    const me = requireOnBoard(ctx);
    if (!withinCoordLimit(x) || !withinCoordLimit(y))
      throw new SenderError('Pointer is off the board');
    (CHECKS[action.tag] as Check<PointerAction>)(ctx, me, action);
    ctx.db.pointer.insert({
      boardId: me.boardId,
      presenceId: me.id,
      x,
      y,
      action,
    });
  }
);

/** Shows ink while the pen is down; `addStroke` replaces it on release. */
export const addInk = spacetimedb.reducer(
  { color: t.u8(), thickness: t.u8(), points: t.array(StrokePoint) },
  (ctx, { color, thickness, points }) => {
    const me = requireOnBoard(ctx);
    if (!knownColor(color) || !knownThickness(thickness))
      throw new SenderError('Unknown pen');
    if (!points.length) throw new SenderError('No ink');
    if (points.some(p => !withinCoordLimit(p.x) || !withinCoordLimit(p.y)))
      throw new SenderError('Ink is off the board');
    // Count points without reading every prior chunk of this stroke.
    const tab = ctx.db.presencePrivate.presenceId.find(me.id)!;
    const inkPoints = tab.inkPoints + points.length;
    if (inkPoints > INK_POINTS_PER_TAB)
      throw new SenderError('Stroke is too long');
    ctx.db.presencePrivate.presenceId.update({ ...tab, inkPoints });
    ctx.db.ink.insert({
      id: 0n,
      boardId: me.boardId,
      presenceId: me.id,
      color,
      thickness,
      points,
    });
  }
);

export const clearInk = spacetimedb.reducer(ctx => {
  clearPreview(ctx, requireOnBoard(ctx).id);
});
