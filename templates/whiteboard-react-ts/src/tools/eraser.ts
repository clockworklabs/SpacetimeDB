import { ITEMS_PER_CHANGE } from '../../spacetimedb/src/limits.ts';
import type { Point } from '../board/geometry.ts';
import { viewOf } from '../items/index.ts';
import type { Tool } from './types.ts';

/** In screen pixels. */
const RADIUS = 10;

export const eraserTool: Tool = {
  label: 'Eraser',
  key: 'E',
  icon: 'M8 20h12M5 15l9-9 5 5-7 7H9zM9 11l5 5',
  cursor: 'cell',
  down(s, { at }) {
    const found = new Set<bigint>();
    const meId = s.me()?.id;
    const sweep = (p: Point) => {
      const { items, points, selection } = s.data.get();
      const radius = RADIUS / s.camera.get().zoom;
      const before = found.size;
      for (const item of items.values()) {
        const holder = selection.get(item.id)?.presenceId;
        if (found.has(item.id) || (holder !== undefined && holder !== meId))
          continue;
        if (viewOf(item).erases?.(item, points.get(item.id), p, radius))
          found.add(item.id);
      }
      if (found.size > before) s.draft.set({ removing: new Set(found) });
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
