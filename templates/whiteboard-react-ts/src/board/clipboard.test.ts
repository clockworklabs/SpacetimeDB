import { describe, expect, it } from 'vitest';
import type { Item, Link, StrokePoints } from '../module_bindings/types.ts';
import { TEXT_LENGTH } from '../../spacetimedb/src/limits.ts';
import { copyText, keepOnly, pasteFrom } from './clipboard.ts';

const item = (id: bigint, x: number): Item => ({
  id,
  boardId: 1n,
  x,
  y: 0,
  width: 100,
  height: 100,
  z: 1,
  color: 2,
  stamp: 1n,
  kind: { tag: 'Note', value: { text: `n${id}` } },
});

describe('clipboard', () => {
  it('round-trips items and the arrows among them, centered on the pointer', () => {
    const items = [item(1n, 0), item(2n, 200)];
    const links: Link[] = [
      { id: 9n, boardId: 1n, fromItemId: 1n, toItemId: 2n },
      { id: 10n, boardId: 1n, fromItemId: 2n, toItemId: 99n },
    ];
    const text = copyText(items, new Map<bigint, StrokePoints>(), links);
    const pasted = pasteFrom(text, { x: 1000, y: 1000 }, 0);
    expect(pasted.links).toEqual([{ from: 0, to: 1 }]);
    expect(pasted.items.map(i => [i.x, i.y])).toEqual([
      [850, 950],
      [1050, 950],
    ]);
    expect(pasted.items[0].kind).toEqual({
      tag: 'Note',
      value: { text: 'n1' },
    });
  });

  it('turns plain text into a note and ignores blank text', () => {
    const { items } = pasteFrom(' hello ', { x: 0, y: 0 }, 3);
    expect(items).toHaveLength(1);
    expect(items[0]).toMatchObject({
      color: 3,
      kind: { tag: 'Note', value: { text: 'hello' } },
    });
    expect(pasteFrom('  ', { x: 0, y: 0 }, 0).items).toEqual([]);
  });

  const at = { x: 0, y: 0 };

  it('cuts long text to what a note holds', () => {
    const { items } = pasteFrom('a'.repeat(TEXT_LENGTH + 5), at, 0);
    expect(items[0].kind).toEqual({
      tag: 'Note',
      value: { text: 'a'.repeat(TEXT_LENGTH) },
    });
  });

  it('pastes nothing for our format with no items or no links', () => {
    const empty = JSON.stringify({
      format: 'whiteboard/v1',
      items: [],
      links: [],
    });
    expect(pasteFrom(empty, at, 0).items).toEqual([]);
    const noLinks = JSON.stringify({ format: 'whiteboard/v1', items: [] });
    expect(pasteFrom(noLinks, at, 0).items).toEqual([]);
  });

  it('keeps the arrows among the items it keeps', () => {
    const pasted = (n: number) => ({
      x: n,
      y: 0,
      width: 100,
      height: 100,
      color: 0,
      kind: { tag: 'Note' as const, value: { text: `n${n}` } },
      points: undefined,
    });
    const kept = keepOnly(
      {
        items: [pasted(0), pasted(1), pasted(2)],
        links: [
          { from: 0, to: 2 },
          { from: 0, to: 1 },
        ],
      },
      item => item.x !== 1
    );
    expect(kept.items.map(i => i.x)).toEqual([0, 2]);
    expect(kept.links).toEqual([{ from: 0, to: 1 }]);
    expect(kept.dropped).toBe(1);
  });

  it('keeps picture ids as numbers', () => {
    const picture: Item = {
      ...item(1n, 0),
      kind: { tag: 'Image', value: { imageId: 42n } },
    };
    const text = copyText([picture], new Map(), []);
    const { items } = pasteFrom(text, { x: 0, y: 0 }, 0);
    expect(items[0].kind).toEqual({ tag: 'Image', value: { imageId: 42n } });
  });
});
