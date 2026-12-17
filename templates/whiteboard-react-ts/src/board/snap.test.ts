import { describe, expect, it } from 'vitest';
import { snap } from './snap.ts';

const target = { x: 100, y: 100, width: 100, height: 100 };

describe('snap', () => {
  it('lines up the nearest edge or center within reach', () => {
    const box = { x: 303, y: 147, width: 50, height: 50 };
    // Nothing lines up across; the top is 3 above the target's center.
    expect(snap(box, [target], 4)).toMatchObject({ dx: 0, dy: 3 });
  });

  it('draws a guide across the box and the targets on its line', () => {
    const box = { x: 202, y: 400, width: 40, height: 40 };
    const { dx, guides } = snap(box, [target], 5);
    expect(dx).toBe(-2);
    expect(guides).toEqual([{ axis: 'x', at: 200, from: 100, to: 440 }]);
  });

  it('leaves boxes out of reach alone', () => {
    const box = { x: 500, y: 500, width: 10, height: 10 };
    expect(snap(box, [target], 6)).toEqual({ dx: 0, dy: 0, guides: [] });
  });
});
