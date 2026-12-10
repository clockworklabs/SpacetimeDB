import { addAndEdit } from '../board/create.ts';
import {
  boxAt,
  boxBetween,
  legalBox,
  type Box,
  type Point,
} from '../board/geometry.ts';
import type { Session } from '../board/session.ts';
import type { Gesture } from './types.ts';

declare module '../board/session.ts' {
  interface Draft {
    box?: Box;
  }
}

/** Smaller drags are taken as a click and get the default size. */
const MIN_DRAG = 16;

/** Drags out a box, then adds an item in it and opens its text. */
export const dragBox = (
  s: Session,
  start: Point,
  size: { width: number; height: number },
  add: (box: Box) => Promise<boolean>
): Gesture => {
  let box: Box | undefined;
  return {
    move({ at }) {
      box = boxBetween(start, at);
      s.draft.set({ box });
      s.pointer.move(at.x, at.y, { tag: 'Move' });
    },
    up() {
      s.draft.set({});
      const drawn =
        box && box.width >= MIN_DRAG && box.height >= MIN_DRAG
          ? legalBox(box)
          : boxAt(start, size);
      void addAndEdit(s, () => add(drawn));
    },
    cancel: () => s.draft.set({}),
  };
};
