import { type Infer, ScheduleAt, Timestamp } from 'spacetimedb';
import {
  type InferSchema,
  type ReducerCtx,
  SenderError,
  t,
} from 'spacetimedb/server';
import {
  CODE_PATTERN,
  MAX_DRAFTS,
  MAX_OPTIONS,
  MAX_QUESTIONS,
  OPTION_LIMIT,
  POLL_DURATIONS,
  PROMPT_LIMIT,
  QUESTION_LIMIT,
  TITLE_LIMIT,
} from './limits';
import { isOnline } from './presence';
import spacetime, { pollCloseTimer } from './schema';

type Context = ReducerCtx<InferSchema<typeof spacetime>>;

const pollInput = {
  code: t.string(),
  prompt: t.string(),
  options: t.array(t.string()),
  seconds: t.u32(),
  hidden: t.bool(),
};
type PollInput = Infer<typeof pollInput>;

function requireRoom(ctx: Context, code: string) {
  const room = ctx.db.room.code.find(code);
  if (!room) throw new SenderError('Room not found.');
  return room;
}

function requireHost(ctx: Context, code: string) {
  const room = requireRoom(ctx, code);
  if (!room.host.isEqual(ctx.sender)) {
    throw new SenderError('Only the host can do that.');
  }
}

function requireClosedPolls(ctx: Context, code: string) {
  if (!ctx.db.poll.byRoomAndOpen.filter([code, true]).next().done) {
    throw new SenderError('Close the current poll first.');
  }
}

function findPoll(ctx: Context, code: string, id: bigint) {
  const poll = ctx.db.poll.id.find(id);
  if (!poll || poll.code !== code)
    throw new SenderError('Poll not found in this room.');
  return poll;
}

function findDraft(ctx: Context, code: string, id: bigint) {
  const draft = ctx.db.draft.id.find(id);
  if (!draft || draft.code !== code) {
    throw new SenderError('Draft not found in this room.');
  }
  return draft;
}

function findQuestion(ctx: Context, code: string, id: bigint) {
  const question = ctx.db.question.id.find(id);
  if (!question || question.code !== code) {
    throw new SenderError('Question not found in this room.');
  }
  return question;
}

function checkedText(value: string, limit: number, label: string) {
  const text = value.trim();
  if (!text || text.length > limit) {
    throw new SenderError(`${label} must be 1 to ${limit} characters.`);
  }
  return text;
}

const idle = { pollId: undefined, voted: 0, counts: [], total: 0 };

export const createRoom = spacetime.reducer(
  { code: t.string(), title: t.string() },
  (ctx, { code, title }) => {
    if (!CODE_PATTERN.test(code)) throw new SenderError('Invalid room code.');
    if (ctx.db.room.code.find(code))
      throw new SenderError('This room code is taken.');
    ctx.db.room.insert({
      code,
      title: checkedText(title, TITLE_LIMIT, 'Room title'),
      host: ctx.sender,
    });
    ctx.db.roomActivity.insert({ code, online: 0, ...idle });
  }
);

function validatePoll(input: PollInput): PollInput {
  const { options, seconds } = input;
  if (options.length < 2 || options.length > MAX_OPTIONS) {
    throw new SenderError(`A poll needs 2 to ${MAX_OPTIONS} options.`);
  }
  const pollOptions = options.map(option =>
    checkedText(option, OPTION_LIMIT, 'Each option')
  );
  if (
    new Set(pollOptions.map(option => option.toLowerCase())).size !==
    pollOptions.length
  ) {
    throw new SenderError('Poll options must be different.');
  }
  if (!POLL_DURATIONS.includes(seconds)) {
    throw new SenderError('Choose a supported poll duration.');
  }
  return {
    ...input,
    prompt: checkedText(input.prompt, PROMPT_LIMIT, 'Poll prompt'),
    options: pollOptions,
  };
}

function pollDeadline(ctx: Context, seconds: number) {
  if (seconds === 0) return undefined;
  return new Timestamp(
    ctx.timestamp.microsSinceUnixEpoch + BigInt(seconds) * 1_000_000n
  );
}

function schedulePollClose(
  ctx: Context,
  pollId: bigint,
  endsAt: Timestamp | undefined
) {
  if (!endsAt) return;
  ctx.db.pollCloseTimer.insert({
    scheduledId: 0n,
    scheduledAt: ScheduleAt.time(endsAt.microsSinceUnixEpoch),
    pollId,
  });
}

function openNewPoll(ctx: Context, input: PollInput) {
  const { code, prompt, options, hidden, seconds } = input;
  const endsAt = pollDeadline(ctx, seconds);
  const poll = ctx.db.poll.insert({
    id: 0n,
    code,
    prompt,
    options,
    counts: [],
    open: true,
    hidden,
    total: 0,
    openedAt: ctx.timestamp,
    seconds,
    endsAt,
  });
  const activity = ctx.db.roomActivity.code.find(code)!;
  ctx.db.roomActivity.code.update({
    ...activity,
    pollId: poll.id,
    counts: hidden ? [] : options.map(() => 0),
  });
  schedulePollClose(ctx, poll.id, endsAt);
}

export const createPoll = spacetime.reducer(pollInput, (ctx, input) => {
  requireHost(ctx, input.code);
  requireClosedPolls(ctx, input.code);
  openNewPoll(ctx, validatePoll(input));
});

export const queuePoll = spacetime.reducer(pollInput, (ctx, input) => {
  requireHost(ctx, input.code);
  let draftCount = 0;
  for (const _draft of ctx.db.draft.code.filter(input.code)) {
    if (++draftCount >= MAX_DRAFTS) {
      throw new SenderError(
        `This room has reached its limit of ${MAX_DRAFTS} drafts.`
      );
    }
  }
  ctx.db.draft.insert({ id: 0n, ...validatePoll(input) });
});

const draftTarget = { code: t.string(), draftId: t.u64() };

export const launchPoll = spacetime.reducer(
  draftTarget,
  (ctx, { code, draftId }) => {
    requireHost(ctx, code);
    const draft = findDraft(ctx, code, draftId);
    requireClosedPolls(ctx, code);
    openNewPoll(ctx, draft);
    ctx.db.draft.id.delete(draftId);
  }
);

export const removeDraft = spacetime.reducer(
  draftTarget,
  (ctx, { code, draftId }) => {
    requireHost(ctx, code);
    findDraft(ctx, code, draftId);
    ctx.db.draft.id.delete(draftId);
  }
);

function closePoll(ctx: Context, poll: ReturnType<typeof findPoll>) {
  const { code, online, counts, total } = ctx.db.roomActivity.code.find(
    poll.code
  )!;
  ctx.db.poll.id.update({
    ...poll,
    open: false,
    endsAt: undefined,
    counts,
    total,
  });
  ctx.db.roomActivity.code.update({ code, online, ...idle });
  ctx.db.pollCloseTimer.pollId.delete(poll.id);
}

export const setPollOpen = spacetime.reducer(
  { code: t.string(), pollId: t.u64(), open: t.bool() },
  (ctx, { code, pollId, open }) => {
    requireHost(ctx, code);
    const poll = findPoll(ctx, code, pollId);
    if (poll.open === open) return;
    if (open) {
      requireClosedPolls(ctx, code);
      const endsAt = pollDeadline(ctx, poll.seconds);
      const activity = ctx.db.roomActivity.code.find(code)!;
      // Rebuild participation only when reopening a poll with existing ballots.
      const online = new Set<string>();
      for (const { attendee } of ctx.db.attendance.code.filter(code)) {
        online.add(attendee.toHexString());
      }
      let voted = 0;
      for (const { voter } of ctx.db.pollVote.pollId.filter(pollId)) {
        if (online.has(voter.toHexString())) voted++;
      }
      ctx.db.roomActivity.code.update({
        ...activity,
        pollId,
        voted,
        counts: poll.counts,
        total: poll.total,
      });
      ctx.db.poll.id.update({
        ...poll,
        open,
        openedAt: ctx.timestamp,
        endsAt,
        counts: [],
        total: 0,
      });
      schedulePollClose(ctx, pollId, endsAt);
    } else {
      closePoll(ctx, poll);
    }
  }
);

export const closePollOnTimer = spacetime.reducer(
  { onSchedule: pollCloseTimer },
  { timer: pollCloseTimer.rowType },
  (ctx, { timer }) => {
    if (!ctx.senderAuth.isInternal) {
      throw new SenderError('Timed polls can only close automatically.');
    }
    const poll = ctx.db.poll.id.find(timer.pollId);
    const activeTimer = ctx.db.pollCloseTimer.pollId.find(timer.pollId);
    if (
      activeTimer?.scheduledId === timer.scheduledId &&
      poll?.open &&
      poll.endsAt &&
      poll.endsAt.microsSinceUnixEpoch <= ctx.timestamp.microsSinceUnixEpoch
    ) {
      closePoll(ctx, poll);
    }
  }
);

export const revealPoll = spacetime.reducer(
  { code: t.string(), pollId: t.u64() },
  (ctx, { code, pollId }) => {
    requireHost(ctx, code);
    const poll = findPoll(ctx, code, pollId);
    if (poll.open)
      throw new SenderError('Close the poll before revealing results.');
    if (!poll.hidden) return;
    const counts = poll.options.map(() => 0);
    for (const ballot of ctx.db.pollVote.pollId.filter(pollId)) {
      counts[ballot.choice]++;
    }
    ctx.db.poll.id.update({ ...poll, counts, hidden: false });
  }
);

export const vote = spacetime.reducer(
  { code: t.string(), pollId: t.u64(), choice: t.u32() },
  (ctx, { code, pollId, choice }) => {
    const poll = findPoll(ctx, code, pollId);
    if (
      !poll.open ||
      (poll.endsAt &&
        poll.endsAt.microsSinceUnixEpoch <= ctx.timestamp.microsSinceUnixEpoch)
    ) {
      throw new SenderError('This poll is closed.');
    }
    if (
      !Number.isInteger(choice) ||
      choice < 0 ||
      choice >= poll.options.length
    ) {
      throw new SenderError('Choose an option from this poll.');
    }
    const previous = ctx.db.pollVote.byRoomVoterAndPoll
      .filter([code, ctx.sender, pollId])
      .next().value;
    if (previous?.choice === choice) return;

    if (previous) {
      ctx.db.pollVote.id.update({ ...previous, choice });
    } else {
      ctx.db.pollVote.insert({
        id: 0n,
        code,
        voter: ctx.sender,
        pollId,
        choice,
      });
    }
    if (poll.hidden && previous) return;
    const activity = ctx.db.roomActivity.code.find(code)!;
    const counts = [...activity.counts];
    if (!poll.hidden) {
      if (previous) counts[previous.choice]--;
      counts[choice]++;
    }
    ctx.db.roomActivity.code.update({
      ...activity,
      counts,
      total: activity.total + (previous ? 0 : 1),
      voted:
        activity.voted +
        (!previous && isOnline(ctx.db, code, ctx.sender) ? 1 : 0),
    });
  }
);

export const askQuestion = spacetime.reducer(
  { code: t.string(), text: t.string() },
  (ctx, { code, text }) => {
    requireRoom(ctx, code);
    const questionText = checkedText(text, QUESTION_LIMIT, 'Question');
    let questionCount = 0;
    for (const _question of ctx.db.question.code.filter(code)) {
      if (++questionCount >= MAX_QUESTIONS) {
        throw new SenderError(
          `This room has reached its limit of ${MAX_QUESTIONS} questions.`
        );
      }
    }
    ctx.db.question.insert({
      id: 0n,
      code,
      text: questionText,
      upvotes: 0,
      answered: false,
    });
  }
);

export const toggleUpvote = spacetime.reducer(
  { code: t.string(), questionId: t.u64() },
  (ctx, { code, questionId }) => {
    const question = findQuestion(ctx, code, questionId);
    const previous = ctx.db.questionUpvote.byRoomVoterAndQuestion
      .filter([code, ctx.sender, questionId])
      .next().value;
    if (previous) {
      ctx.db.questionUpvote.id.delete(previous.id);
    } else {
      ctx.db.questionUpvote.insert({
        id: 0n,
        code,
        voter: ctx.sender,
        questionId,
      });
    }
    const upvotes = question.upvotes + (previous ? -1 : 1);
    ctx.db.question.id.update({ ...question, upvotes });
  }
);

export const setAnswered = spacetime.reducer(
  { code: t.string(), questionId: t.u64(), answered: t.bool() },
  (ctx, { code, questionId, answered }) => {
    requireHost(ctx, code);
    const question = findQuestion(ctx, code, questionId);
    if (question.answered !== answered) {
      ctx.db.question.id.update({ ...question, answered });
    }
  }
);
