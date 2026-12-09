import type { Box } from './geometry.ts';

/** A guide line at `at` on its axis, from `from` to `to` along the other. */
export type Guide = { axis: 'x' | 'y'; at: number; from: number; to: number };

const lines = (start: number, size: number) => [
  start,
  start + size / 2,
  start + size,
];

/**
 * The shift, no further than `reach` on each axis, that lines up an edge or
 * center of `box` with one of a target's, and the guides that show it.
 */
export const snap = (box: Box, targets: readonly Box[], reach: number) => {
  const nearest = (pos: 'x' | 'y', size: 'width' | 'height') => {
    let best: { shift: number; at: number } | undefined;
    const mine = lines(box[pos], box[size]);
    for (const t of targets) {
      for (const line of lines(t[pos], t[size])) {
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
  const x = nearest('x', 'width');
  const y = nearest('y', 'height');
  const dx = x?.shift ?? 0;
  const dy = y?.shift ?? 0;
  const moved = { ...box, x: box.x + dx, y: box.y + dy };

  // A guide spans the moved box and every target on its line.
  const guide = (
    axis: 'x' | 'y',
    at: number,
    pos: 'x' | 'y',
    size: 'width' | 'height'
  ): Guide => {
    const other = pos === 'x' ? 'y' : 'x';
    const span = other === 'x' ? 'width' : 'height';
    const on = [
      moved,
      ...targets.filter(t => lines(t[pos], t[size]).includes(at)),
    ];
    return {
      axis,
      at,
      from: Math.min(...on.map(b => b[other])),
      to: Math.max(...on.map(b => b[other] + b[span])),
    };
  };
  const guides: Guide[] = [];
  if (x) guides.push(guide('x', x.at, 'x', 'width'));
  if (y) guides.push(guide('y', y.at, 'y', 'height'));
  return { dx, dy, guides };
};
