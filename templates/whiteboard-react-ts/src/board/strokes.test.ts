import { describe, expect, it } from 'vitest';
import {
  COORD_LIMIT,
  MAX_SIZE,
  MIN_SIZE,
  POINTS_PER_STROKE,
  THICKNESSES,
} from '../../spacetimedb/src/limits.ts';
import { STROKE_PAD, strokeFrom } from './strokes.ts';

const line = (n: number, length: number) =>
  Array.from({ length: n }, (_, i) => ({
    x: (i / Math.max(1, n - 1)) * length,
    y: Math.sin(i) * 10,
    pressure: 128,
  }));

// Mirrors the checks in spacetimedb/src/items/stroke.ts and store.ts, and
// the integer columns in schema.ts.
describe('strokes from the pen', () => {
  for (const thickness of THICKNESSES) {
    it(`fit the server's limits at width ${thickness}`, () => {
      const reach = MAX_SIZE - STROKE_PAD * 2;
      for (const gesture of [
        line(1, 0),
        line(2, 3),
        line(500, reach),
        line(10_000, reach),
      ]) {
        const { x, y, width, height, points } = strokeFrom(gesture, thickness)!;
        const { baseWidth, baseHeight } = points;
        const ints = [x, y, width, height, baseWidth, baseHeight];
        for (const p of points.points) ints.push(p.x, p.y);
        expect(ints.every(Number.isInteger)).toBe(true);
        expect(Math.max(Math.abs(x), Math.abs(y))).toBeLessThanOrEqual(
          COORD_LIMIT
        );
        expect(Math.min(width, height)).toBeGreaterThanOrEqual(MIN_SIZE);
        expect(Math.max(width, height)).toBeLessThanOrEqual(MAX_SIZE);
        expect(Math.min(baseWidth, baseHeight)).toBeGreaterThanOrEqual(
          MIN_SIZE
        );
        expect(points.points.length).toBeGreaterThanOrEqual(2);
        expect(points.points.length).toBeLessThanOrEqual(POINTS_PER_STROKE);
        for (const p of points.points) {
          expect(
            p.x >= 0 && p.x <= baseWidth && p.y >= 0 && p.y <= baseHeight
          ).toBe(true);
        }
      }
    });
  }
});
