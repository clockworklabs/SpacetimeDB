import {
  bounds,
  boxBetween,
  intersects,
  legalBox,
  mapBox,
  moveBox,
  resizeBox,
  type Box,
  type Handle,
  type Point,
} from '../board/geometry.ts';
import { holderOf, select, selectionOf } from '../board/selection.ts';
import type { Session } from '../board/session.ts';
import { viewOf } from '../items/index.ts';
import { SelectPreview } from './SelectPreview.tsx';
import type { Gesture, Tool, ToolEvent } from './types.ts';

declare module '../board/session.ts' {
  interface Draft {
    marquee?: Box;
  }
}

/** Screen pixels a press may wander before it counts as a drag. */
const SLOP = 3;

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

const drag = (
  s: Session,
  ids: readonly bigint[],
  start: Point,
  onClick: () => void
): Gesture => {
  const from = boxesOf(s, ids);
  let moved = false;
  return {
    move({ at }) {
      const dx = Math.round(at.x - start.x);
      const dy = Math.round(at.y - start.y);
      moved ||= Math.hypot(dx, dy) * s.camera.get().zoom > SLOP;
      if (!moved) return;
      s.motion.preview(
        new Map([...from].map(([id, b]) => [id, moveBox(b, dx, dy)]))
      );
      s.pointer.move(at.x, at.y, { tag: 'Drag', value: { dx, dy } });
    },
    up() {
      if (moved) void commit(s);
      else onClick();
    },
    cancel: () => s.motion.cancel(),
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
        .filter(
          item =>
            intersects(box, s.motion.boxOf(item.id) ?? item) &&
            !holderOf(s, item.id)
        )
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
      if (ids !== selected) void select(s, ids);
      return drag(s, ids, at, () => {
        if (ids.length > 1) void select(s, [id]);
      });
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
