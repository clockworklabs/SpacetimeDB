import { SenderError, t } from 'spacetimedb/server';
import { actOnBoard, checkCount, selectedBy } from '../board/access';
import { record } from '../board/history';
import { editBoard, type BoardWriter } from '../board/store';
import { handlerOf } from '../items';
import { storeImage } from '../board/images';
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

/** Replaces the tab's selection with items nobody else holds. */
const select = (ctx: Ctx, me: Presence, items: Item[]) => {
  ctx.db.selection.presenceId.delete(me.id);
  for (const row of items) {
    ctx.db.selection.insert({
      itemId: row.id,
      presenceId: me.id,
      boardId: me.boardId,
    });
  }
};

/** Copies items, and the arrows among them, then selects the copies. */
const copyItems = (
  ctx: Ctx,
  me: Presence,
  board: BoardWriter,
  items: (Omit<Item, 'id' | 'boardId' | 'z' | 'stamp'> & {
    points?: PointsData;
  })[],
  links: { from: number; to: number }[]
) => {
  const copies = items.map(({ x, y, width, height, color, kind, points }) =>
    board.add({ x, y, width, height, color, kind, points })
  );
  for (const { from, to } of links) {
    if (!copies[from] || !copies[to])
      throw new SenderError('Arrow end is missing');
    board.link(copies[from].id, copies[to].id);
  }
  select(ctx, me, copies);
};

const pointsOf = (ctx: Ctx, itemId: bigint) => {
  const row = ctx.db.strokePoints.itemId.find(itemId);
  if (!row) return undefined;
  const { baseWidth, baseHeight, points } = row;
  return { baseWidth, baseHeight, points };
};

const edit = (ctx: Ctx, me: Presence, run: (board: BoardWriter) => void) =>
  record(ctx, me, editBoard(ctx, me.boardId, run));

export const addNote = spacetimedb.reducer(
  { ...box, color: t.u8(), text: t.string() },
  (ctx, { text, ...rest }) => {
    const me = actOnBoard(ctx);
    edit(ctx, me, board => {
      select(ctx, me, [
        board.add({ ...rest, kind: { tag: 'Note', value: { text } } }),
      ]);
    });
  }
);

export const addShape = spacetimedb.reducer(
  { ...box, color: t.u8(), shape: ShapeType, text: t.string() },
  (ctx, { shape, text, ...rest }) => {
    const me = actOnBoard(ctx);
    edit(ctx, me, board => {
      select(ctx, me, [
        board.add({ ...rest, kind: { tag: 'Shape', value: { shape, text } } }),
      ]);
    });
  }
);

export const addFrame = spacetimedb.reducer(
  { ...box, color: t.u8(), title: t.string() },
  (ctx, { title, ...rest }) => {
    const me = actOnBoard(ctx);
    edit(ctx, me, board => {
      select(ctx, me, [
        board.add({ ...rest, kind: { tag: 'Frame', value: { title } } }),
      ]);
    });
  }
);

export const addSticker = spacetimedb.reducer(
  { ...box, emoji: t.u8() },
  (ctx, { emoji, ...rest }) => {
    const me = actOnBoard(ctx);
    edit(ctx, me, board => {
      board.add({
        ...rest,
        color: 0,
        kind: { tag: 'Sticker', value: { emoji } },
      });
    });
  }
);

/** Stores a picture on the board and places it. */
export const addImage = spacetimedb.reducer(
  { ...box, mime: t.string(), bytes: t.byteArray() },
  (ctx, { mime, bytes, ...rest }) => {
    const me = actOnBoard(ctx);
    const imageId = storeImage(ctx, me.boardId, mime, bytes);
    edit(ctx, me, board => {
      select(ctx, me, [
        board.add({
          ...rest,
          color: 0,
          kind: { tag: 'Image', value: { imageId } },
        }),
      ]);
    });
  }
);

/** Turns the tab's live ink into a stroke. */
export const addStroke = spacetimedb.reducer(
  { ...box, color: t.u8(), thickness: t.u8(), points: PointsData },
  (ctx, { thickness, points, ...rest }) => {
    const me = actOnBoard(ctx);
    ctx.db.ink.presenceId.delete(me.id);
    edit(ctx, me, board => {
      board.add({
        ...rest,
        points,
        kind: { tag: 'Stroke', value: { thickness } },
      });
    });
  }
);

/** Moves and resizes selected items in one step. */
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

/** Moves selected items from where they are now. Quick repeats are one undo step. */
export const nudgeItems = spacetimedb.reducer(
  { itemIds: t.array(t.u64()), dx: t.i32(), dy: t.i32() },
  (ctx, { itemIds, dx, dy }) => {
    const me = actOnBoard(ctx);
    const rows = selectedBy(ctx, me, itemIds);
    const change = editBoard(ctx, me.boardId, board =>
      rows.forEach(row => board.update(row, { x: row.x + dx, y: row.y + dy }))
    );
    record(ctx, me, change, { tag: 'Nudge' });
  }
);

export const editText = spacetimedb.reducer(
  { itemId: t.u64(), text: t.string() },
  (ctx, { itemId, text }) => {
    const me = actOnBoard(ctx);
    const [row] = selectedBy(ctx, me, [itemId]);
    const withText = handlerOf(row.kind).withText;
    if (!withText) throw new SenderError('That item has no text');
    const change = editBoard(ctx, me.boardId, board => {
      board.update(row, {
        kind: {
          ...row.kind,
          value: withText(row.kind.value, text),
        } as Item['kind'],
      });
    });
    record(ctx, me, change, { tag: 'Typing', value: itemId });
  }
);

export const recolorItems = spacetimedb.reducer(
  { itemIds: t.array(t.u64()), color: t.u8() },
  (ctx, { itemIds, color }) => {
    const me = actOnBoard(ctx);
    const rows = selectedBy(ctx, me, itemIds);
    edit(ctx, me, board => rows.forEach(row => board.update(row, { color })));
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
    edit(ctx, me, board => {
      copyItems(
        ctx,
        me,
        board,
        rows.map(row => ({
          ...row,
          x: row.x + DUPLICATE_OFFSET,
          y: row.y + DUPLICATE_OFFSET,
          points: pointsOf(ctx, row.id),
        })),
        links
      );
    });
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
    edit(ctx, me, board => copyItems(ctx, me, board, items, links));
  }
);

/** Deletes selected items with their arrows. */
export const deleteItems = spacetimedb.reducer(
  { itemIds: t.array(t.u64()) },
  (ctx, { itemIds }) => {
    const me = actOnBoard(ctx);
    const rows = selectedBy(ctx, me, itemIds);
    edit(ctx, me, board => rows.forEach(row => board.remove(row)));
  }
);

/** Deletes erasable items nobody holds; ids that don't qualify are skipped. */
export const eraseItems = spacetimedb.reducer(
  { itemIds: t.array(t.u64()) },
  (ctx, { itemIds }) => {
    const me = actOnBoard(ctx);
    checkCount(itemIds);
    const change = editBoard(ctx, me.boardId, board => {
      for (const id of new Set(itemIds)) {
        const row = board.item(id);
        if (
          row &&
          handlerOf(row.kind).erasable &&
          !ctx.db.selection.itemId.find(id)
        ) {
          board.remove(row);
        }
      }
    });
    record(ctx, me, change, { tag: 'Erase' });
  }
);
