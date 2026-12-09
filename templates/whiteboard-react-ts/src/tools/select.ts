import { ITEMS_PER_CHANGE } from '../../spacetimedb/src/limits.ts';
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
import type { Item } from '../module_bindings/types.ts';
import { SelectPreview } from './SelectPreview.tsx';
import type { Gesture, Tool, ToolEvent } from './types.ts';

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

/** Sends the gesture's boxes; on refusal they snap back. */
const commit = async (s: Session) => {
  const boxes = s.motion.drop();
  if (boxes.size === 0) return;
  const ok = await s.call('transformItems', {
    boxes: [...boxes].map(([id, b]) => ({ id, ...legalBox(b) })),
  });
  if (!ok) s.motion.refused(boxes.keys());
};

/** `ids`, and what lies inside any frame among them that nobody else holds. */
const withContents = (s: Session, ids: readonly bigint[]) => {
  const boxOf = (item: Item) => s.motion.boxOf(item.id) ?? item;
  const items = s.data.get().items;
  const frames = ids.flatMap(id => {
    const item = items.get(id);
    return item && viewOf(item).back ? [boxOf(item)] : [];
  });
  if (!frames.length) return ids;
  const taken = new Set(ids);
  const inside = [...items.values()].filter(
    item =>
      !taken.has(item.id) &&
      !holderOf(s, item.id) &&
      frames.some(f => encloses(f, boxOf(item)))
  );
  if (ids.length + inside.length > ITEMS_PER_CHANGE) {
    s.ui.notify('Too much inside to move together');
    return ids;
  }
  return [...ids, ...inside.map(item => item.id)];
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
  // Lines to snap to: items on screen that aren't moving.
  const view = visibleBox(s.camera.get(), s.screen.get());
  const targets = [...s.data.get().items.values()]
    .filter(item => !from.has(item.id))
    .map(item => s.motion.boxOf(item.id) ?? item)
    .filter(box => intersects(box, view));
  let moved = false;
  return {
    move({ at, e }) {
      let dx = at.x - start.x;
      let dy = at.y - start.y;
      const { zoom } = s.camera.get();
      moved ||= Math.hypot(dx, dy) * zoom > SLOP;
      if (!moved) return;
      // Alt drags freely.
      if (outer && !e.altKey) {
        const snapped = snap(moveBox(outer, dx, dy), targets, SNAP / zoom);
        dx += snapped.dx;
        dy += snapped.dy;
        s.draft.set({ guides: snapped.guides });
      } else s.draft.set({});
      dx = Math.round(dx);
      dy = Math.round(dy);
      s.motion.preview(
        new Map([...from].map(([id, b]) => [id, moveBox(b, dx, dy)]))
      );
      s.pointer.move(at.x, at.y, { tag: 'Drag', value: { dx, dy } });
    },
    up() {
      s.draft.set({});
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
          const b = s.motion.boxOf(item.id) ?? item;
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

const down = (
  s: Session,
  { at, e, target }: ToolEvent
): Gesture | undefined => {
  const selected = selectionOf(s);
  switch (target.kind) {
    case 'handle':
      return resize(s, selected, target.handle);
    case 'link':
      s.ui.patch({ link: target.id });
      if (selected.length) void select(s, []);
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
};

export const selectTool: Tool = {
  label: 'Select',
  key: 'V',
  icon: 'M5 3l14 7-6 2-2 6z',
  cursor: 'default',
  down,
  Preview: SelectPreview,
};
