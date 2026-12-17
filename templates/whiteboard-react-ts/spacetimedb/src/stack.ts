// Column layout, shared with the client so a dropped card lands where its
// preview showed. No server imports.
import type { Box } from './items/types';
import { MIN_SIZE } from './limits';

type Card = { id: bigint; box: Box };
type Column = { id: bigint; z: number; box: Box };

/** Room for the frame's title above the cards. */
const TOP = 56;
const SIDE = 16;
const GAP = 12;

export const centerOf = (b: Box) => ({
  x: b.x + b.width / 2,
  y: b.y + b.height / 2,
});

export const contains = (b: Box, p: { x: number; y: number }) =>
  p.x >= b.x && p.x <= b.x + b.width && p.y >= b.y && p.y <= b.y + b.height;

/** The topmost column under the card's center. */
export const columnOf = <C extends Column>(
  columns: readonly C[],
  card: Box
) => {
  const at = centerOf(card);
  let top: C | undefined;
  for (const c of columns)
    if (contains(c.box, at) && (!top || c.z > top.z)) top = c;
  return top;
};

/**
 * Stacks cards top to bottom by their centers, as wide as the column, and the
 * column height that fits them, which may pass MAX_SIZE. Laying out a stacked
 * column changes nothing.
 */
export const stackLayout = (column: Box, cards: readonly Card[]) => {
  const order = [...cards].sort(
    (a, b) =>
      centerOf(a.box).y - centerOf(b.box).y ||
      (a.id < b.id ? -1 : a.id > b.id ? 1 : 0)
  );
  const width = Math.max(MIN_SIZE, column.width - SIDE * 2);
  const slots = new Map<bigint, Box>();
  let y = column.y + TOP;
  for (const { id, box } of order) {
    slots.set(id, { x: column.x + SIDE, y, width, height: box.height });
    y += box.height + GAP;
  }
  const fit = order.length ? y - GAP + SIDE - column.y : 0;
  return { slots, height: Math.max(column.height, fit) };
};

/** The line between a slot and the card above it. */
export const gapAbove = (slot: Box) => slot.y - GAP / 2;
