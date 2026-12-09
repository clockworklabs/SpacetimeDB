import { TestAuth } from 'spacetimedb/server/test-utils';
import { deleteBoard } from './board/boards';
import { describe, expect, it } from 'vitest';
import {
  BOARD_CREATE_INTERVAL,
  BOARD_IDLE_TIME,
  EMPTY_BOARD_TIME,
  IDLE_TIME,
  PEOPLE_PER_BOARD,
} from './limits';
import {
  CODE,
  create,
  items,
  later,
  m,
  newTest,
  note,
  onBoard,
  OTHER_CODE,
  tab,
  type Tab,
  type Test,
  usage,
} from './test/harness';

const disconnect = (test: Test, t: Tab) =>
  test.withReducerTx(t.auth, ctx => m.clientDisconnected(ctx, {}));

describe('boards and presence', () => {
  it('rejects malformed and taken codes', () => {
    const test = newTest();
    const t = tab(test, 'alice');
    t.call(m.setName, { name: 'Alice' });
    expect(() => t.call(m.createBoard, { code: 'short', starter: 0 })).toThrow(
      'Malformed'
    );
    expect(() =>
      t.call(m.createBoard, { code: 'K7QX2MPI', starter: 0 })
    ).toThrow('Malformed');
    t.call(m.createBoard, { code: CODE, starter: 0 });
    expect(() => t.call(m.createBoard, { code: CODE, starter: 0 })).toThrow(
      'taken'
    );
  });

  it('needs a name to create a board, and paces one identity', () => {
    const test = newTest();
    const t = tab(test, 'alice');
    expect(() => t.call(m.createBoard, { code: CODE, starter: 0 })).toThrow(
      'name'
    );
    t.call(m.setName, { name: 'Alice' });
    t.call(m.createBoard, { code: CODE, starter: 0 });
    expect(() =>
      t.call(m.createBoard, { code: OTHER_CODE, starter: 0 })
    ).toThrow('Slow down');
    later(test, BOARD_CREATE_INTERVAL + 1n);
    t.call(m.createBoard, { code: OTHER_CODE, starter: 0 });
  });

  it('starts a board from a starter, counted like any edit', () => {
    const test = newTest();
    const t = tab(test, 'alice');
    t.call(m.setName, { name: 'Alice' });
    expect(() => t.call(m.createBoard, { code: CODE, starter: 9 })).toThrow(
      'starter'
    );
    t.call(m.createBoard, { code: CODE, starter: 1 });
    expect(items(test).map(i => i.kind)).toEqual(
      ['Went well', 'To improve', 'Action items'].map(title => ({
        tag: 'Frame',
        value: { title },
      }))
    );
    expect(usage(test).items).toBe(3);
  });

  it('restarts a board’s idle clock on join, edit and leave', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    const left = () =>
      usage(test).expiresAt.microsSinceUnixEpoch -
      test.clock.now().microsSinceUnixEpoch;
    expect(left()).toBe(EMPTY_BOARD_TIME);
    alice.call(m.addNote, note());
    expect(left()).toBe(BOARD_IDLE_TIME);
    const [row] = items(test);
    alice.call(m.deleteItems, { itemIds: [row.id] });
    expect(left()).toBe(EMPTY_BOARD_TIME);
    alice.call(m.undo, {});
    expect(left()).toBe(BOARD_IDLE_TIME);
    later(test, IDLE_TIME);
    disconnect(test, alice);
    expect(left()).toBe(BOARD_IDLE_TIME);
  });

  it('marks a name seen when its tab goes', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    later(test, IDLE_TIME);
    alice.call(m.leaveBoard, {});
    const player = [...test.db.player.iter()].find(p => p.name === 'alice')!;
    expect(player.lastSeen).toEqual(test.clock.now());
  });

  it('needs a name and an existing board to join', () => {
    const test = newTest();
    const t = tab(test, 'alice');
    create(test, CODE);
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

  it('deletes a board with its pictures, timer and votes', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    const [bob] = onBoard(test, OTHER_CODE, 'bob');
    alice.call(m.addImage, {
      x: 0,
      y: 0,
      width: 100,
      height: 100,
      mime: 'image/png',
      bytes: new Uint8Array(10),
    });
    alice.call(m.startTimer, { seconds: 60 });
    alice.call(m.startVoting, { votesEach: 1 });
    alice.call(m.castVote, { itemId: items(test)[0].id });
    bob.call(m.addNote, note());
    bob.call(m.startVoting, { votesEach: 1 });
    bob.call(m.castVote, { itemId: items(test)[1].id });
    bob.call(m.endVoting, {});
    const ids = [CODE, OTHER_CODE].map(
      code => test.db.board.code.find(code)!.id
    );
    test.withReducerTx(TestAuth.internal(), ctx =>
      ids.forEach(id => deleteBoard(ctx as never, id))
    );
    const { image, timer, timerAlarm, voteRound, vote, voteResult } = test.db;
    for (const table of [image, timer, timerAlarm, voteRound, vote, voteResult])
      expect([...table.iter()]).toEqual([]);
  });
});
