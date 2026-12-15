import { SenderError, t } from 'spacetimedb/server';
import { actOnBoard, checkCount, selectedBy } from '../board/access';
import { edit } from '../board/history';
import { storeImage } from '../board/images';
import { clearPreview } from '../board/presence';
import { heldByOther, select } from '../board/selection';
import { copyItems, pointsOf, type NewItem } from '../board/store';
import { handlerOf } from '../items';
import { DUPLICATE_OFFSET, POINTS_PER_PASTE } from '../limits';
import spacetimedb, {
  ItemKind,
  PointsData,
  ShapeType,
  type Ctx,
  type Item,
  type Presence,
} from '../schema';

const box = { x: t.i32(), y: t.i32(), width: t.i32(), height: t.i32() };
const ItemBox = t.object('ItemBox', { id: t.u64(), ...box });
const PasteItem = t.object('PasteItem', {
  ...box,
  color: t.u8(),
  kind: ItemKind,
  points: t.option(PointsData),
});
const PasteLink = t.object('PasteLink', { from: t.u32(), to: t.u32() });

const addSelected = (ctx: Ctx, me: Presence, item: NewItem) =>
  edit(ctx, me, board => select(ctx, me, [board.add(item).id]));

export const addNote = spacetimedb.reducer(
  { ...box, color: t.u8(), text: t.string() },
  (ctx, { text, ...rest }) =>
    addSelected(ctx, actOnBoard(ctx), {
      ...rest,
      kind: { tag: 'Note', value: { text } },
    })
);

export const addShape = spacetimedb.reducer(
  { ...box, color: t.u8(), shape: ShapeType, text: t.string() },
  (ctx, { shape, text, ...rest }) =>
    addSelected(ctx, actOnBoard(ctx), {
      ...rest,
      kind: { tag: 'Shape', value: { shape, text } },
    })
);

export const addFrame = spacetimedb.reducer(
  { ...box, color: t.u8(), title: t.string(), column: t.bool() },
  (ctx, { title, column, ...rest }) =>
    addSelected(ctx, actOnBoard(ctx), {
      ...rest,
      kind: { tag: 'Frame', value: { title, column } },
    })
);

export const addSticker = spacetimedb.reducer(
  { ...box, emoji: t.u8() },
  (ctx, { emoji, ...rest }) => {
    const me = actOnBoard(ctx);
    edit(ctx, me, board =>
      board.add({
        ...rest,
        color: 0,
        kind: { tag: 'Sticker', value: { emoji } },
      })
    );
  }
);

export const addImage = spacetimedb.reducer(
  { ...box, mime: t.string(), bytes: t.byteArray() },
  (ctx, { mime, bytes, ...rest }) => {
    const me = actOnBoard(ctx);
    const imageId = storeImage(ctx, me.boardId, mime, bytes);
    addSelected(ctx, me, {
      ...rest,
      color: 0,
      kind: { tag: 'Image', value: { imageId } },
    });
  }
);

/** Turns the tab's live ink into a stroke. */
export const addStroke = spacetimedb.reducer(
  { ...box, color: t.u8(), thickness: t.u8(), points: PointsData },
  (ctx, { thickness, points, ...rest }) => {
    const me = actOnBoard(ctx);
    clearPreview(ctx, me.id);
    edit(ctx, me, board =>
      board.add({
        ...rest,
        points,
        kind: { tag: 'Stroke', value: { thickness } },
      })
    );
  }
);

export const transformItems = spacetimedb.reducer(
  { boxes: t.array(ItemBox) },
  (ctx, { boxes }) => {
    const me = actOnBoard(ctx);
    const rows = selectedBy(
      ctx,
      me,
      boxes.map(b => b.id)
    );
    const next = new Map(boxes.map(({ id, ...b }) => [id, b]));
    edit(ctx, me, board =>
      rows.forEach(row => board.update(row, next.get(row.id)!))
    );
  }
);

/** Moves selected items by an offset. Quick repeats are one undo step. */
export const nudgeItems = spacetimedb.reducer(
  { itemIds: t.array(t.u64()), dx: t.i32(), dy: t.i32() },
  (ctx, { itemIds, dx, dy }) => {
    const me = actOnBoard(ctx);
    const rows = selectedBy(ctx, me, itemIds);
    edit(
      ctx,
      me,
      board =>
        rows.forEach(row =>
          board.update(row, { x: row.x + dx, y: row.y + dy })
        ),
      { tag: 'Nudge' }
    );
  }
);

export const editText = spacetimedb.reducer(
  { itemId: t.u64(), text: t.string() },
  (ctx, { itemId, text }) => {
    const me = actOnBoard(ctx);
    const [row] = selectedBy(ctx, me, [itemId]);
    const withText = handlerOf(row.kind).withText;
    if (!withText) throw new SenderError('That item has no text');
    const kind = {
      ...row.kind,
      value: withText(row.kind.value, text),
    } as Item['kind'];
    edit(ctx, me, board => board.update(row, { kind }), {
      tag: 'Typing',
      value: itemId,
    });
  }
);

export const recolorItems = spacetimedb.reducer(
  { itemIds: t.array(t.u64()), color: t.u8() },
  (ctx, { itemIds, color }) => {
    const me = actOnBoard(ctx);
    const rows = selectedBy(ctx, me, itemIds).filter(r => r.color !== color);
    edit(ctx, me, board => rows.forEach(row => board.update(row, { color })));
  }
);

export const setLineWidth = spacetimedb.reducer(
  { itemIds: t.array(t.u64()), thickness: t.u8() },
  (ctx, { itemIds, thickness }) => {
    const me = actOnBoard(ctx);
    const strokes = selectedBy(ctx, me, itemIds).filter(
      row => row.kind.tag === 'Stroke' && row.kind.value.thickness !== thickness
    );
    const kind = { tag: 'Stroke', value: { thickness } } as const;
    edit(ctx, me, board => strokes.forEach(row => board.update(row, { kind })));
  }
);

export const bringToFront = spacetimedb.reducer(
  { itemIds: t.array(t.u64()) },
  (ctx, { itemIds }) => {
    const me = actOnBoard(ctx);
    const rows = selectedBy(ctx, me, itemIds).sort((a, b) => a.z - b.z);
    edit(ctx, me, board => rows.forEach(row => board.raise(row)));
  }
);

export const duplicateItems = spacetimedb.reducer(
  { itemIds: t.array(t.u64()) },
  (ctx, { itemIds }) => {
    const me = actOnBoard(ctx);
    const rows = selectedBy(ctx, me, itemIds).sort((a, b) => a.z - b.z);
    const index = new Map(rows.map((row, i) => [row.id, i]));
    const links: { from: number; to: number }[] = [];
    for (const row of rows) {
      for (const l of ctx.db.link.fromItemId.filter(row.id)) {
        const to = index.get(l.toItemId);
        if (to !== undefined) links.push({ from: index.get(row.id)!, to });
      }
    }
    const copies = rows.map(row => ({
      ...row,
      x: row.x + DUPLICATE_OFFSET,
      y: row.y + DUPLICATE_OFFSET,
      points: pointsOf(ctx, row.id),
    }));
    edit(ctx, me, board => select(ctx, me, copyItems(board, copies, links)));
  }
);

/** Adds copied items from any board; each goes through its kind's checks. */
export const pasteItems = spacetimedb.reducer(
  { items: t.array(PasteItem), links: t.array(PasteLink) },
  (ctx, { items, links }) => {
    const me = actOnBoard(ctx);
    checkCount(items);
    checkCount(links);
    const points = items.reduce(
      (n, i) => n + (i.points?.points.length ?? 0),
      0
    );
    if (points > POINTS_PER_PASTE)
      throw new SenderError('Too much ink to paste');
    edit(ctx, me, board => select(ctx, me, copyItems(board, items, links)));
  }
);

export const deleteItems = spacetimedb.reducer(
  { itemIds: t.array(t.u64()) },
  (ctx, { itemIds }) => {
    const me = actOnBoard(ctx);
    const rows = selectedBy(ctx, me, itemIds);
    edit(ctx, me, board => rows.forEach(row => board.remove(row)));
  }
);

/** Skips ids that are not erasable or that someone holds. */
export const eraseItems = spacetimedb.reducer(
  { itemIds: t.array(t.u64()) },
  (ctx, { itemIds }) => {
    const me = actOnBoard(ctx);
    checkCount(itemIds);
    edit(
      ctx,
      me,
      board => {
        for (const id of new Set(itemIds)) {
          const row = board.item(id);
          if (row && handlerOf(row.kind).erasable && !heldByOther(ctx, me, id))
            board.remove(row);
        }
      },
      { tag: 'Erase' }
    );
  }
);
