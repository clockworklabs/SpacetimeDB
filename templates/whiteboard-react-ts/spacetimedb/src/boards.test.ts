import { TestAuth } from 'spacetimedb/server/test-utils';
import { describe, expect, it } from 'vitest';
import { PEOPLE_PER_BOARD } from './limits';
import {
  CODE,
  m,
  newTest,
  note,
  onBoard,
  OTHER_CODE,
  tab,
  type Tab,
  type Test,
} from './test/harness';

const disconnect = (test: Test, t: Tab) =>
  test.withReducerTx(t.auth, ctx => m.clientDisconnected(ctx, {}));

describe('boards and presence', () => {
  it('rejects malformed and taken codes', () => {
    const test = newTest();
    const t = tab(test, 'alice');
    expect(() => t.call(m.createBoard, { code: 'short' })).toThrow('Malformed');
    expect(() => t.call(m.createBoard, { code: 'K7QX2MPI' })).toThrow(
      'Malformed'
    );
    t.call(m.createBoard, { code: CODE });
    expect(() => t.call(m.createBoard, { code: CODE })).toThrow('taken');
  });

  it('needs a name and an existing board to join', () => {
    const test = newTest();
    const t = tab(test, 'alice');
    t.call(m.createBoard, { code: CODE });
    const join = (code: string) =>
      t.call(m.joinBoard, { code, previousPresenceId: undefined });
    expect(() => join(CODE)).toThrow('name');
    t.call(m.setName, { name: '  Alice  ' });
    expect(() => join(OTHER_CODE)).toThrow('No such board');
    join(CODE);
    expect(t.me()).toMatchObject({ name: 'Alice' });
  });

  it('gives people on a board different colors', () => {
    const test = newTest();
    const tabs = onBoard(test, CODE, 'a', 'b', 'c');
    const colors = tabs.map(t => t.me()!.color);
    expect(new Set(colors).size).toBe(3);
  });

  it('renames every tab of the identity', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.setName, { name: 'Ada' });
    expect(alice.me()!.name).toBe('Ada');
    expect(() => alice.call(m.setName, { name: ' ' })).toThrow();
  });

  it('a tab joining another board leaves the first', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    onBoard(test, OTHER_CODE);
    alice.call(m.joinBoard, {
      code: OTHER_CODE,
      previousPresenceId: undefined,
    });
    expect(test.db.presence.count()).toBe(1n);
  });

  it('disconnecting takes the tab off the board but keeps its undo', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.addNote, note());
    alice.call(m.say, { text: 'hello' });
    alice.call(m.setSpotlight, { on: true });
    alice.call(m.addInk, {
      color: 0,
      thickness: 3,
      points: [{ x: 1, y: 1, pressure: 0 }],
    });
    disconnect(test, alice);
    for (const table of [
      test.db.presence,
      test.db.selection,
      test.db.bubble,
      test.db.spotlight,
      test.db.ink,
    ]) {
      expect(table.count()).toBe(0n);
    }
    expect(test.db.presencePrivate.count()).toBe(1n);
    expect(test.db.history.count()).toBe(1n);
    expect(test.db.item.count()).toBe(1n);
  });

  it('leaving deletes everything keyed to the tab', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.addNote, note());
    alice.call(m.leaveBoard, {});
    for (const table of [
      test.db.presence,
      test.db.presencePrivate,
      test.db.selection,
      test.db.history,
      test.db.historyChange,
    ]) {
      expect(table.count()).toBe(0n);
    }
  });

  it('a reconnect takes back its id and undo', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.addNote, note());
    const id = alice.me()!.id;
    disconnect(test, alice);

    const back = tab(test, 'alice');
    back.call(m.joinBoard, { code: CODE, previousPresenceId: id });
    expect(back.me()).toMatchObject({ id, canUndo: true });
    back.call(m.undo, {});
    expect(test.db.item.count()).toBe(0n);
    expect(test.db.presencePrivate.count()).toBe(1n);
  });

  it('a reconnect before the disconnect replaces its own ghost', () => {
    const test = newTest();
    const [alice, bob] = onBoard(test, CODE, 'alice', 'bob');
    alice.call(m.addNote, note());
    const id = alice.me()!.id;

    const back = tab(test, 'alice');
    back.call(m.joinBoard, { code: CODE, previousPresenceId: id });
    expect(alice.me()).toBeUndefined();
    expect(back.me()!.id).toBe(id);
    expect(test.db.selection.count()).toBe(0n);
    expect(bob.me()).toBeDefined();
    disconnect(test, alice);
    expect(back.me()!.id).toBe(id);
  });

  it('rejoining on the same connection keeps its id and undo', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.addNote, note());
    const id = alice.me()!.id;
    alice.call(m.joinBoard, { code: CODE, previousPresenceId: id });
    expect(alice.me()).toMatchObject({ id, canUndo: true });
  });

  it('a full board refuses newcomers but takes back a reconnecting tab', () => {
    const test = newTest();
    const names = Array.from({ length: PEOPLE_PER_BOARD }, (_, i) => `p${i}`);
    const [first] = onBoard(test, CODE, ...names);
    const late = tab(test, 'late');
    late.call(m.setName, { name: 'late' });
    expect(() =>
      late.call(m.joinBoard, { code: CODE, previousPresenceId: undefined })
    ).toThrow('Board is full');

    const back = tab(test, 'p0');
    back.call(m.joinBoard, {
      code: CODE,
      previousPresenceId: first.me()!.id,
    });
    expect(test.db.presence.count()).toBe(BigInt(PEOPLE_PER_BOARD));
  });

  it('a connection id alone is not a tab', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.addNote, note());
    const spoof = TestAuth.fromJwtPayload(
      JSON.stringify({ iss: 'whiteboard-test', sub: 'mallory' }),
      alice.auth.connectionId!
    );
    expect(() =>
      test.withReducerTx(spoof, ctx => m.undo(ctx as never, {}))
    ).toThrow('Join a board first');
    test.withReducerTx(spoof, ctx => m.clientDisconnected(ctx, {}));
    expect(alice.me()).toBeDefined();
    expect(test.db.item.count()).toBe(1n);
  });

  it('nobody else takes a tab’s place, nor on another board', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.addNote, note());
    const id = alice.me()!.id;
    disconnect(test, alice);

    const thief = tab(test, 'bob');
    thief.call(m.setName, { name: 'bob' });
    thief.call(m.joinBoard, { code: CODE, previousPresenceId: id });
    expect(thief.me()!.id).not.toBe(id);

    onBoard(test, OTHER_CODE);
    const elsewhere = tab(test, 'alice');
    elsewhere.call(m.joinBoard, { code: OTHER_CODE, previousPresenceId: id });
    expect(elsewhere.me()!.id).not.toBe(id);
    expect(test.db.presencePrivate.presenceId.find(id)).not.toBeNull();
  });
});
