import { ScheduleAt } from 'spacetimedb';
import { TestAuth } from 'spacetimedb/server/test-utils';
import { describe, expect, it } from 'vitest';
import { TIMER_STEP } from './limits';
import {
  CODE,
  items,
  later,
  m,
  newTest,
  note,
  onBoard,
  tab,
  type Test,
} from './test/harness';

const SECOND = 1_000_000n;

const timerOf = (test: Test) => [...test.db.timer.iter()][0];
const alarms = (test: Test) => [...test.db.timerAlarm.iter()];
const ring = (test: Test) => {
  const [alarm] = alarms(test);
  test.withReducerTx(TestAuth.internal(), ctx =>
    m.ringTimer(ctx as never, { alarm })
  );
};

describe('timer', () => {
  it('ends when its alarm rings, for everyone at once', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.startTimer, { seconds: 60 });
    expect(alarms(test)).toHaveLength(1);
    later(test, 30n * SECOND);
    ring(test);
    expect(timerOf(test).done).toBe(false);
    later(test, 30n * SECOND);
    ring(test);
    expect(timerOf(test).done).toBe(true);
  });

  it('adds a minute, from now once done, and keeps one alarm', () => {
    const test = newTest();
    const [alice, bob] = onBoard(test, CODE, 'alice', 'bob');
    alice.call(m.startTimer, { seconds: 60 });
    const first = timerOf(test).endsAt.microsSinceUnixEpoch;
    bob.call(m.extendTimer, {});
    expect(timerOf(test).endsAt.microsSinceUnixEpoch).toBe(first + TIMER_STEP);
    expect(alarms(test)).toHaveLength(1);
    later(test, 200n * SECOND);
    ring(test);
    bob.call(m.extendTimer, {});
    expect(timerOf(test)).toMatchObject({ done: false });
    expect(timerOf(test).endsAt.microsSinceUnixEpoch).toBe(
      test.clock.now().microsSinceUnixEpoch + TIMER_STEP
    );
  });

  it('stops, caps at an hour, and only the scheduler rings', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    expect(() => alice.call(m.startTimer, { seconds: 3601 })).toThrow('hour');
    alice.call(m.startTimer, { seconds: 10 });
    expect(() =>
      alice.call(m.ringTimer, {
        alarm: {
          scheduledId: 0n,
          scheduledAt: ScheduleAt.interval(0n),
          boardId: 1n,
        },
      })
    ).toThrow('scheduler');
    alice.call(m.stopTimer, {});
    expect(timerOf(test)).toBeUndefined();
    expect(alarms(test)).toEqual([]);
  });
});

describe('voting', () => {
  const results = (test: Test) =>
    Object.fromEntries(
      [...test.db.voteResult.iter()].map(r => [String(r.itemId), r.count])
    );

  it('keeps counts hidden until the round ends', () => {
    const test = newTest();
    const [alice, bob] = onBoard(test, CODE, 'alice', 'bob');
    alice.call(m.addNote, note('a'));
    alice.call(m.addNote, note('b'));
    const [a, b] = items(test).map(i => i.id);
    expect(() => alice.call(m.castVote, { itemId: a })).toThrow('open');
    alice.call(m.startVoting, { votesEach: 2 });
    alice.call(m.castVote, { itemId: a });
    alice.call(m.castVote, { itemId: a });
    expect(() => alice.call(m.castVote, { itemId: b })).toThrow('left');
    alice.call(m.retractVote, { itemId: a });
    alice.call(m.castVote, { itemId: b });
    bob.call(m.castVote, { itemId: b });
    expect(results(test)).toEqual({});
    const mine = (t: typeof alice) =>
      test
        .runQuery<{
          itemId: bigint;
        }>(m.myVotes(test.viewContext(t.auth), { code: CODE }))
        .map(v => v.itemId)
        .sort();
    expect(mine(alice)).toEqual([a, b]);
    expect(mine(bob)).toEqual([b]);
    bob.call(m.retractVote, { itemId: b });
    expect(mine(alice)).toEqual([a, b]);
    expect(mine(bob)).toEqual([]);
    bob.call(m.castVote, { itemId: b });
    bob.call(m.endVoting, {});
    expect(results(test)).toEqual({ [String(a)]: 1, [String(b)]: 2 });
    expect([...test.db.vote.iter()]).toEqual([]);
    expect(() => bob.call(m.castVote, { itemId: a })).toThrow('open');
  });

  it('counts a person once across tabs and reloads', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.addNote, note());
    const [item] = items(test);
    alice.call(m.startVoting, { votesEach: 1 });
    alice.call(m.castVote, { itemId: item.id });
    const again = tab(test, 'alice');
    again.call(m.joinBoard, { code: CODE, previousPresenceId: undefined });
    expect(() => again.call(m.castVote, { itemId: item.id })).toThrow('left');
  });

  it('drops votes with their item, and clears the round', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.addNote, note());
    const [item] = items(test);
    alice.call(m.startVoting, { votesEach: 3 });
    alice.call(m.castVote, { itemId: item.id });
    alice.call(m.deleteItems, { itemIds: [item.id] });
    expect([...test.db.vote.iter()]).toEqual([]);
    alice.call(m.clearVoting, {});
    expect([...test.db.voteRound.iter()]).toEqual([]);
    expect(() => alice.call(m.startVoting, { votesEach: 11 })).toThrow('votes');
  });

  it('takes votes on notes, shapes and images only', () => {
    const test = newTest();
    const [alice] = onBoard(test, CODE, 'alice');
    alice.call(m.addSticker, { x: 0, y: 0, width: 72, height: 72, emoji: 0 });
    const [sticker] = items(test);
    alice.call(m.startVoting, { votesEach: 3 });
    expect(() => alice.call(m.castVote, { itemId: sticker.id })).toThrow(
      'no votes'
    );
  });
});
