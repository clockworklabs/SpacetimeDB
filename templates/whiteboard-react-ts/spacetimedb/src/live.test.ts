import { ScheduleAt } from 'spacetimedb';
import { TestAuth } from 'spacetimedb/server/test-utils';
import { describe, expect, it } from 'vitest';
import {
  BOARD_IDLE_TIME,
  BOARD_ROWS_PER_SWEEP,
  BUBBLE_LENGTH,
  CHAT_INTERVAL,
  EMPTY_BOARD_TIME,
  IDLE_TIME,
  INK_POINTS_PER_TAB,
  PLAYER_IDLE_TIME,
  PLAYERS_PER_SWEEP,
  REACTION_INTERVAL,
  REACTIONS,
  TABS_PER_SWEEP,
} from './limits';
import {
  CODE,
  create,
  disconnect,
  items,
  later,
  m,
  newTest,
  note,
  onBoard,
  OTHER_CODE,
  selectedBy,
  stroke,
  tab,
  type Test,
  usage,
} from './test/harness';

const at = (x: number, y: number) => ({
  x,
  y,
  action: { tag: 'Move' as const },
});

describe('pointers', () => {
  it('drag and resize need a selection', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.movePointer, at(1, 2));
    const drag = {
      x: 0,
      y: 0,
      action: { tag: 'Drag' as const, value: { dx: 5, dy: 5 } },
    };
    expect(() => alice.call(m.movePointer, drag)).toThrow('Nothing selected');
    alice.call(m.addNote, note());
    alice.call(m.movePointer, drag);
    expect(() => alice.call(m.movePointer, at(2_000_000, 0))).toThrow(
      'off the board'
    );
  });

  it('reactions are known and rate limited', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    const react = (value: number) => () =>
      alice.call(m.movePointer, {
        x: 0,
        y: 0,
        action: { tag: 'React', value },
      });
    expect(react(REACTIONS)).toThrow('Unknown reaction');
    react(0)();
    expect(react(1)).toThrow('Slow down');
    later(test, REACTION_INTERVAL + 1n);
    react(1)();
  });
});

describe('ink', () => {
  it('is capped per tab and cleared on request', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    const pen = (n: number) => ({
      color: 0,
      thickness: 3,
      points: Array(n).fill({ x: 0, y: 0, pressure: 0 }),
    });
    alice.call(m.addInk, pen(1));
    alice.call(m.addInk, pen(INK_POINTS_PER_TAB - 1));
    expect(() => alice.call(m.addInk, pen(1))).toThrow('too long');
    expect(() => alice.call(m.addInk, { ...pen(1), thickness: 4 })).toThrow(
      'Unknown pen'
    );
    alice.call(m.clearInk, {});
    expect(test.db.ink.count()).toBe(0n);
    alice.call(m.addInk, pen(INK_POINTS_PER_TAB));
    alice.call(m.addStroke, stroke());
    expect(test.db.ink.count()).toBe(0n);
    alice.call(m.addInk, pen(1));
    const previousPresenceId = alice.me()!.id;
    disconnect(test, alice);
    alice.call(m.joinBoard, { code: CODE, previousPresenceId });
    alice.call(m.addInk, pen(INK_POINTS_PER_TAB));
    expect(test.db.ink.count()).toBe(1n);
  });
});

describe('chat and spotlight', () => {
  it('a bubble is short, rate limited and cleared by empty text', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.say, { text: 'hi' });
    expect(() => alice.call(m.say, { text: 'again' })).toThrow('Slow down');
    later(test, CHAT_INTERVAL + 1n);
    expect(() =>
      alice.call(m.say, { text: 'x'.repeat(BUBBLE_LENGTH + 1) })
    ).toThrow('long');
    alice.call(m.say, { text: ' ' });
    expect(test.db.bubble.count()).toBe(0n);
  });

  it('the latest to start the spotlight takes it', () => {
    const test = newTest();
    const [alice, bob] = onBoard(test, CODE, 'alice', 'bob');
    const holder = () =>
      test.db.spotlight.boardId.find(alice.me()!.boardId)?.presenceId;
    alice.call(m.setSpotlight, { on: true });
    bob.call(m.setSpotlight, { on: true });
    expect(holder()).toBe(bob.me()!.id);
    alice.call(m.setSpotlight, { on: false });
    expect(holder()).toBe(bob.me()!.id);
    bob.call(m.setSpotlight, { on: false });
    expect(holder()).toBeUndefined();
  });

  it('a rejoined tab follows nobody until it says so again', () => {
    const test = newTest();
    const [alice, bob] = onBoard(test, CODE, 'alice', 'bob');
    bob.call(m.setFollowing, { presenceId: alice.me()!.id });
    expect(bob.me()!.following).toBe(alice.me()!.id);
    bob.call(m.joinBoard, { code: CODE, previousPresenceId: bob.me()!.id });
    expect(bob.me()!.following).toBeUndefined();
  });

  it('follows only someone else on the same board', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    const [eve] = onBoard(test, OTHER_CODE, 'eve');
    const refused = 'Follow someone else on this board';
    for (const presenceId of [alice.me()!.id, eve.me()!.id])
      expect(() => alice.call(m.setFollowing, { presenceId })).toThrow(refused);
    alice.call(m.setFollowing, { presenceId: 999n });
    expect(alice.me()!.following).toBe(999n);
  });
});

describe('sweep', () => {
  const codes = (test: Test) =>
    [...test.db.board.iter()].map(b => b.code).sort();
  const tick = {
    timer: { scheduledId: 0n, scheduledAt: ScheduleAt.interval(0n) },
  };
  const sweep = (test: Test) =>
    test.withReducerTx(TestAuth.internal(), ctx => m.sweep(ctx as never, tick));

  it('only the scheduler runs it', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    expect(() => alice.call(m.sweep, tick)).toThrow('scheduler');
  });

  it('frees selections of idle tabs only', () => {
    const test = newTest();
    const [alice, bob] = onBoard(test, CODE, 'alice', 'bob');
    alice.call(m.addNote, note());
    later(test, IDLE_TIME + 1n);
    bob.call(m.addNote, note());
    sweep(test);
    expect(selectedBy(test, alice)).toEqual([]);
    expect(selectedBy(test, bob)).toHaveLength(1);
  });

  it('forgets a tab that did not rejoin', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.addNote, note());
    disconnect(test, alice);
    later(test, IDLE_TIME + 1n);
    sweep(test);
    expect(test.db.presencePrivate.count()).toBe(0n);
    expect(test.db.history.count()).toBe(0n);
    expect(test.db.historyChange.count()).toBe(0n);
  });

  it('forgets tabs a batch at a time, after open idle ones take their turn', () => {
    const test = newTest();
    const names = (prefix: string, n: number) =>
      Array.from({ length: n }, (_, i) => `${prefix}${i}`);
    onBoard(test, CODE, ...names('open', TABS_PER_SWEEP));
    later(test, 1n);
    for (const name of names('gone', TABS_PER_SWEEP + 1)) {
      const [t] = onBoard(test, OTHER_CODE, name);
      disconnect(test, t);
    }
    later(test, IDLE_TIME + 1n);
    const count = () => Number(test.db.presencePrivate.count());
    sweep(test);
    expect(count()).toBe(TABS_PER_SWEEP * 2 + 1);
    sweep(test);
    expect(count()).toBe(TABS_PER_SWEEP + 1);
    sweep(test);
    expect(count()).toBe(TABS_PER_SWEEP);
    // The open tabs went to the back, so the next sweep finds nothing.
    sweep(test);
    expect(count()).toBe(TABS_PER_SWEEP);
  });

  it('deletes stale boards nobody is on, a row budget at a time', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.addNote, note());
    create(test, 'BBBB2345');
    later(test, 1n);
    create(test, 'CCCC2345');
    test.db.boardUsage.boardId.update({
      ...usage(test, 'BBBB2345'),
      items: BOARD_ROWS_PER_SWEEP,
    });
    later(test, BOARD_IDLE_TIME + 1n);
    sweep(test);
    expect(codes(test)).toEqual(['CCCC2345', CODE]);
    sweep(test);
    expect(codes(test)).toEqual([CODE]);
    expect(items(test)).toHaveLength(1);
  });

  it('deletes empty boards sooner, and puts off boards in use', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.addNote, note());
    alice.call(m.leaveBoard, {});
    create(test, 'BBBB2345');
    onBoard(test, OTHER_CODE, 'bob');
    later(test, EMPTY_BOARD_TIME + 1n);
    sweep(test);
    expect(codes(test)).toEqual([CODE, OTHER_CODE]);
    expect(usage(test, OTHER_CODE).expiresAt.microsSinceUnixEpoch).toBe(
      test.clock.now().microsSinceUnixEpoch + EMPTY_BOARD_TIME
    );
    later(test, BOARD_IDLE_TIME);
    sweep(test);
    expect(codes(test)).toEqual([OTHER_CODE]);
  });

  it('forgets names a batch at a time', () => {
    const test = newTest();
    for (let i = 0; i <= PLAYERS_PER_SWEEP; i++)
      tab(test, `p${i}`).call(m.setName, { name: `p${i}` });
    later(test, PLAYER_IDLE_TIME + 1n);
    sweep(test);
    expect(test.db.player.count()).toBe(1n);
  });

  it('forgets names not seen for a while, but not those of tabs still around', () => {
    const test = newTest();
    onBoard(test, CODE, 'bob');
    tab(test, 'alice').call(m.setName, { name: 'alice' });
    later(test, PLAYER_IDLE_TIME + 1n);
    sweep(test);
    expect([...test.db.player.iter()].map(p => p.name)).toEqual(['bob']);
    later(test, PLAYER_IDLE_TIME + 1n);
    sweep(test);
    expect(test.db.player.count()).toBe(1n);
  });
});

describe('views', () => {
  it('each board sees only its own rows', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    const [eve] = onBoard(test, OTHER_CODE, 'eve');
    alice.call(m.addNote, note('mine'));
    eve.call(m.addNote, note('theirs'));
    const ctx = test.anonymousViewContext();
    const rows = (code: string) =>
      test.runQuery<{ kind: unknown }>(m.boardItems(ctx, { code }));
    expect(rows(CODE).map(r => r.kind)).toEqual([
      { tag: 'Note', value: { text: 'mine' } },
    ]);
    expect(rows(OTHER_CODE).map(r => r.kind)).toEqual([
      { tag: 'Note', value: { text: 'theirs' } },
    ]);
    expect(rows('NONE2345')).toEqual([]);
    expect(test.runQuery(m.boardPresence(ctx, { code: CODE }))).toHaveLength(1);
  });
});
