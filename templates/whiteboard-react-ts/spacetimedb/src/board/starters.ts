import type { NewItem } from './store';

const WIDTH = 520;
const HEIGHT = 720;
const GAP = 40;

/** Columns side by side, centered on the view a new board opens at. */
const columns = (frames: [title: string, color: number][]): NewItem[] => {
  const left = -(frames.length * WIDTH + (frames.length - 1) * GAP) / 2;
  return frames.map(([title, color], i) => ({
    x: left + i * (WIDTH + GAP),
    y: -HEIGHT / 2,
    width: WIDTH,
    height: HEIGHT,
    color,
    kind: { tag: 'Frame', value: { title, column: true } },
  }));
};

/** What a new board starts with, by index. Colors index `ITEM_COLORS`. */
export const STARTERS: NewItem[][] = [
  [],
  columns([
    ['Went well', 1],
    ['To improve', 3],
    ['Action items', 2],
  ]),
  columns([
    ['To do', 5],
    ['Doing', 0],
    ['Done', 1],
  ]),
];
