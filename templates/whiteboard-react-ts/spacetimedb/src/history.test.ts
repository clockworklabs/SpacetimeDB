import { describe, expect, it } from 'vitest';
import {
  HISTORY_BYTES,
  HISTORY_RECORDS,
  ITEMS_PER_BOARD,
  ITEMS_PER_CHANGE,
  LINKS_PER_BOARD,
  MERGE_WINDOW,
  POINTS_PER_STROKE,
} from './limits';
import {
  CODE,
  items,
  later,
  m,
  newTest,
  note,
  onBoard,
  stroke,
  type Test,
} from './test/harness';

const byId = <R>(rows: R[], id: (r: R) => bigint) =>
  rows.sort((a, b) => (id(a) < id(b) ? -1 : 1));

const snapshot = (test: Test) => ({
  items: byId(items(test), r => r.id),
  links: byId([...test.db.link.iter()], r => r.id),
  points: byId([...test.db.strokePoints.iter()], r => r.itemId),
});

const box = (id: bigint, x: number) => ({
  id,
  x,
  y: 0,
  width: 160,
  height: 140,
});

describe('undo and redo', () => {
  it('round-trips an add, keeping ids and points', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.addStroke, stroke());
    const added = snapshot(test);
    alice.call(m.undo, {});
    expect(snapshot(test)).toEqual({ items: [], links: [], points: [] });
    alice.call(m.redo, {});
    expect(snapshot(test)).toEqual(added);
  });

  it('restores a deleted item with its arrows', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.addNote, note('a'));
    alice.call(m.addStroke, stroke());
    const [a, s] = items(test);
    alice.call(m.addLink, { fromItemId: a.id, toItemId: s.id });
    const before = snapshot(test);
    alice.call(m.selectItems, { itemIds: [a.id, s.id] });
    alice.call(m.deleteItems, { itemIds: [a.id, s.id] });
    alice.call(m.undo, {});
    expect(snapshot(test)).toEqual(before);
  });

  it('adds up quick nudges and undoes them as one step', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.addNote, note());
    const [row] = items(test);
    for (let i = 0; i < 3; i++)
      alice.call(m.nudgeItems, { itemIds: [row.id], dx: 1, dy: 0 });
    const x = () => test.db.item.id.find(row.id)!.x;
    expect(x()).toBe(3);
    alice.call(m.undo, {});
    expect(x()).toBe(0);
    expect(items(test)).toHaveLength(1);
  });

  it('keeps nudges of different items apart', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.addNote, note('a'));
    alice.call(m.addNote, note('b'));
    const [a, b] = items(test);
    alice.call(m.selectItems, { itemIds: [a.id] });
    alice.call(m.nudgeItems, { itemIds: [a.id], dx: 1, dy: 0 });
    alice.call(m.selectItems, { itemIds: [b.id] });
    alice.call(m.nudgeItems, { itemIds: [b.id], dx: 1, dy: 0 });
    alice.call(m.undo, {});
    const x = (id: bigint) => test.db.item.id.find(id)!.x;
    expect([x(a.id), x(b.id)]).toEqual([1, 0]);
  });

  it('steps back through moves one at a time', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.addNote, note());
    const [row] = items(test);
    alice.call(m.transformItems, { boxes: [box(row.id, 100)] });
    alice.call(m.transformItems, { boxes: [box(row.id, 200)] });
    const x = () => test.db.item.id.find(row.id)!.x;
    alice.call(m.undo, {});
    expect(x()).toBe(100);
    alice.call(m.undo, {});
    expect(x()).toBe(0);
    alice.call(m.redo, {});
    alice.call(m.redo, {});
    expect(x()).toBe(200);
    expect(() => alice.call(m.redo, {})).toThrow('Nothing to redo');
  });

  it('round-trips a paste with its arrows', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    const kind = { tag: 'Note' as const, value: { text: 'p' } };
    const item = {
      x: 0,
      y: 0,
      width: 100,
      height: 100,
      color: 0,
      kind,
      points: undefined,
    };
    alice.call(m.pasteItems, {
      items: [item, item],
      links: [{ from: 0, to: 1 }],
    });
    const pasted = snapshot(test);
    alice.call(m.undo, {});
    expect(snapshot(test)).toEqual({ items: [], links: [], points: [] });
    alice.call(m.redo, {});
    expect(snapshot(test)).toEqual(pasted);
  });

  it('the tab shows whether it can undo or redo', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    const flags = () => {
      const { canUndo, canRedo } = alice.me()!;
      return { canUndo, canRedo };
    };
    expect(flags()).toEqual({ canUndo: false, canRedo: false });
    alice.call(m.addNote, note());
    expect(flags()).toEqual({ canUndo: true, canRedo: false });
    alice.call(m.undo, {});
    expect(flags()).toEqual({ canUndo: false, canRedo: true });
  });

  it('dropping only stale steps empties the stack without an error', () => {
    const test = newTest();
    const [alice, bob] = onBoard(test, CODE, 'alice', 'bob');
    alice.call(m.addNote, note());
    const [row] = items(test);
    alice.call(m.selectItems, { itemIds: [] });
    bob.call(m.selectItems, { itemIds: [row.id] });
    bob.call(m.recolorItems, { itemIds: [row.id], color: 4 });
    alice.call(m.undo, {});
    expect(items(test)).toHaveLength(1);
    expect(alice.me()!.canUndo).toBe(false);
    expect(() => alice.call(m.undo, {})).toThrow('Nothing to undo');
  });

  it('a new change clears redo', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.addNote, note('a'));
    alice.call(m.undo, {});
    alice.call(m.addNote, note('b'));
    expect(() => alice.call(m.redo, {})).toThrow('Nothing to redo');
  });

  it('leaves alone what someone else changed since', () => {
    const test = newTest();
    const [alice, bob] = onBoard(test, CODE, 'alice', 'bob');
    alice.call(m.addNote, note('a'));
    alice.call(m.addNote, note('b'));
    const [a, b] = items(test);
    alice.call(m.selectItems, { itemIds: [] });
    bob.call(m.selectItems, { itemIds: [b.id] });
    bob.call(m.recolorItems, { itemIds: [b.id], color: 4 });

    alice.call(m.undo, {});
    expect(test.db.item.id.find(a.id)).toBeNull();
    expect(test.db.item.id.find(b.id)).toMatchObject({ color: 4 });
  });

  it('leaves alone what someone else holds', () => {
    const test = newTest();
    const [alice, bob] = onBoard(test, CODE, 'alice', 'bob');
    alice.call(m.addNote, note('a'));
    const [a] = items(test);
    alice.call(m.selectItems, { itemIds: [] });
    bob.call(m.selectItems, { itemIds: [a.id] });

    alice.call(m.undo, {});
    expect(items(test)).toEqual([a]);
    expect(test.db.selection.itemId.find(a.id)?.presenceId).toBe(bob.me()!.id);
  });

  it('keeps one step that alone is over the size budget', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    const big = {
      ...stroke(),
      points: {
        baseWidth: 100,
        baseHeight: 100,
        points: Array.from({ length: POINTS_PER_STROKE }, (_, i) => ({
          x: i % 100,
          y: i % 100,
          pressure: 128,
        })),
      },
    };
    for (let i = 0; i < 12; i++) alice.call(m.addStroke, big);
    const ids = items(test).map(r => r.id);
    alice.call(m.selectItems, { itemIds: ids });
    alice.call(m.deleteItems, { itemIds: ids });
    const [step] = [...test.db.history.iter()];
    expect(step.bytes).toBeGreaterThan(HISTORY_BYTES);

    alice.call(m.undo, {});
    expect(items(test)).toHaveLength(ids.length);
  });

  it('skips arrows whose ends are gone', () => {
    const test = newTest();
    const [alice, bob] = onBoard(test, CODE, 'alice', 'bob');
    alice.call(m.addNote, note('a'));
    alice.call(m.addNote, note('b'));
    const [a, b] = items(test);
    alice.call(m.addLink, { fromItemId: a.id, toItemId: b.id });
    alice.call(m.deleteLink, { linkId: [...test.db.link.iter()][0].id });
    alice.call(m.selectItems, { itemIds: [] });
    bob.call(m.selectItems, { itemIds: [b.id] });
    bob.call(m.deleteItems, { itemIds: [b.id] });

    alice.call(m.undo, {});
    expect(test.db.link.count()).toBe(0n);
    expect(items(test)).toEqual([]);
  });

  it('typing in quick succession is one step', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.addNote, note(''));
    const [row] = items(test);
    const text = () =>
      (test.db.item.id.find(row.id)!.kind.value as { text: string }).text;
    for (const t of ['h', 'he', 'hey']) {
      later(test, MERGE_WINDOW / 2n);
      alice.call(m.editText, { itemId: row.id, text: t });
    }
    later(test, MERGE_WINDOW * 2n);
    alice.call(m.editText, { itemId: row.id, text: 'hey!' });
    alice.call(m.undo, {});
    expect(text()).toBe('hey');
    alice.call(m.undo, {});
    expect(text()).toBe('');
  });

  it('one eraser drag is one step', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.addStroke, stroke());
    alice.call(m.addStroke, stroke(10));
    const [s1, s2] = items(test);
    alice.call(m.eraseItems, { itemIds: [s1.id] });
    alice.call(m.eraseItems, { itemIds: [s2.id] });
    alice.call(m.undo, {});
    expect(items(test)).toHaveLength(2);
  });

  it('keeps a bounded number of steps', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    for (let i = 0; i < HISTORY_RECORDS + 5; i++) alice.call(m.addNote, note());
    expect(Number(test.db.history.count())).toBe(HISTORY_RECORDS);
  });

  it('undo skips a deleted item the full board has no room for', () => {
    const test = newTest();
    const [alice, bob] = onBoard(test, CODE, 'alice', 'bob');
    const kind = { tag: 'Note' as const, value: { text: '' } };
    const item = {
      x: 0,
      y: 0,
      width: 100,
      height: 100,
      color: 0,
      kind,
      points: undefined,
    };
    for (let n = 0; n < ITEMS_PER_BOARD; n += ITEMS_PER_CHANGE) {
      bob.call(m.pasteItems, {
        items: Array(ITEMS_PER_CHANGE).fill(item),
        links: [],
      });
    }
    bob.call(m.selectItems, { itemIds: [] });
    const [gone, kept] = items(test);
    alice.call(m.selectItems, { itemIds: [gone.id, kept.id] });
    alice.call(m.recolorItems, { itemIds: [kept.id], color: 2 });
    alice.call(m.deleteItems, { itemIds: [gone.id] });
    bob.call(m.pasteItems, { items: [item], links: [] });

    alice.call(m.undo, {});
    expect(test.db.item.id.find(gone.id)).toBeNull();
    expect(test.db.item.id.find(kept.id)!.color).toBe(0);
    expect(alice.me()!.canUndo).toBe(false);
  });

  it('undo skips a deleted arrow the full board has no room for', () => {
    const test = newTest();
    const [alice, bob] = onBoard(test, CODE, 'alice', 'bob');
    alice.call(m.addNote, note('a'));
    alice.call(m.addNote, note('b'));
    const [a, b] = items(test);
    alice.call(m.addLink, { fromItemId: a.id, toItemId: b.id });
    alice.call(m.deleteLink, { linkId: [...test.db.link.iter()][0].id });
    const item = {
      x: 0,
      y: 0,
      width: 100,
      height: 100,
      color: 0,
      kind: { tag: 'Note' as const, value: { text: '' } },
      points: undefined,
    };
    // Rings of pasted notes fill the arrow limit; the last paste leaves room
    // for alice's two notes and closes with two extra arrows.
    for (let left = LINKS_PER_BOARD; left > 0; left -= ITEMS_PER_CHANGE) {
      const last = left <= ITEMS_PER_CHANGE;
      const n = last ? left - 2 : ITEMS_PER_CHANGE;
      const links = Array.from({ length: n }, (_, i) => ({
        from: i,
        to: (i + 1) % n,
      }));
      if (last) links.push({ from: 0, to: 2 }, { from: 0, to: 3 });
      bob.call(m.pasteItems, { items: Array(n).fill(item), links });
    }
    expect(Number(test.db.link.count())).toBe(LINKS_PER_BOARD);

    // Both arrow steps have nothing to put back, so undo removes note b.
    alice.call(m.undo, {});
    expect(Number(test.db.link.count())).toBe(LINKS_PER_BOARD);
    expect(test.db.item.id.find(b.id)).toBeNull();
    expect(test.db.item.id.find(a.id)).not.toBeNull();
  });
});
