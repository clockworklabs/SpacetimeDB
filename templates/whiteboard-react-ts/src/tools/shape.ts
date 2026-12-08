import { addAndEdit } from '../board/create.ts';
import {
  boxAround,
  boxBetween,
  legalBox,
  type Box,
} from '../board/geometry.ts';
import { SHAPE_SIZE } from '../config.ts';
import { ShapePreview } from './ShapePreview.tsx';
import type { Tool } from './types.ts';

declare module '../board/session.ts' {
  interface Draft {
    shape?: Box;
  }
}

/** Smaller drags are taken as a click and get the default size. */
const MIN_DRAG = 16;

export const shapeTool: Tool = {
  label: 'Shape',
  key: 'S',
  icon: 'M3 4h10v10H3zM12 16a4 4 0 1 0 8 0a4 4 0 1 0-8 0',
  cursor: 'crosshair',
  down(s, { at: start }) {
    let box: Box | undefined;
    return {
      move({ at }) {
        box = boxBetween(start, at);
        s.draft.set({ shape: box });
        s.pointer.move(at.x, at.y, { tag: 'Move' });
      },
      up() {
        s.draft.set({});
        const { color, shape } = s.ui.get();
        const drawn =
          box && box.width >= MIN_DRAG && box.height >= MIN_DRAG
            ? box
            : boxAround(start, SHAPE_SIZE);
        void addAndEdit(s, () =>
          s.call('addShape', {
            ...legalBox(drawn),
            color,
            shape: { tag: shape },
            text: '',
          })
        );
      },
      cancel: () => s.draft.set({}),
    };
  },
  Preview: ShapePreview,
};
