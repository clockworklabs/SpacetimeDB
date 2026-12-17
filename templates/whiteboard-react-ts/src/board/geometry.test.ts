import { describe, expect, it } from 'vitest';
import { arrowBox, arrowPath, bounds, contains } from './geometry.ts';

/** Points along the cubic curve an arrow path draws. */
const curve = (d: string) => {
  const [x0, y0, x1, y1, x2, y2, x3, y3] = d.match(/-?[\d.]+/g)!.map(Number);
  return Array.from({ length: 33 }, (_, i) => {
    const t = i / 32;
    const u = 1 - t;
    const w = [u * u * u, 3 * u * u * t, 3 * u * t * t, t * t * t];
    return {
      x: w[0] * x0 + w[1] * x1 + w[2] * x2 + w[3] * x3,
      y: w[0] * y0 + w[1] * y1 + w[2] * y2 + w[3] * y3,
    };
  });
};

describe('arrow box', () => {
  it('holds the whole curve, even where it leaves its items', () => {
    const wide = { x: -2000, y: -20, width: 4000, height: 40 };
    const note = { x: -2580, y: -190, width: 160, height: 140 };
    const points = curve(arrowPath(wide, note));
    const box = arrowBox(wide, note);
    expect(points.every(p => contains(box, p))).toBe(true);
    expect(Math.min(...points.map(p => p.y))).toBeLessThan(
      bounds([wide, note])!.y
    );
  });
});
