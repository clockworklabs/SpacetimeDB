import { addAndEdit } from '../board/create.ts';
import {
  boxAround,
  boxBetween,
  legalBox,
  type Box,
} from '../board/geometry.ts';
import { FRAME_SIZE } from '../config.ts';
import { FramePreview } from './FramePreview.tsx';
import type { Tool } from './types.ts';

declare module '../board/session.ts' {
  interface Draft {
    frame?: Box;
  }
}

/** Smaller drags are taken as a click and get the default size. */
const MIN_DRAG = 16;

export const frameTool: Tool = {
  label: 'Frame',
  key: 'F',
  icon: 'M7 3v18M17 3v18M3 7h18M3 17h18',
  cursor: 'crosshair',
  down(s, { at: start }) {
    let box: Box | undefined;
    return {
      move({ at }) {
        box = boxBetween(start, at);
        s.draft.set({ frame: box });
        s.pointer.move(at.x, at.y, { tag: 'Move' });
      },
      up() {
        s.draft.set({});
        const drawn =
          box && box.width >= MIN_DRAG && box.height >= MIN_DRAG
            ? box
            : boxAround(start, FRAME_SIZE);
        void addAndEdit(s, () =>
          s.call('addFrame', {
            ...legalBox(drawn),
            color: s.ui.get().color,
            title: '',
          })
        );
      },
      cancel: () => s.draft.set({}),
    };
  },
  Preview: FramePreview,
};
