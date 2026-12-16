import { ConnectionId, Timestamp } from 'spacetimedb';
import {
  createModuleTestHarness,
  TestAuth,
} from 'spacetimedb/server/test-utils';
import { describe, expect, it } from 'vitest';
import { ROOM_RETENTION_MICROS } from './limits';
import spacetime, * as module from './index';

const code = 'M8H2Z9';
const otherCode = 'W7RQ4D';

function setup() {
  const test = createModuleTestHarness(spacetime, module);
  const connect = (subject: string, id: bigint) => {
    const auth = TestAuth.fromJwtPayload(
      JSON.stringify({ iss: 'live-polls-test', sub: subject }),
      new ConnectionId(id)
    );
    return test.withReducerTx.bind(test, auth);
  };
  const host = connect('host', 1n);
  const guest = connect('guest', 2n);
  const secondTab = connect('guest', 3n);
  const view = test.anonymousViewContext();

  host(ctx => module.createRoom(ctx, { code, title: 'Planning' }));
  host(ctx => module.createRoom(ctx, { code: otherCode, title: 'Feedback' }));
  return { test, host, guest, secondTab, view };
}

describe('Room retention', () => {
  it('cancels expiry on join and starts a fresh timer when the last tab leaves', () => {
    const { test, host, guest, secondTab } = setup();
    const timer = () => test.db.roomExpiry.code.find(code);
    const first = timer()!;
    const expire = (row: typeof first) =>
      test.withReducerTx(TestAuth.internal(), ctx =>
        module.expireRoom(ctx, { timer: row })
      );
    expect(first.scheduledAt).toEqual({
      tag: 'Time',
      value: new Timestamp(ROOM_RETENTION_MICROS),
    });
    expect(() =>
      guest(ctx => module.expireRoom(ctx, { timer: first }))
    ).toThrow('scheduler');
    expire(first);
    expect(test.db.room.code.find(code)).not.toBeNull();

    guest(ctx => module.joinRoom(ctx, { code }));
    secondTab(ctx => module.joinRoom(ctx, { code }));
    guest(ctx => module.onDisconnect(ctx, {}));
    expect(timer()).toBeNull();
    test.clock.set(new Timestamp(ROOM_RETENTION_MICROS));
    expire(first);
    expect(test.db.room.code.find(code)).not.toBeNull();
    secondTab(ctx => module.joinRoom(ctx, { code: otherCode }));
    const next = timer()!;
    expect(next.scheduledId).not.toBe(first.scheduledId);
    expect(next.scheduledAt).toEqual({
      tag: 'Time',
      value: new Timestamp(2n * ROOM_RETENTION_MICROS),
    });
    test.clock.set(new Timestamp(2n * ROOM_RETENTION_MICROS));
    expire(first);
    expect(test.db.room.code.find(code)).not.toBeNull();
    host(ctx => module.joinRoom(ctx, { code }));
    expire(next);
    expect(test.db.room.code.find(code)).not.toBeNull();
  });

  it('removes only the expired room and its dependent rows', () => {
    const { test, host, guest } = setup();
    for (const room of [code, otherCode]) {
      const poll = {
        code: room,
        prompt: 'When?',
        options: ['Today', 'Tomorrow'],
        hidden: false,
        seconds: 10,
      };
      host(ctx => module.joinRoom(ctx, { code: room }));
      host(ctx => module.createPoll(ctx, poll));
      host(ctx => module.queuePoll(ctx, poll));
      const pollId = test.db.poll.code.filter(room).next().value!.id;
      guest(ctx => module.vote(ctx, { code: room, pollId, choice: 1 }));
      guest(ctx => module.askQuestion(ctx, { code: room, text: 'Where?' }));
      const questionId = test.db.question.code.filter(room).next().value!.id;
      guest(ctx => module.toggleUpvote(ctx, { code: room, questionId }));
    }
    host(ctx => module.react(ctx, { code: otherCode, kind: 'heart' }));
    host(ctx => module.joinRoom(ctx, { code }));
    guest(ctx => module.joinRoom(ctx, { code }));
    guest(ctx => module.react(ctx, { code, kind: 'heart' }));
    guest(ctx => module.leaveRoom(ctx, { code }));
    host(ctx => module.onDisconnect(ctx, {}));
    const { db } = test;
    const timer = db.roomExpiry.code.find(code)!;
    test.clock.set(new Timestamp(ROOM_RETENTION_MICROS));
    test.withReducerTx(TestAuth.internal(), ctx =>
      module.expireRoom(ctx, { timer })
    );
    for (const table of [
      db.room,
      db.roomActivity,
      db.poll,
      db.pollVote,
      db.draft,
      db.question,
      db.questionUpvote,
      db.reaction,
    ]) {
      expect([...table.iter()].map(row => row.code)).toEqual([otherCode]);
    }
    expect([...db.pollCloseTimer.iter()].map(row => row.pollId)).toEqual([
      db.poll.code.filter(otherCode).next().value!.id,
    ]);
  });
});

describe('Room attendance', () => {
  it('counts people across tabs and removes only the connection that leaves', () => {
    const { test, host, guest, secondTab, view } = setup();
    const attendance = (room = code) =>
      test.runQuery(module.roomAttendance(view, { code: room }));

    host(ctx => module.joinRoom(ctx, { code }));
    guest(ctx => module.joinRoom(ctx, { code }));
    guest(ctx => module.joinRoom(ctx, { code }));
    secondTab(ctx => module.joinRoom(ctx, { code }));
    expect(attendance()).toEqual([
      { code, online: 2, pollId: undefined, voted: 0, counts: [], total: 0 },
    ]);

    guest(ctx => module.joinRoom(ctx, { code: otherCode }));
    guest(ctx => module.leaveRoom(ctx, { code }));
    expect(attendance()).toMatchObject([{ online: 2 }]);
    expect(attendance(otherCode)).toMatchObject([{ online: 1 }]);

    secondTab(ctx => module.onDisconnect(ctx, {}));
    expect(attendance()).toMatchObject([{ online: 1 }]);
    expect(attendance(otherCode)).toMatchObject([{ online: 1 }]);

    expect(() =>
      guest(ctx => module.joinRoom(ctx, { code: 'ABCDEF' }))
    ).toThrow('Room not found.');
    expect(attendance(otherCode)).toMatchObject([{ online: 1 }]);
    expect(attendance('ABCDEF')).toEqual([]);

    guest(ctx => module.leaveRoom(ctx, { code: otherCode }));
    guest(ctx => module.onDisconnect(ctx, {}));
    expect(attendance(otherCode)).toMatchObject([{ online: 0 }]);
  });

  it('restores a room created before live totals moved out of poll history', () => {
    const { test, host, guest, secondTab, view } = setup();
    guest(ctx => module.joinRoom(ctx, { code }));
    secondTab(ctx => module.joinRoom(ctx, { code }));
    host(ctx =>
      module.createPoll(ctx, {
        code,
        prompt: 'When?',
        options: ['Today', 'Tomorrow'],
        seconds: 0,
        hidden: false,
      })
    );
    const poll = test.db.poll.code.filter(code).next().value!;
    const pollId = poll.id;
    guest(ctx => module.vote(ctx, { code, pollId, choice: 1 }));

    // Earlier databases kept the live tally on the poll itself.
    host(({ db }) => {
      db.roomActivity.code.delete(code);
      db.poll.id.update({ ...poll, counts: [0, 1], total: 1 });
    });
    host(ctx => module.joinRoom(ctx, { code }));
    expect(test.runQuery(module.roomAttendance(view, { code }))).toEqual([
      { code, online: 2, pollId, voted: 1, counts: [0, 1], total: 1 },
    ]);
    host(ctx => module.setPollOpen(ctx, { code, pollId, open: false }));
    expect(test.db.poll.id.find(pollId)).toMatchObject({
      counts: [0, 1],
      total: 1,
    });
    host(({ db }) => db.roomActivity.code.delete(code));
    host(ctx => module.setPollOpen(ctx, { code, pollId, open: true }));
    guest(ctx => module.vote(ctx, { code, pollId, choice: 0 }));
    expect(test.runQuery(module.roomAttendance(view, { code }))).toEqual([
      { code, online: 2, pollId, voted: 1, counts: [1, 0], total: 1 },
    ]);
  });

  it('counts only online people who voted in the open poll', () => {
    const { test, host, guest, secondTab, view } = setup();
    host(ctx => module.joinRoom(ctx, { code }));
    guest(ctx => module.joinRoom(ctx, { code }));
    secondTab(ctx => module.joinRoom(ctx, { code }));
    host(ctx =>
      module.createPoll(ctx, {
        code,
        prompt: 'When?',
        options: ['Today', 'Tomorrow'],
        seconds: 0,
        hidden: false,
      })
    );

    const pollId = test.db.poll.byRoomAndOpen.filter([code, true]).next().value!
      .id;
    const attendance = () =>
      test.runQuery(module.roomAttendance(view, { code }));

    expect(attendance()).toEqual([
      { code, online: 2, pollId, voted: 0, counts: [0, 0], total: 0 },
    ]);
    guest(ctx => module.vote(ctx, { code, pollId, choice: 0 }));
    secondTab(ctx => module.vote(ctx, { code, pollId, choice: 1 }));
    expect(attendance()).toEqual([
      { code, online: 2, pollId, voted: 1, counts: [0, 1], total: 1 },
    ]);

    guest(ctx => module.leaveRoom(ctx, { code }));
    expect(attendance()).toEqual([
      { code, online: 2, pollId, voted: 1, counts: [0, 1], total: 1 },
    ]);
    secondTab(ctx => module.onDisconnect(ctx, {}));
    expect(attendance()).toEqual([
      { code, online: 1, pollId, voted: 0, counts: [0, 1], total: 1 },
    ]);

    guest(ctx => module.joinRoom(ctx, { code }));
    expect(attendance()).toEqual([
      { code, online: 2, pollId, voted: 1, counts: [0, 1], total: 1 },
    ]);
    host(ctx => module.vote(ctx, { code, pollId, choice: 0 }));
    expect(attendance()).toEqual([
      { code, online: 2, pollId, voted: 2, counts: [1, 1], total: 2 },
    ]);

    // A ballot stays in the poll when its voter leaves.
    guest(ctx => module.leaveRoom(ctx, { code }));
    expect(attendance()).toEqual([
      { code, online: 1, pollId, voted: 1, counts: [1, 1], total: 2 },
    ]);
    host(ctx => module.leaveRoom(ctx, { code }));
    expect(attendance()).toEqual([
      { code, online: 0, pollId, voted: 0, counts: [1, 1], total: 2 },
    ]);
    guest(ctx => module.joinRoom(ctx, { code }));
    host(ctx => module.joinRoom(ctx, { code }));
    expect(attendance()).toEqual([
      { code, online: 2, pollId, voted: 2, counts: [1, 1], total: 2 },
    ]);
    host(ctx => module.setPollOpen(ctx, { code, pollId, open: false }));
    expect(attendance()).toEqual([
      { code, online: 2, pollId: undefined, voted: 0, counts: [], total: 0 },
    ]);
    guest(ctx => module.joinRoom(ctx, { code: otherCode }));
    host(ctx => module.setPollOpen(ctx, { code, pollId, open: true }));
    expect(attendance()).toEqual([
      { code, online: 1, pollId, voted: 1, counts: [1, 1], total: 2 },
    ]);
  });
});

describe('Room reactions', () => {
  it('requires room attendance and limits each identity across connections', () => {
    const { test, host, guest, secondTab, view } = setup();
    const reactions = (room = code) =>
      module.roomReactions(view, { code: room });
    expect(() =>
      guest(ctx => module.react(ctx, { code, kind: 'heart' }))
    ).toThrow('Join the room');

    host(ctx => module.joinRoom(ctx, { code }));
    guest(ctx => module.joinRoom(ctx, { code }));
    secondTab(ctx => module.joinRoom(ctx, { code: otherCode }));
    expect(() =>
      guest(ctx => module.react(ctx, { code, kind: 'sparkle' }))
    ).toThrow('Unknown reaction.');

    guest(ctx => module.react(ctx, { code, kind: 'heart' }));
    expect(() =>
      secondTab(ctx => module.react(ctx, { code: otherCode, kind: 'wow' }))
    ).toThrow('Wait before');
    host(ctx => module.react(ctx, { code, kind: 'fire' }));
    expect(reactions()).toEqual([
      { id: 1n, code, kind: 'heart', sentAt: Timestamp.UNIX_EPOCH },
      { id: 2n, code, kind: 'fire', sentAt: Timestamp.UNIX_EPOCH },
    ]);
    expect(reactions(otherCode)).toEqual([]);

    const later = new Timestamp(1_000_000n);
    test.clock.set(later);
    secondTab(ctx => module.react(ctx, { code: otherCode, kind: 'wow' }));
    host(ctx => module.react(ctx, { code, kind: 'clap' }));
    expect(reactions()).toHaveLength(3);
    expect(reactions(otherCode)).toEqual([
      { id: 3n, code: otherCode, kind: 'wow', sentAt: later },
    ]);

    const first = test.db.reaction.id.find(1n)!;
    expect(first.scheduledAt).toEqual({
      tag: 'Time',
      value: new Timestamp(5_000_000n),
    });
    expect(() =>
      guest(ctx => module.expireReaction(ctx, { expired: first }))
    ).toThrow('Only the scheduler');
  });

  it('bounds the reaction window independently in each room', () => {
    const { test, host, guest, view } = setup();
    host(ctx => module.joinRoom(ctx, { code }));
    guest(ctx => module.joinRoom(ctx, { code }));
    host(ctx => module.react(ctx, { code, kind: 'heart' }));
    host(ctx => {
      const first = ctx.db.reaction.id.find(1n)!;
      for (let i = 1; i < 127; i++) {
        ctx.db.reaction.insert({ ...first, id: 0n });
      }
    });

    guest(ctx => module.react(ctx, { code, kind: 'clap' }));
    test.clock.set(new Timestamp(1_000_000n));
    expect(() =>
      host(ctx => module.react(ctx, { code, kind: 'fire' }))
    ).toThrow('The room is receiving too many reactions.');
    expect(module.roomReactions(view, { code })).toHaveLength(128);

    host(ctx => module.joinRoom(ctx, { code: otherCode }));
    host(ctx => module.react(ctx, { code: otherCode, kind: 'wow' }));
    expect(module.roomReactions(view, { code: otherCode })).toHaveLength(1);
  });
});
