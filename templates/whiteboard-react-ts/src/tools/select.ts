import { ITEMS_PER_CHANGE, MAX_SIZE } from '../../spacetimedb/src/limits.ts';
import {
  columnOf,
  gapAbove,
  stackLayout,
} from '../../spacetimedb/src/stack.ts';
import {
  bounds,
  boxBetween,
  encloses,
  intersects,
  legalBox,
  mapBox,
  moveBox,
  resizeBox,
  type Box,
  type Handle,
  type Point,
} from '../board/geometry.ts';
import { visibleBox } from '../board/camera.ts';
import { holderOf, select, selectionOf } from '../board/selection.ts';
import type { Session } from '../board/session.ts';
import { snap, type Guide } from '../board/snap.ts';
import { viewOf } from '../items/index.ts';
import { SelectPreview } from './SelectPreview.tsx';
import type { Gesture, Tool } from './types.ts';

declare module '../board/session.ts' {
  interface Draft {
    marquee?: Box;
    guides?: Guide[];
  }
}

/** Screen pixels a press may wander before it counts as a drag. */
const SLOP = 3;
/** Screen pixels within which a drag snaps to another item's lines. */
const SNAP = 6;

const boxesOf = (s: Session, ids: readonly bigint[]) => {
  const boxes = new Map<bigint, Box>();
  for (const id of ids) {
    const box = s.motion.boxOf(id);
    if (box) boxes.set(id, box);
  }
  return boxes;
};

const commit = async (s: Session) => {
  const boxes = s.motion.drop();
  if (boxes.size === 0) return;
  await s.call('transformItems', {
    boxes: [...boxes].map(([id, b]) => ({ id, ...legalBox(b) })),
  });
  s.motion.settled(boxes.keys());
};

/** `ids`, and what lies inside any frame among them that nobody else holds. */
const withContents = (s: Session, ids: readonly bigint[]) => {
  const items = s.data.get().items;
  const frames = ids.flatMap(id => {
    const item = items.get(id);
    return item && viewOf(item).back ? [s.motion.shownBox(item)] : [];
  });
  if (!frames.length) return ids;
  const taken = new Set(ids);
  const inside = [...items.values()].filter(
    item =>
      !taken.has(item.id) &&
      !holderOf(s, item.id) &&
      frames.some(f => encloses(f, s.motion.shownBox(item)))
  );
  if (ids.length + inside.length > ITEMS_PER_CHANGE) {
    s.ui.notify('Too much inside to move together');
    return ids;
  }
  return [...ids, ...inside.map(item => item.id)];
};

/**
 * Where notes dragged over a column will land, as the server stacks them,
 * and the line that shows it.
 */
const landing = (s: Session, from: ReadonlyMap<bigint, Box>, outer: Box) => {
  const items = [...s.data.get().items.values()];
  const columns = items.flatMap(item =>
    item.kind.tag === 'Frame' && item.kind.value.column
      ? [{ id: item.id, z: item.z, box: s.motion.shownBox(item) }]
      : []
  );
  const staying = new Map<bigint, { id: bigint; box: Box }[]>();
  for (const item of items) {
    if (item.kind.tag !== 'Note' || from.has(item.id)) continue;
    const box = s.motion.shownBox(item);
    const column = columnOf(columns, box);
    if (!column) continue;
    const cards = staying.get(column.id) ?? [];
    cards.push({ id: item.id, box });
    staying.set(column.id, cards);
  }
  return (dx: number, dy: number) => {
    const column = columnOf(columns, moveBox(outer, dx, dy));
    if (!column) return undefined;
    const cards = [...from].map(([id, b]) => ({ id, box: moveBox(b, dx, dy) }));
    const { slots, height } = stackLayout(column.box, [
      ...(staying.get(column.id) ?? []),
      ...cards,
    ]);
    if (height > MAX_SIZE) return undefined;
    const boxes = new Map(cards.map(({ id }) => [id, slots.get(id)!]));
    const first = [...boxes.values()].reduce((a, b) => (b.y < a.y ? b : a));
    const guide: Guide = {
      axis: 'y',
      at: gapAbove(first),
      from: first.x,
      to: first.x + first.width,
    };
    return { boxes, guide };
  };
};

const drag = (
  s: Session,
  ids: readonly bigint[],
  start: Point,
  onClick: () => void,
  onMoved: () => void
): Gesture => {
  const from = boxesOf(s, ids);
  const outer = bounds(from.values());
  const view = visibleBox(s.camera.get(), s.screen.get());
  const targets = [...s.data.get().items.values()]
    .filter(item => !from.has(item.id))
    .map(s.motion.shownBox)
    .filter(box => intersects(box, view));
  // A dragged column carries its notes, so they don't land anywhere new.
  const items = [...from.keys()].map(id => s.data.get().items.get(id));
  const notes = new Map(
    [...from].filter((_, i) => items[i]?.kind.tag === 'Note')
  );
  const notesBox = bounds(notes.values());
  const land =
    notesBox && !items.some(i => i?.kind.tag === 'Frame' && i.kind.value.column)
      ? landing(s, notes, notesBox)
      : undefined;
  let moved = false;
  let shown = new Map<bigint, Box>();
  let landed: Map<bigint, Box> | undefined;
  return {
    move({ at, e }) {
      let dx = at.x - start.x;
      let dy = at.y - start.y;
      const { zoom } = s.camera.get();
      moved ||= Math.hypot(dx, dy) * zoom > SLOP;
      if (!moved) return;
      const into = land?.(dx, dy);
      landed = into?.boxes;
      if (into) s.draft.set({ guides: [into.guide] });
      else if (outer && !e.altKey) {
        const snapped = snap(moveBox(outer, dx, dy), targets, SNAP / zoom);
        dx += snapped.dx;
        dy += snapped.dy;
        s.draft.set({ guides: snapped.guides });
      } else s.draft.set({});
      dx = Math.round(dx);
      dy = Math.round(dy);
      shown = new Map([...from].map(([id, b]) => [id, moveBox(b, dx, dy)]));
      s.motion.preview(shown);
      s.pointer.move(at.x, at.y, { tag: 'Drag', value: { dx, dy } });
    },
    up() {
      s.draft.set({});
      if (landed) s.motion.preview(new Map([...shown, ...landed]));
      if (moved) void commit(s).then(onMoved);
      else onClick();
    },
    cancel: () => {
      s.draft.set({});
      s.motion.cancel();
    },
  };
};

const resize = (
  s: Session,
  ids: readonly bigint[],
  handle: Handle
): Gesture | undefined => {
  const from = boxesOf(s, ids);
  const outer = bounds(from.values());
  if (!outer) return undefined;
  const items = s.data.get().items;
  const shaped =
    ids.length > 1 || ids.some(id => viewOf(items.get(id)!).keepRatio);
  return {
    move({ at, e }) {
      const to = resizeBox(outer, handle, at, shaped !== e.shiftKey);
      s.motion.preview(
        new Map([...from].map(([id, b]) => [id, mapBox(b, outer, to)]))
      );
      // A group may be wider than one item can be, so only rounded.
      s.pointer.move(at.x, at.y, {
        tag: 'Resize',
        value: {
          x: Math.round(to.x),
          y: Math.round(to.y),
          width: Math.max(1, Math.round(to.width)),
          height: Math.max(1, Math.round(to.height)),
        },
      });
    },
    up: () => void commit(s),
    cancel: () => s.motion.cancel(),
  };
};

const marquee = (
  s: Session,
  start: Point,
  adding: readonly bigint[]
): Gesture => {
  let box: Box = { ...start, width: 0, height: 0 };
  return {
    move({ at }) {
      box = boxBetween(start, at);
      s.draft.set({ marquee: box });
      s.pointer.move(at.x, at.y, { tag: 'Move' });
    },
    up() {
      s.draft.set({});
      const hit = [...s.data.get().items.values()]
        .filter(item => {
          const b = s.motion.shownBox(item);
          // A frame is taken only whole, so a box drawn inside one misses it.
          const hit = viewOf(item).back ? encloses(box, b) : intersects(box, b);
          return hit && !holderOf(s, item.id);
        })
        .map(item => item.id);
      void select(s, [...new Set([...adding, ...hit])]);
    },
    cancel: () => s.draft.set({}),
  };
};

export const selectTool: Tool = {
  label: 'Select',
  key: 'V',
  icon: 'M5 3l14 7-6 2-2 6z',
  cursor: 'default',
  down(s, { at, e, target }) {
    const selected = selectionOf(s);
    switch (target.kind) {
      case 'handle':
        return resize(s, selected, target.handle);
      case 'link':
        if (selected.length) void select(s, []);
        s.ui.patch({ link: target.id });
        return undefined;
      case 'item': {
        const { id } = target;
        const holder = holderOf(s, id);
        if (holder) {
          s.ui.notify(`${holder.name} has that selected`);
          return undefined;
        }
        if (e.shiftKey) {
          void select(
            s,
            selected.includes(id)
              ? selected.filter(x => x !== id)
              : [...selected, id]
          );
          return undefined;
        }
        const ids = selected.includes(id) ? selected : [id];
        // A frame carries what lies inside it, held only while it moves.
        const moving = withContents(s, ids);
        if (moving !== selected) void select(s, moving);
        return drag(
          s,
          moving,
          at,
          () => {
            if (moving.length > 1) void select(s, [id]);
          },
          () => {
            if (moving !== ids) void select(s, ids);
          }
        );
      }
      case 'empty':
        s.ui.patch({ link: undefined });
        if (!e.shiftKey && selected.length) void select(s, []);
        return marquee(s, at, e.shiftKey ? selected : []);
    }
  },
  Preview: SelectPreview,
};
