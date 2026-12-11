import { describe, expect, it } from 'vitest';
import {
  IMAGE_BYTES,
  IMAGE_BYTES_PER_BOARD,
  ITEMS_PER_CHANGE,
  POINTS_PER_PASTE,
} from './limits';
import {
  CODE,
  items,
  m,
  newTest,
  note,
  onBoard,
  OTHER_CODE,
  pasteNote,
  points,
  selectedBy,
  stroke,
  usage,
  type Test,
} from './test/harness';

const recount = (test: Test) => {
  const u = usage(test);
  const onBoard = <R extends { boardId: bigint }>(rows: R[]) =>
    rows.filter(r => r.boardId === u.boardId);
  return {
    items: onBoard(items(test)).length,
    links: onBoard([...test.db.link.iter()]).length,
    strokePoints: onBoard([...test.db.strokePoints.iter()]).reduce(
      (n, r) => n + r.points.length,
      0
    ),
  };
};

const counters = (test: Test) => {
  const { items, links, strokePoints } = usage(test);
  return { items, links, strokePoints };
};

describe('items', () => {
  it('adds a note and selects it', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.addNote, note('first'));
    const [row] = items(test);
    expect(row.kind).toEqual({ tag: 'Note', value: { text: 'first' } });
    expect(selectedBy(test, alice)).toEqual([row.id]);
  });

  it('adds a sticker, which has no text', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    const box = { x: 0, y: 0, width: 72, height: 72 };
    expect(() => alice.call(m.addSticker, { ...box, emoji: 8 })).toThrow(
      'Unknown'
    );
    alice.call(m.addSticker, { ...box, emoji: 2 });
    const [row] = items(test);
    expect(row.kind).toEqual({ tag: 'Sticker', value: { emoji: 2 } });
    expect(selectedBy(test, alice)).toEqual([]);
  });

  it('stores images, kept for undo, and only for their own board', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    const picture = (size: number, mime = 'image/webp') => ({
      x: 0,
      y: 0,
      width: 300,
      height: 200,
      mime,
      bytes: new Uint8Array(size),
    });
    const upload = (size: number, mime?: string) => () =>
      alice.call(m.addImage, picture(size, mime));
    expect(upload(10, 'text/html')).toThrow('type');
    expect(upload(IMAGE_BYTES + 1)).toThrow('large');
    expect(upload(0)).toThrow('empty');
    upload(100)();
    const [row] = items(test);
    expect(row.kind.tag).toBe('Image');
    alice.call(m.deleteItems, { itemIds: [row.id] });
    alice.call(m.undo, {});
    expect(items(test).map(i => i.kind)).toEqual([row.kind]);
    for (
      let n = 100;
      n + IMAGE_BYTES <= IMAGE_BYTES_PER_BOARD;
      n += IMAGE_BYTES
    )
      upload(IMAGE_BYTES)();
    expect(upload(IMAGE_BYTES)).toThrow('too many');

    // A deleted picture's room goes to the next upload, and undoing the
    // delete then skips the picture that is gone.
    alice.call(m.selectItems, { itemIds: [row.id] });
    alice.call(m.deleteItems, { itemIds: [row.id] });
    const [carol] = onBoard(test, CODE, 'carol');
    carol.call(m.addImage, picture(IMAGE_BYTES));
    expect(usage(test).imageBytes).toBe(IMAGE_BYTES_PER_BOARD);
    expect(() => alice.call(m.undo, {})).not.toThrow();
    expect(items(test).some(i => i.id === row.id)).toBe(false);

    const [bob] = onBoard(test, OTHER_CODE, 'bob');
    const pasted = { ...pasteNote(), kind: row.kind };
    expect(() =>
      bob.call(m.pasteItems, { items: [pasted], links: [] })
    ).toThrow('not on this board');
  });

  it('adds a frame and edits its title, keeping it a column', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    const frame = {
      x: 0,
      y: 0,
      width: 600,
      height: 400,
      color: 2,
      column: true,
    };
    expect(() =>
      alice.call(m.addFrame, { ...frame, title: 'x'.repeat(81) })
    ).toThrow('long');
    alice.call(m.addFrame, { ...frame, title: '' });
    const [row] = items(test);
    alice.call(m.editText, { itemId: row.id, text: 'Went well' });
    expect(items(test)[0].kind).toEqual({
      tag: 'Frame',
      value: { title: 'Went well', column: true },
    });
  });

  it('rejects bad boxes, colors, text and strokes', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    expect(() => alice.call(m.addNote, { ...note(), width: 2 })).toThrow(
      'size'
    );
    expect(() => alice.call(m.addNote, { ...note(), x: 2_000_000 })).toThrow(
      'off'
    );
    expect(() => alice.call(m.addNote, { ...note(), color: 99 })).toThrow(
      'color'
    );
    expect(() => alice.call(m.addNote, note('x'.repeat(5000)))).toThrow('long');
    expect(() =>
      alice.call(m.addStroke, { ...stroke(), thickness: 5 })
    ).toThrow('width');
    const outside = {
      ...points(),
      points: [
        { x: 0, y: 0, pressure: 0 },
        { x: 500, y: 0, pressure: 0 },
      ],
    };
    expect(() =>
      alice.call(m.addStroke, { ...stroke(), points: outside })
    ).toThrow('outside');
    expect(items(test)).toEqual([]);
  });

  it('needs a board to write', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.leaveBoard, {});
    expect(() => alice.call(m.addNote, note())).toThrow('Join a board');
  });

  it('turns live ink into a stroke with its points', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.addInk, { color: 1, thickness: 3, points: points().points });
    alice.call(m.addStroke, stroke());
    expect(test.db.ink.count()).toBe(0n);
    expect(test.db.strokePoints.count()).toBe(1n);
    expect(counters(test)).toEqual(recount(test));
  });

  it('only changes items the tab has selected', () => {
    const test = newTest();
    const [alice, bob] = onBoard(test, CODE, 'alice', 'bob');
    alice.call(m.addNote, note());
    const [row] = items(test);
    const box = { id: row.id, x: 50, y: 60, width: 200, height: 200 };
    expect(() => bob.call(m.transformItems, { boxes: [box] })).toThrow(
      'Select'
    );
    expect(() =>
      bob.call(m.editText, { itemId: row.id, text: 'mine' })
    ).toThrow();
    alice.call(m.transformItems, { boxes: [box] });
    alice.call(m.editText, { itemId: row.id, text: 'edited' });
    alice.call(m.recolorItems, { itemIds: [row.id], color: 3 });
    expect(test.db.item.id.find(row.id)).toMatchObject({
      x: 50,
      y: 60,
      width: 200,
      color: 3,
      kind: { tag: 'Note', value: { text: 'edited' } },
    });
  });

  it('sets the line width of selected strokes only', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.addNote, note());
    alice.call(m.addStroke, stroke());
    const [n, s] = items(test);
    alice.call(m.selectItems, { itemIds: [n.id, s.id] });
    alice.call(m.setLineWidth, { itemIds: [n.id, s.id], thickness: 8 });
    expect(test.db.item.id.find(s.id)!.kind.value).toEqual({ thickness: 8 });
    expect(test.db.item.id.find(n.id)).toEqual(n);
    expect(() =>
      alice.call(m.setLineWidth, { itemIds: [s.id], thickness: 5 })
    ).toThrow('width');
    alice.call(m.undo, {});
    expect(test.db.item.id.find(s.id)!.kind.value).toEqual({ thickness: 3 });
  });

  it('skips widths and colors an item already has', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.addStroke, stroke());
    alice.call(m.addNote, note());
    const [s, n] = items(test);
    alice.call(m.selectItems, { itemIds: [s.id, n.id] });
    alice.call(m.setLineWidth, { itemIds: [s.id], thickness: 3 });
    alice.call(m.recolorItems, { itemIds: [n.id], color: n.color });
    expect(test.db.item.id.find(s.id)).toEqual(s);
    expect(test.db.item.id.find(n.id)).toEqual(n);
    alice.call(m.undo, {});
    expect(test.db.item.id.find(n.id)).toBeNull();
  });

  it('every write takes a fresh stamp', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.addNote, note());
    const [row] = items(test);
    alice.call(m.recolorItems, { itemIds: [row.id], color: 2 });
    expect(test.db.item.id.find(row.id)!.stamp).toBeGreaterThan(row.stamp);
  });

  it('brings items to the front in their order', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.addNote, note('a'));
    alice.call(m.addNote, note('b'));
    alice.call(m.addNote, note('c'));
    const [a, b] = items(test);
    alice.call(m.selectItems, { itemIds: [b.id, a.id] });
    alice.call(m.bringToFront, { itemIds: [b.id, a.id] });
    const z = (id: bigint) => test.db.item.id.find(id)!.z;
    expect(z(a.id)).toBeLessThan(z(b.id));
    expect(z(a.id)).toBeGreaterThan(items(test)[2].z);
  });

  it('duplicates items with the arrows among them', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.addNote, note('a'));
    alice.call(m.addStroke, stroke());
    const [a, s] = items(test);
    alice.call(m.addLink, { fromItemId: a.id, toItemId: s.id });
    alice.call(m.selectItems, { itemIds: [a.id, s.id] });
    alice.call(m.duplicateItems, { itemIds: [a.id, s.id] });
    expect(items(test)).toHaveLength(4);
    expect(test.db.link.count()).toBe(2n);
    expect(test.db.strokePoints.count()).toBe(2n);
    expect(selectedBy(test, alice)).toHaveLength(2);
    expect(selectedBy(test, alice)).not.toContain(a.id);
    expect(counters(test)).toEqual(recount(test));
  });

  it('pastes items through the same checks', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    const item = pasteNote('pasted');
    alice.call(m.pasteItems, {
      items: [item, { ...item, x: 200 }],
      links: [{ from: 0, to: 1 }],
    });
    expect(items(test)).toHaveLength(2);
    expect(test.db.link.count()).toBe(1n);

    const paste = (args: Parameters<typeof m.pasteItems>[1]) => () =>
      alice.call(m.pasteItems, args);
    expect(paste({ items: [item], links: [{ from: 0, to: 0 }] })).toThrow(
      'once'
    );
    expect(paste({ items: [item], links: [{ from: 0, to: 5 }] })).toThrow(
      'missing'
    );
    expect(
      paste({ items: [{ ...item, points: points() }], links: [] })
    ).toThrow('points');
    expect(
      paste({ items: Array(ITEMS_PER_CHANGE + 1).fill(item), links: [] })
    ).toThrow('Too many');
    const heavy = {
      ...points(),
      points: Array(POINTS_PER_PASTE + 1).fill({ x: 0, y: 0, pressure: 0 }),
    };
    const strokeKind = { tag: 'Stroke' as const, value: { thickness: 3 } };
    expect(
      paste({
        items: [{ ...item, kind: strokeKind, points: heavy }],
        links: [],
      })
    ).toThrow('ink');
    expect(items(test)).toHaveLength(2);
  });

  it('deleting an item deletes its arrows and points', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.addNote, note('a'));
    alice.call(m.addStroke, stroke());
    const [a, s] = items(test);
    alice.call(m.addLink, { fromItemId: s.id, toItemId: a.id });
    alice.call(m.selectItems, { itemIds: [s.id] });
    alice.call(m.deleteItems, { itemIds: [s.id] });
    expect(test.db.link.count()).toBe(0n);
    expect(test.db.strokePoints.count()).toBe(0n);
    expect(counters(test)).toEqual(recount(test));
  });

  it('the eraser deletes strokes no one else holds', () => {
    const test = newTest();
    const [alice, bob] = onBoard(test, CODE, 'alice', 'bob');
    alice.call(m.addNote, note());
    alice.call(m.addStroke, stroke());
    alice.call(m.addStroke, stroke(10));
    alice.call(m.addStroke, stroke(20));
    const [n, held, free, mine] = items(test);
    bob.call(m.selectItems, { itemIds: [held.id] });
    alice.call(m.selectItems, { itemIds: [mine.id] });
    alice.call(m.eraseItems, {
      itemIds: [n.id, held.id, free.id, mine.id, 999n],
    });
    expect(items(test).map(r => r.id)).toEqual([n.id, held.id]);
  });
});

describe('selection', () => {
  it('is all or nothing', () => {
    const test = newTest();
    const [alice, bob] = onBoard(test, CODE, 'alice', 'bob');
    alice.call(m.addNote, note('a'));
    alice.call(m.addNote, note('b'));
    const [a, b] = items(test);
    expect(selectedBy(test, alice)).toEqual([b.id]);
    expect(() => bob.call(m.selectItems, { itemIds: [a.id, b.id] })).toThrow(
      'Someone'
    );
    expect(selectedBy(test, bob)).toEqual([]);
    bob.call(m.selectItems, { itemIds: [a.id] });
    expect(selectedBy(test, bob)).toEqual([a.id]);
    bob.call(m.selectItems, { itemIds: [] });
    expect(selectedBy(test, bob)).toEqual([]);
  });

  it('never reaches another board', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    const [eve] = onBoard(test, OTHER_CODE, 'eve');
    alice.call(m.addNote, note());
    const [row] = items(test);
    expect(() => eve.call(m.selectItems, { itemIds: [row.id] })).toThrow(
      'No such item'
    );
    expect(() =>
      eve.call(m.addLink, { fromItemId: row.id, toItemId: row.id })
    ).toThrow();
    expect(() => eve.call(m.eraseItems, { itemIds: [row.id] })).not.toThrow();
    expect(items(test)).toHaveLength(1);
  });
});

describe('links', () => {
  it('joins two different items once in either direction', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.addNote, note('a'));
    alice.call(m.addNote, note('b'));
    const [a, b] = items(test);
    alice.call(m.addLink, { fromItemId: a.id, toItemId: b.id });
    expect(() =>
      alice.call(m.addLink, { fromItemId: b.id, toItemId: a.id })
    ).toThrow();
    expect(() =>
      alice.call(m.addLink, { fromItemId: a.id, toItemId: a.id })
    ).toThrow();
    const [l] = [...test.db.link.iter()];
    alice.call(m.deleteLink, { linkId: l.id });
    expect(counters(test)).toEqual(recount(test));
  });
});
