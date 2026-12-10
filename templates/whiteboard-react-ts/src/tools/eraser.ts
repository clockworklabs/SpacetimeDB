import { ITEMS_PER_CHANGE } from '../../spacetimedb/src/limits.ts';
import type { Point } from '../board/geometry.ts';
import type { Session } from '../board/session.ts';
import { viewOf } from '../items/index.ts';
import type { Tool } from './types.ts';

/** Eraser radius in screen pixels. */
const RADIUS = 10;

const hits = (s: Session, at: Point, found: Set<bigint>) => {
  const { items, points, selection } = s.data.get();
  const radius = RADIUS / s.camera.get().zoom;
  let added = false;
  for (const item of items.values()) {
    if (found.has(item.id) || selection.has(item.id)) continue;
    if (viewOf(item).erases?.(item, points.get(item.id), at, radius)) {
      found.add(item.id);
      added = true;
    }
  }
  return added;
};

export const eraserTool: Tool = {
  label: 'Eraser',
  key: 'E',
  icon: 'M8 20h12M5 15l9-9 5 5-7 7H9zM9 11l5 5',
  cursor: 'cell',
  down(s, { at }) {
    const found = new Set<bigint>();
    const sweep = (p: Point) => {
      if (hits(s, p, found)) s.draft.set({ removing: new Set(found) });
    };
    sweep(at);
    return {
      move({ at }) {
        sweep(at);
        s.pointer.move(at.x, at.y, { tag: 'Move' });
      },
      async up() {
        const shown = s.draft.get();
        const ids = [...found];
        for (let i = 0; i < ids.length; i += ITEMS_PER_CHANGE) {
          await s.call('eraseItems', {
            itemIds: ids.slice(i, i + ITEMS_PER_CHANGE),
          });
        }
        if (s.draft.get() === shown) s.draft.set({});
      },
      cancel: () => s.draft.set({}),
    };
  },
};
