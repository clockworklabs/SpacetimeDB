import { ScheduleAt } from 'spacetimedb';
import { TestAuth } from 'spacetimedb/server/test-utils';
import { describe, expect, it } from 'vitest';
import {
  BOARD_IDLE_TIME,
  BOARDS_PER_SWEEP,
  BUBBLE_LENGTH,
  CHAT_INTERVAL,
  IDLE_TIME,
  INK_POINTS_PER_TAB,
  REACTION_INTERVAL,
  REACTIONS,
} from './limits';
import {
  CODE,
  items,
  later,
  m,
  newTest,
  note,
  onBoard,
  OTHER_CODE,
  selectedBy,
  tab,
  type Test,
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
    alice.call(m.addInk, pen(INK_POINTS_PER_TAB));
    expect(() => alice.call(m.addInk, pen(1))).toThrow('too long');
    expect(() => alice.call(m.addInk, { ...pen(1), thickness: 4 })).toThrow(
      'Unknown pen'
    );
    alice.call(m.clearInk, {});
    expect(test.db.ink.count()).toBe(0n);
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
});

describe('sweep', () => {
  const sweep = (test: Test) =>
    test.withReducerTx(TestAuth.internal(), ctx =>
      m.sweep(ctx as never, {
        timer: { scheduledId: 0n, scheduledAt: ScheduleAt.interval(0n) },
      })
    );

  it('only the scheduler runs it', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    expect(() =>
      alice.call(m.sweep, {
        timer: { scheduledId: 0n, scheduledAt: ScheduleAt.interval(0n) },
      })
    ).toThrow('scheduler');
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
    test.withReducerTx(alice.auth, ctx => m.clientDisconnected(ctx, {}));
    later(test, IDLE_TIME + 1n);
    sweep(test);
    expect(test.db.presencePrivate.count()).toBe(0n);
    expect(test.db.history.count()).toBe(0n);
    expect(test.db.historyChange.count()).toBe(0n);
  });

  it('deletes stale boards nobody is on, a batch at a time', () => {
    const test = newTest();
    const codes = Array.from(
      { length: BOARDS_PER_SWEEP + 1 },
      (_, i) => `ABCDE${'23456789ABCDEFGHJKMNPQRSTUVWXYZ'[i]}22`
    );
    for (const code of codes)
      tab(test, 'creator').call(m.createBoard, { code });
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.addNote, note());
    later(test, BOARD_IDLE_TIME + 1n);
    sweep(test);
    expect(Number(test.db.board.count())).toBe(2);
    sweep(test);
    expect([...test.db.board.iter()].map(b => b.code)).toEqual([CODE]);
    expect(items(test)).toHaveLength(1);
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
