import { ConnectionId, Timestamp } from 'spacetimedb';
import {
  createModuleTestHarness,
  TestAuth,
} from 'spacetimedb/server/test-utils';
import { describe, expect, it } from 'vitest';
import spacetime, * as module from './index';
import {
  MAX_DRAFTS,
  MAX_OPTIONS,
  MAX_QUESTIONS,
  OPTION_LIMIT,
  PROMPT_LIMIT,
  QUESTION_LIMIT,
  TITLE_LIMIT,
} from './limits';

const code = 'M8H2Z9';
const otherCode = 'W7RQ4D';
const pollDraft = {
  code,
  prompt: ' Start time? ',
  options: [' Morning ', 'Afternoon'],
  seconds: 0,
  hidden: false,
};

function setup() {
  const test = createModuleTestHarness(spacetime, module);
  const person = (subject: string, connection: bigint) => {
    const auth = TestAuth.fromJwtPayload(
      JSON.stringify({ iss: 'live-polls-test', sub: subject }),
      new ConnectionId(connection)
    );
    return {
      call: test.withReducerTx.bind(test, auth),
      view: test.viewContext(auth),
    };
  };
  return {
    test,
    person,
    host: person('host', 1n),
    guest: person('guest', 2n),
    anonymous: test.anonymousViewContext(),
  };
}

describe('Live Polls & Q&A module', () => {
  it('checks room codes and bounds room, poll, and question text', () => {
    const { test, host, guest, anonymous } = setup();
    for (const badCode of ['m8h2z9', 'O8H2Z9', 'M8H2Z', 'M8H2Z9\n']) {
      expect(() =>
        host.call(ctx =>
          module.createRoom(ctx, { code: badCode, title: 'Room' })
        )
      ).toThrow('Invalid room code.');
    }
    for (const title of ['   ', 'x'.repeat(TITLE_LIMIT + 1)]) {
      expect(() =>
        host.call(ctx => module.createRoom(ctx, { code, title }))
      ).toThrow('Room title must be');
    }
    host.call(ctx => module.createRoom(ctx, { code, title: ' Planning ' }));
    expect(() =>
      guest.call(ctx => module.createRoom(ctx, { code, title: 'Other room' }))
    ).toThrow('This room code is taken.');
    expect(test.runQuery(module.roomByCode(anonymous, { code }))).toEqual([
      { code, title: 'Planning', host: host.view.sender },
    ]);
    expect(
      test.runQuery(module.roomByCode(anonymous, { code: otherCode }))
    ).toEqual([]);

    for (const options of [
      ['One'],
      Array.from({ length: MAX_OPTIONS + 1 }, (_, i) => String(i)),
      ['One', '   '],
      ['One', 'x'.repeat(OPTION_LIMIT + 1)],
    ]) {
      expect(() =>
        host.call(ctx => module.createPoll(ctx, { ...pollDraft, options }))
      ).toThrow();
    }
    expect(() =>
      host.call(ctx =>
        module.createPoll(ctx, {
          ...pollDraft,
          options: [' Morning ', 'morning'],
        })
      )
    ).toThrow('Poll options must be different.');
    for (const prompt of [' ', 'x'.repeat(PROMPT_LIMIT + 1)]) {
      expect(() =>
        host.call(ctx => module.createPoll(ctx, { ...pollDraft, prompt }))
      ).toThrow('Poll prompt must be');
    }
    expect(test.runQuery(module.roomPolls(anonymous, { code }))).toEqual([]);

    for (const text of [' ', 'x'.repeat(QUESTION_LIMIT + 1)]) {
      expect(() =>
        guest.call(ctx => module.askQuestion(ctx, { code, text }))
      ).toThrow('Question must be');
    }
    expect(() =>
      guest.call(ctx =>
        module.askQuestion(ctx, { code: otherCode, text: 'Question?' })
      )
    ).toThrow('Room not found.');
    expect(test.runQuery(module.roomQuestions(anonymous, { code }))).toEqual(
      []
    );
  });

  it('bounds the number of questions independently in each room', () => {
    const { test, host, guest, anonymous } = setup();
    host.call(ctx => module.createRoom(ctx, { code, title: 'Planning' }));
    host.call(ctx =>
      module.createRoom(ctx, { code: otherCode, title: 'Feedback' })
    );
    host.call(ctx => {
      for (let i = 1; i < MAX_QUESTIONS; i++) {
        ctx.db.question.insert({
          id: 0n,
          code,
          text: `Question ${i}`,
          upvotes: 0,
          answered: false,
        });
      }
    });
    guest.call(ctx => module.askQuestion(ctx, { code, text: 'Last question' }));
    expect(() =>
      guest.call(ctx =>
        module.askQuestion(ctx, { code, text: 'Another question' })
      )
    ).toThrow(`This room has reached its limit of ${MAX_QUESTIONS} questions.`);
    guest.call(ctx =>
      module.askQuestion(ctx, { code: otherCode, text: 'First question' })
    );
    expect(
      test.runQuery(module.roomQuestions(anonymous, { code }))
    ).toHaveLength(MAX_QUESTIONS);
    expect(
      test.runQuery(module.roomQuestions(anonymous, { code: otherCode }))
    ).toHaveLength(1);
  });

  it('lets only the host open and close one poll at a time per room', () => {
    const { test, host, guest, anonymous } = setup();
    host.call(ctx => module.createRoom(ctx, { code, title: 'Planning' }));
    guest.call(ctx =>
      module.createRoom(ctx, { code: otherCode, title: 'Feedback' })
    );
    expect(() => guest.call(ctx => module.createPoll(ctx, pollDraft))).toThrow(
      'Only the host'
    );
    host.call(ctx => module.createPoll(ctx, pollDraft));
    guest.call(ctx =>
      module.createPoll(ctx, { ...pollDraft, code: otherCode })
    );
    const first = test.db.poll.code.filter(code).next().value!;
    const other = test.db.poll.code.filter(otherCode).next().value!;
    expect(test.runQuery(module.roomPolls(anonymous, { code }))).toEqual([
      { ...first, prompt: 'Start time?', options: ['Morning', 'Afternoon'] },
    ]);
    expect(() => host.call(ctx => module.createPoll(ctx, pollDraft))).toThrow(
      'Close the current poll first.'
    );
    expect(() =>
      guest.call(ctx =>
        module.setPollOpen(ctx, { code, pollId: first.id, open: false })
      )
    ).toThrow('Only the host');
    expect(() =>
      host.call(ctx =>
        module.setPollOpen(ctx, { code, pollId: other.id, open: false })
      )
    ).toThrow('Poll not found in this room.');
    host.call(ctx =>
      module.setPollOpen(ctx, { code, pollId: first.id, open: false })
    );
    host.call(ctx =>
      module.createPoll(ctx, { ...pollDraft, prompt: 'Location?' })
    );
    expect(() =>
      host.call(ctx =>
        module.setPollOpen(ctx, { code, pollId: first.id, open: true })
      )
    ).toThrow('Close the current poll first.');
    expect(test.db.poll.id.find(first.id)?.open).toBe(false);
    expect(test.db.poll.id.find(other.id)?.open).toBe(true);
  });

  it('keeps one changeable ballot per identity and exposes only the caller’s votes', () => {
    const { test, host, guest, person } = setup();
    const reconnected = person('guest', 3n);
    host.call(ctx => module.createRoom(ctx, { code, title: 'Planning' }));
    host.call(ctx => module.createPoll(ctx, pollDraft));
    const pollId = test.db.poll.code.filter(code).next().value!.id;
    const pollBeforeVoting = test.db.poll.id.find(pollId);
    const ballot = { code, pollId, choice: 0 };
    host.call(ctx => module.vote(ctx, ballot));
    guest.call(ctx => module.vote(ctx, ballot));
    reconnected.call(ctx => module.vote(ctx, ballot));
    expect(test.db.roomActivity.code.find(code)?.counts).toEqual([2, 0]);
    expect(test.db.poll.id.find(pollId)).toEqual(pollBeforeVoting);
    reconnected.call(ctx => module.vote(ctx, { ...ballot, choice: 1 }));
    expect(test.db.roomActivity.code.find(code)?.counts).toEqual([1, 1]);
    expect(test.runQuery(module.myVotes(guest.view, { code }))).toMatchObject([
      { pollId, choice: 1, voter: guest.view.sender },
    ]);
    expect(test.runQuery(module.myVotes(host.view, { code }))).toMatchObject([
      { pollId, choice: 0, voter: host.view.sender },
    ]);
    expect(
      test.runQuery(module.myVotes(guest.view, { code: otherCode }))
    ).toEqual([]);
    expect(() =>
      guest.call(ctx => module.vote(ctx, { ...ballot, choice: 2 }))
    ).toThrow('Choose an option from this poll.');
    expect(() =>
      guest.call(ctx => module.vote(ctx, { ...ballot, code: otherCode }))
    ).toThrow('Poll not found in this room.');
    host.call(ctx => module.setPollOpen(ctx, { code, pollId, open: false }));
    expect(() => guest.call(ctx => module.vote(ctx, ballot))).toThrow(
      'This poll is closed.'
    );
    host.call(ctx => module.setPollOpen(ctx, { code, pollId, open: true }));
    expect(test.db.roomActivity.code.find(code)?.counts).toEqual([1, 1]);
  });

  it('keeps drafts private and lets the host launch them in any order', () => {
    const { test, host, guest, anonymous } = setup();
    host.call(ctx => module.createRoom(ctx, { code, title: 'Planning' }));
    host.call(ctx =>
      module.createRoom(ctx, { code: otherCode, title: 'Feedback' })
    );
    expect(() => guest.call(ctx => module.queuePoll(ctx, pollDraft))).toThrow(
      'Only the host'
    );
    expect(() =>
      host.call(ctx => module.queuePoll(ctx, { ...pollDraft, seconds: 17 }))
    ).toThrow('Choose a supported poll duration.');
    host.call(ctx => module.queuePoll(ctx, pollDraft));
    host.call(ctx =>
      module.queuePoll(ctx, {
        ...pollDraft,
        prompt: 'Location?',
        seconds: 15,
        hidden: true,
      })
    );
    const [first, second] = [...test.db.draft.code.filter(code)];
    expect(test.runQuery(module.myDrafts(host.view, { code }))).toHaveLength(2);
    expect(
      test.runQuery(module.myDrafts(host.view, { code: otherCode }))
    ).toEqual([]);
    expect(test.runQuery(module.myDrafts(guest.view, { code }))).toEqual([]);
    expect(test.runQuery(module.roomPolls(anonymous, { code }))).toEqual([]);
    expect(() =>
      guest.call(ctx => module.launchPoll(ctx, { code, draftId: second.id }))
    ).toThrow('Only the host');
    expect(() =>
      host.call(ctx =>
        module.launchPoll(ctx, { code: otherCode, draftId: second.id })
      )
    ).toThrow('Draft not found in this room.');
    host.call(ctx => module.launchPoll(ctx, { code, draftId: second.id }));
    expect(test.runQuery(module.roomPolls(anonymous, { code }))).toMatchObject([
      { prompt: 'Location?', open: true, hidden: true, seconds: 15 },
    ]);
    expect(test.runQuery(module.myDrafts(host.view, { code }))).toEqual([
      first,
    ]);
    expect(() =>
      host.call(ctx => module.launchPoll(ctx, { code, draftId: first.id }))
    ).toThrow('Close the current poll first.');
    expect(() =>
      guest.call(ctx => module.removeDraft(ctx, { code, draftId: first.id }))
    ).toThrow('Only the host');
    host.call(ctx => module.removeDraft(ctx, { code, draftId: first.id }));
    expect(test.runQuery(module.myDrafts(host.view, { code }))).toEqual([]);
  });

  it('caps drafts per room', () => {
    const { test, host } = setup();
    host.call(ctx => module.createRoom(ctx, { code, title: 'Planning' }));
    host.call(ctx =>
      module.createRoom(ctx, { code: otherCode, title: 'Feedback' })
    );
    host.call(ctx => {
      for (let i = 0; i < MAX_DRAFTS; i++) {
        module.queuePoll(ctx, pollDraft);
      }
    });
    expect(() => host.call(ctx => module.queuePoll(ctx, pollDraft))).toThrow(
      `This room has reached its limit of ${MAX_DRAFTS} drafts.`
    );
    host.call(ctx => module.queuePoll(ctx, { ...pollDraft, code: otherCode }));
    expect(test.runQuery(module.myDrafts(host.view, { code }))).toHaveLength(
      MAX_DRAFTS
    );
    expect(
      test.runQuery(module.myDrafts(host.view, { code: otherCode }))
    ).toHaveLength(1);
  });

  it('rejects late votes and ignores old schedules after a timed poll reopens', () => {
    const { test, host, guest } = setup();
    const runTimer = test.withReducerTx.bind(test, TestAuth.internal());
    host.call(ctx => module.createRoom(ctx, { code, title: 'Planning' }));
    host.call(ctx => module.createPoll(ctx, { ...pollDraft, seconds: 10 }));
    const poll = test.db.poll.code.filter(code).next().value!;
    const pollId = poll.id;
    const timer = test.db.pollCloseTimer.pollId.find(pollId)!;
    expect(poll.endsAt?.microsSinceUnixEpoch).toBe(10_000_000n);
    expect(timer.scheduledAt).toEqual({ tag: 'Time', value: poll.endsAt });
    expect(() =>
      host.call(ctx => module.closePollOnTimer(ctx, { timer }))
    ).toThrow('Timed polls can only close automatically.');
    runTimer(ctx => module.closePollOnTimer(ctx, { timer }));
    expect(test.db.poll.id.find(pollId)?.open).toBe(true);

    test.clock.set(new Timestamp(9_999_999n));
    guest.call(ctx => module.vote(ctx, { code, pollId, choice: 0 }));
    test.clock.set(new Timestamp(10_000_000n));
    expect(() =>
      guest.call(ctx => module.vote(ctx, { code, pollId, choice: 1 }))
    ).toThrow('This poll is closed.');
    host.call(ctx => module.setPollOpen(ctx, { code, pollId, open: false }));
    expect(test.db.pollCloseTimer.pollId.find(pollId)).toBeNull();
    host.call(ctx => module.setPollOpen(ctx, { code, pollId, open: true }));
    const nextTimer = test.db.pollCloseTimer.pollId.find(pollId)!;
    expect(test.db.poll.id.find(pollId)?.openedAt.microsSinceUnixEpoch).toBe(
      10_000_000n
    );
    expect(nextTimer.scheduledId).not.toBe(timer.scheduledId);
    expect(test.db.poll.id.find(pollId)?.endsAt?.microsSinceUnixEpoch).toBe(
      20_000_000n
    );
    test.clock.set(new Timestamp(20_000_000n));
    runTimer(ctx => module.closePollOnTimer(ctx, { timer }));
    expect(test.db.poll.id.find(pollId)?.open).toBe(true);
    runTimer(ctx => module.closePollOnTimer(ctx, { timer: nextTimer }));
    expect(test.db.poll.id.find(pollId)).toMatchObject({
      open: false,
      counts: [1, 0],
    });
    expect(test.db.poll.id.find(pollId)?.endsAt).toBeUndefined();
    expect(test.db.pollCloseTimer.pollId.find(pollId)).toBeNull();
  });

  it('keeps hidden tallies private until the host reveals closed results', () => {
    const { test, host, guest, anonymous, person } = setup();
    const reconnected = person('guest', 3n);
    host.call(ctx => module.createRoom(ctx, { code, title: 'Planning' }));
    host.call(ctx => module.createPoll(ctx, { ...pollDraft, hidden: true }));
    const pollId = test.db.poll.code.filter(code).next().value!.id;
    const target = { code, pollId };
    const results = () => test.runQuery(module.roomPolls(anonymous, { code }));
    const activity = () =>
      test.runQuery(module.roomAttendance(anonymous, { code }));

    host.call(ctx => module.vote(ctx, { ...target, choice: 0 }));
    guest.call(ctx => module.vote(ctx, { ...target, choice: 0 }));
    reconnected.call(ctx => module.vote(ctx, { ...target, choice: 1 }));
    expect(results()).toMatchObject([{ hidden: true, counts: [], total: 0 }]);
    expect(activity()).toMatchObject([
      { pollId, counts: [], total: 2, voted: 0 },
    ]);
    expect(test.runQuery(module.myVotes(guest.view, { code }))).toMatchObject([
      { pollId, choice: 1 },
    ]);
    expect(() => host.call(ctx => module.revealPoll(ctx, target))).toThrow(
      'Close the poll before revealing results.'
    );

    host.call(ctx => module.setPollOpen(ctx, { ...target, open: false }));
    expect(results()).toMatchObject([
      { open: false, hidden: true, counts: [], total: 2 },
    ]);
    expect(() => guest.call(ctx => module.revealPoll(ctx, target))).toThrow(
      'Only the host'
    );
    host.call(ctx => module.revealPoll(ctx, target));
    host.call(ctx => module.revealPoll(ctx, target));
    expect(results()).toMatchObject([
      { open: false, hidden: false, counts: [1, 1], total: 2 },
    ]);

    host.call(ctx => module.setPollOpen(ctx, { ...target, open: true }));
    guest.call(ctx => module.vote(ctx, { ...target, choice: 0 }));
    expect(results()).toMatchObject([
      { open: true, hidden: false, counts: [], total: 0 },
    ]);
    expect(activity()).toMatchObject([{ pollId, counts: [2, 0], total: 2 }]);
  });

  it('keeps one ballot and one upvote per identity across connections', () => {
    const { test, host, guest, person } = setup();
    const secondTab = person('guest', 3n);
    host.call(ctx => module.createRoom(ctx, { code, title: 'Game night' }));
    host.call(ctx => module.createPoll(ctx, pollDraft));
    host.call(ctx =>
      module.askQuestion(ctx, { code, text: 'Can we play in teams?' })
    );
    const pollId = test.db.poll.code.filter(code).next().value!.id;
    const questionId = test.db.question.code.filter(code).next().value!.id;
    guest.call(ctx => module.vote(ctx, { code, pollId, choice: 0 }));
    guest.call(ctx => module.toggleUpvote(ctx, { code, questionId }));

    secondTab.call(ctx => module.vote(ctx, { code, pollId, choice: 1 }));
    secondTab.call(ctx => module.toggleUpvote(ctx, { code, questionId }));
    expect(test.db.roomActivity.code.find(code)?.counts).toEqual([0, 1]);
    expect(test.runQuery(module.myVotes(guest.view, { code }))).toMatchObject([
      { pollId, choice: 1 },
    ]);
    expect(test.db.question.id.find(questionId)?.upvotes).toBe(0);
    expect(test.runQuery(module.myUpvotes(guest.view, { code }))).toEqual([]);
  });

  it('keeps questions anonymous and scopes upvotes and moderation to the room', () => {
    const { test, host, guest, anonymous } = setup();
    host.call(ctx => module.createRoom(ctx, { code, title: 'Planning' }));
    host.call(ctx =>
      module.createRoom(ctx, { code: otherCode, title: 'Feedback' })
    );
    host.call(ctx =>
      module.askQuestion(ctx, { code, text: ' When do we start? ' })
    );
    guest.call(ctx =>
      module.askQuestion(ctx, { code: otherCode, text: 'How did it go?' })
    );
    const questionId = test.db.question.code.filter(code).next().value!.id;
    const target = { code, questionId };
    guest.call(ctx => module.toggleUpvote(ctx, target));
    host.call(ctx => module.toggleUpvote(ctx, target));
    expect(test.db.question.id.find(questionId)?.upvotes).toBe(2);
    expect(test.runQuery(module.myUpvotes(guest.view, { code }))).toMatchObject(
      [{ questionId, voter: guest.view.sender }]
    );
    guest.call(ctx => module.toggleUpvote(ctx, target));
    expect(test.runQuery(module.myUpvotes(guest.view, { code }))).toEqual([]);
    expect(
      test.runQuery(module.myUpvotes(host.view, { code: otherCode }))
    ).toEqual([]);
    expect(() =>
      guest.call(ctx =>
        module.toggleUpvote(ctx, { ...target, code: otherCode })
      )
    ).toThrow('Question not found in this room.');
    expect(() =>
      guest.call(ctx => module.setAnswered(ctx, { ...target, answered: true }))
    ).toThrow('Only the host');
    expect(() =>
      host.call(ctx =>
        module.setAnswered(ctx, { ...target, code: otherCode, answered: true })
      )
    ).toThrow('Question not found in this room.');
    host.call(ctx => module.setAnswered(ctx, { ...target, answered: true }));
    expect(test.runQuery(module.roomQuestions(anonymous, { code }))).toEqual([
      {
        id: questionId,
        code,
        text: 'When do we start?',
        upvotes: 1,
        answered: true,
      },
    ]);
    host.call(ctx => module.toggleUpvote(ctx, target));
    expect(test.db.question.id.find(questionId)?.upvotes).toBe(0);
    host.call(ctx => module.setAnswered(ctx, { ...target, answered: false }));
    expect(test.db.question.id.find(questionId)?.answered).toBe(false);
  });
});
