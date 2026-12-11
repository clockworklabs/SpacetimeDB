import { describe, expect, it } from 'vitest';
import { stackLayout } from './stack';
import {
  CODE,
  items,
  m,
  newTest,
  note,
  onBoard,
  pasteNote,
  type Test,
} from './test/harness';

const COLUMN = { x: 0, y: 0, width: 300, height: 400, color: 1, title: '' };

const boxOf = (test: Test, id: bigint) => {
  const { x, y, width, height } = test.db.item.id.find(id)!;
  return { x, y, width, height };
};

/** A column with notes added at these heights, top to bottom by id. */
const column = (ys: number[], isColumn = true) => {
  const test = newTest();
  const [alice] = onBoard(test, CODE, 'alice');
  alice.call(m.addFrame, { ...COLUMN, column: isColumn });
  for (const y of ys) alice.call(m.addNote, { ...note(), x: 40, y });
  const [frame, ...cards] = items(test).map(i => i.id);
  return { test, alice, frame, cards };
};

const move = (
  { test, alice }: ReturnType<typeof column>,
  id: bigint,
  to: { x: number; y: number }
) => {
  alice.call(m.selectItems, { itemIds: [id] });
  alice.call(m.transformItems, { boxes: [{ id, ...boxOf(test, id), ...to }] });
};

describe('columns', () => {
  it('lays out a stacked column the same again', () => {
    const cards = [300, 10, 150].map((y, i) => ({
      id: BigInt(i),
      box: { x: 5, y, width: 100, height: 80 },
    }));
    const frame = { x: 0, y: 0, width: 300, height: 200 };
    const first = stackLayout(frame, cards);
    const again = stackLayout(
      { ...frame, height: first.height },
      [...first.slots].map(([id, box]) => ({ id, box }))
    );
    expect(again).toEqual(first);
    expect([...first.slots.keys()]).toEqual([1n, 2n, 0n]);
  });

  it('stacks notes added in a column, as wide as it is', () => {
    const { test, cards } = column([60, 200, -20]);
    const [first, second, top] = cards.map(id => boxOf(test, id));
    expect(top).toEqual({ x: 16, y: 56, width: 268, height: 140 });
    expect(first).toEqual({ x: 16, y: 208, width: 268, height: 140 });
    expect(second.y).toBe(360);
  });

  it('leaves notes in a plain frame where they are', () => {
    const { test, cards } = column([200, 60], false);
    expect(boxOf(test, cards[0])).toMatchObject({ x: 40, y: 200 });
  });

  it('closes the gap when a card leaves, and undo puts it back', () => {
    const c = column([60, 150, 250]);
    const { test, alice, cards } = c;
    const before = cards.map(id => boxOf(test, id));
    move(c, cards[0], { x: 600, y: 0 });
    expect(boxOf(test, cards[1]).y).toBe(56);
    expect(boxOf(test, cards[2]).y).toBe(208);
    alice.call(m.undo, {});
    expect(cards.map(id => boxOf(test, id))).toEqual(before);
  });

  it('closes the gap when a card is deleted', () => {
    const { test, alice, cards } = column([60, 150]);
    alice.call(m.selectItems, { itemIds: [cards[0]] });
    alice.call(m.deleteItems, { itemIds: [cards[0]] });
    expect(boxOf(test, cards[1]).y).toBe(56);
  });

  it('inserts a dropped card where it lands, growing the column', () => {
    const c = column([60, 200]);
    const { test, alice, frame, cards } = c;
    alice.call(m.addNote, { ...note(), x: 600, y: 0 });
    const dropped = items(test).at(-1)!.id;
    move(c, dropped, { x: 30, y: 150 });
    expect(boxOf(test, cards[0]).y).toBe(56);
    expect(boxOf(test, dropped).y).toBe(208);
    expect(boxOf(test, cards[1]).y).toBe(360);
    expect(boxOf(test, frame).height).toBe(516);
    alice.call(m.undo, {});
    expect(boxOf(test, frame).height).toBe(400);
    expect(boxOf(test, dropped)).toMatchObject({ x: 600, y: 0 });
    alice.call(m.redo, {});
    expect(boxOf(test, dropped).y).toBe(208);
    expect(boxOf(test, frame).height).toBe(516);
  });

  it('stacks pasted cards', () => {
    const { test, alice, cards } = column([60]);
    alice.call(m.pasteItems, {
      items: [{ ...pasteNote(), x: 100, y: 300 }],
      links: [],
    });
    const pasted = items(test).at(-1)!.id;
    expect(boxOf(test, pasted)).toEqual({
      ...boxOf(test, cards[0]),
      y: 208,
      height: 100,
    });
  });

  it('moves the cards below a card that grows', () => {
    const { test, alice, cards } = column([60, 150]);
    alice.call(m.selectItems, { itemIds: [cards[0]] });
    alice.call(m.transformItems, {
      boxes: [{ id: cards[0], ...boxOf(test, cards[0]), height: 300 }],
    });
    expect(boxOf(test, cards[1]).y).toBe(368);
  });

  it('keeps its cards when moved or resized from the top', () => {
    const c = column([60, 150]);
    const { test, alice, frame, cards } = c;
    alice.call(m.selectItems, { itemIds: [frame] });
    alice.call(m.transformItems, {
      boxes: [{ id: frame, x: 0, y: 200, width: 300, height: 200 }],
    });
    expect(boxOf(test, cards[0]).y).toBe(256);
    expect(boxOf(test, cards[1]).y).toBe(408);
    alice.call(m.transformItems, {
      boxes: [{ ...boxOf(test, frame), id: frame, x: 1000 }],
    });
    expect(boxOf(test, cards[1])).toMatchObject({ x: 1016, y: 408 });
  });

  it('grows a column back when it is made too short', () => {
    const c = column([60, 200]);
    const { test, alice, frame } = c;
    alice.call(m.selectItems, { itemIds: [frame] });
    alice.call(m.transformItems, {
      boxes: [{ id: frame, ...boxOf(test, frame), height: 100 }],
    });
    expect(boxOf(test, frame).height).toBe(364);
  });

  it('refuses a card a full column has no room for', () => {
    const { test, alice } = column(Array(25).fill(100));
    expect(() => alice.call(m.addNote, { ...note(), x: 40, y: 100 })).toThrow(
      'Column is full'
    );
    expect(items(test)).toHaveLength(26);
  });

  it('leaves no undo step for a nudge the column takes back', () => {
    const c = column([60]);
    const { test, alice, cards } = c;
    const steps = test.db.history.count();
    const row = test.db.item.id.find(cards[0])!;
    alice.call(m.nudgeItems, { itemIds: [cards[0]], dx: 0, dy: 1 });
    expect(test.db.item.id.find(cards[0])).toEqual(row);
    expect(test.db.history.count()).toBe(steps);
  });
});
