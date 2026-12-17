import { describe, expect, it } from 'vitest';
import type { Item, StrokePoints } from '../module_bindings/types.ts';
import { boardSvg } from './export.ts';

const measure = (text: string, size: number) => text.length * size * 0.55;

const base = {
  boardId: 1n,
  z: 1,
  color: 0,
  stamp: 1n,
  width: 160,
  height: 140,
};
const note: Item = {
  ...base,
  id: 1n,
  x: 0,
  y: 0,
  kind: { tag: 'Note', value: { text: 'a <b> & c' } },
};
const stroke: Item = {
  ...base,
  id: 2n,
  x: 300,
  y: 0,
  z: 2,
  kind: { tag: 'Stroke', value: { thickness: 3 } },
};
const points = new Map<bigint, StrokePoints>([
  [
    2n,
    {
      itemId: 2n,
      boardId: 1n,
      baseWidth: 160,
      baseHeight: 140,
      points: [
        { x: 0, y: 0, pressure: 128 },
        { x: 100, y: 100, pressure: 128 },
      ],
    },
  ],
]);

describe('export', () => {
  it('is empty for an empty board', () => {
    expect(boardSvg([], new Map(), [], measure)).toBeUndefined();
  });

  it('frames every item with a margin and escapes text', () => {
    const doc = boardSvg(
      [stroke, note],
      points,
      [{ id: 1n, boardId: 1n, fromItemId: 1n, toItemId: 2n }],
      measure
    )!;
    expect(doc.width).toBe(460 + 96);
    expect(doc.svg).toContain('viewBox="-48 -48 556 236"');
    expect(doc.svg).toContain('a &#60;b&#62; &#38; c');
    expect(doc.svg).not.toContain('<b>');
    expect(doc.svg.indexOf('<rect x="0"')).toBeLessThan(
      doc.svg.indexOf('<path transform')
    );
    expect(doc.svg).toContain('marker-end="url(#head)"');
  });
});
