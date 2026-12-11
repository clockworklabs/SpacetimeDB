import type { Box } from './geometry.ts';

/** A guide line at `at` on its axis, from `from` to `to` along the other. */
export type Guide = { axis: Axis; at: number; from: number; to: number };

type Axis = 'x' | 'y';
const SIZE = { x: 'width', y: 'height' } as const;

const lines = (b: Box, axis: Axis) => {
  const start = b[axis];
  const size = b[SIZE[axis]];
  return [start, start + size / 2, start + size];
};

/**
 * The shift, no further than `reach` on each axis, that lines up an edge or
 * center of `box` with one of a target's, and the guides that show it.
 */
export const snap = (box: Box, targets: readonly Box[], reach: number) => {
  const nearest = (axis: Axis) => {
    let best: { shift: number; at: number } | undefined;
    const mine = lines(box, axis);
    for (const t of targets) {
      for (const line of lines(t, axis)) {
        for (const own of mine) {
          const shift = line - own;
          if (
            Math.abs(shift) <= reach &&
            (!best || Math.abs(shift) < Math.abs(best.shift))
          )
            best = { shift, at: line };
        }
      }
    }
    return best;
  };
  const x = nearest('x');
  const y = nearest('y');
  const dx = x?.shift ?? 0;
  const dy = y?.shift ?? 0;
  const moved = { ...box, x: box.x + dx, y: box.y + dy };

  // A guide spans the moved box and every target on its line.
  const guide = (axis: Axis, at: number): Guide => {
    const other = axis === 'x' ? 'y' : 'x';
    const on = [moved, ...targets.filter(t => lines(t, axis).includes(at))];
    return {
      axis,
      at,
      from: Math.min(...on.map(b => b[other])),
      to: Math.max(...on.map(b => b[other] + b[SIZE[other]])),
    };
  };
  const guides: Guide[] = [];
  if (x) guides.push(guide('x', x.at));
  if (y) guides.push(guide('y', y.at));
  return { dx, dy, guides };
};
