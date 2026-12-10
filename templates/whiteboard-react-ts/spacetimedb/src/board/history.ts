import { SenderError } from 'spacetimedb/server';
import { HISTORY_BYTES, HISTORY_RECORDS, MERGE_WINDOW } from '../limits';
import type {
  Change,
  Ctx,
  HistoryStack,
  HistoryStep,
  Merge,
  Presence,
} from '../schema';
import { olderThan } from './access';
import { heldByOther } from './selection';
import { editBoard, type BoardWriter } from './store';

const NO_MERGE: Merge = { tag: 'None' };

const json = (value: unknown) =>
  JSON.stringify(value, (_k, v) => (typeof v === 'bigint' ? v.toString() : v));

const byteSize = (change: Change) => json(change).length;

const sameMerge = (a: Merge, b: Merge) =>
  a.tag !== 'None' &&
  a.tag === b.tag &&
  (a.tag !== 'Typing' || a.value === (b as typeof a).value);

const idsOf = (change: Change) => new Set(change.items.map(c => c.id));

/** Nudges merge only while they move the same items. */
const mergesInto = (prev: Change, next: Change, merge: Merge) => {
  if (merge.tag !== 'Nudge') return true;
  const a = idsOf(prev);
  const b = idsOf(next);
  return a.size === b.size && [...b].every(id => a.has(id));
};

const isEmpty = (change: Change) =>
  change.items.length === 0 && change.links.length === 0;

const stepsOf = (ctx: Ctx, presenceId: bigint) => [
  ...ctx.db.history.presenceId.filter(presenceId),
];

const newest = (steps: readonly HistoryStep[], stack: HistoryStack) => {
  let found: HistoryStep | undefined;
  for (const step of steps) {
    if (step.stack.tag === stack && (!found || step.id > found.id))
      found = step;
  }
  return found;
};

const changeOf = (ctx: Ctx, step: HistoryStep) =>
  ctx.db.historyChange.historyId.find(step.id)!.change;

const drop = (ctx: Ctx, step: HistoryStep) => {
  ctx.db.history.id.delete(step.id);
  ctx.db.historyChange.historyId.delete(step.id);
};

/** Deletes a tab's undo and redo. */
export const forget = (ctx: Ctx, presenceId: bigint) => {
  for (const step of stepsOf(ctx, presenceId)) drop(ctx, step);
};

/** Folds `next` into `prev`: an item changed twice in a row keeps its first `before`. */
const combine = (prev: Change, next: Change): Change => {
  const items = [...prev.items];
  for (const change of next.items) {
    const i = items.findLastIndex(c => c.id === change.id);
    const chained =
      i >= 0 &&
      items[i].stampAfter !== undefined &&
      items[i].stampAfter === change.before?.item.stamp;
    if (chained) items[i] = { ...items[i], stampAfter: change.stampAfter };
    else items.push(change);
  }
  return { items, links: [...prev.links, ...next.links] };
};

const push = (
  ctx: Ctx,
  presenceId: bigint,
  stack: HistoryStack,
  change: Change,
  merge: Merge
) => {
  const step = ctx.db.history.insert({
    id: 0n,
    presenceId,
    stack: { tag: stack },
    bytes: byteSize(change),
    merge,
    at: ctx.timestamp,
  });
  ctx.db.historyChange.insert({ historyId: step.id, change });
  return step;
};

/** Drops the oldest steps over budget. The newest stays even when it alone is over. */
const trim = (ctx: Ctx, steps: HistoryStep[]) => {
  steps.sort((a, b) => (a.id < b.id ? -1 : 1));
  let bytes = steps.reduce((sum, s) => sum + s.bytes, 0);
  while (
    steps.length > 1 &&
    (steps.length > HISTORY_RECORDS || bytes > HISTORY_BYTES)
  ) {
    const oldest = steps.shift()!;
    bytes -= oldest.bytes;
    drop(ctx, oldest);
  }
};

/** Keeps the tab's public undo and redo flags in step with its history. */
export const syncFlags = (
  ctx: Ctx,
  presenceId: bigint,
  steps: readonly HistoryStep[] = stepsOf(ctx, presenceId)
) => {
  const canUndo = steps.some(s => s.stack.tag === 'Undo');
  const canRedo = steps.some(s => s.stack.tag === 'Redo');
  const me = ctx.db.presence.id.find(presenceId);
  if (me && (me.canUndo !== canUndo || me.canRedo !== canRedo)) {
    ctx.db.presence.id.update({ ...me, canUndo, canRedo });
  }
};

/** Records a change for undo. Quick repeats of the same merge are one step. */
const record = (ctx: Ctx, me: Presence, change: Change, merge: Merge) => {
  if (isEmpty(change)) return;
  const steps: HistoryStep[] = [];
  for (const step of stepsOf(ctx, me.id)) {
    if (step.stack.tag === 'Redo') drop(ctx, step);
    else steps.push(step);
  }

  const last = newest(steps, 'Undo');
  const prev =
    last &&
    sameMerge(last.merge, merge) &&
    !olderThan(ctx, last.at, MERGE_WINDOW)
      ? changeOf(ctx, last)
      : undefined;
  if (last && prev && mergesInto(prev, change, merge)) {
    const combined = combine(prev, change);
    ctx.db.historyChange.historyId.update({
      historyId: last.id,
      change: combined,
    });
    steps[steps.indexOf(last)] = ctx.db.history.id.update({
      ...last,
      bytes: byteSize(combined),
      at: ctx.timestamp,
    });
  } else {
    steps.push(push(ctx, me.id, 'Undo', change, merge));
  }
  trim(ctx, steps);
  syncFlags(ctx, me.id, steps);
};

/** Edits the tab's board and records the change for undo. */
export const edit = (
  ctx: Ctx,
  me: Presence,
  run: (board: BoardWriter) => void,
  merge: Merge = NO_MERGE
) => record(ctx, me, editBoard(ctx, me.boardId, run), merge);

/**
 * Puts back what a change replaced, skipping anything changed since, anything
 * another tab holds and anything the board has no room for.
 */
const reverse = (
  board: BoardWriter,
  change: Change,
  heldByOther: (id: bigint) => boolean
) => {
  for (const { id, before, stampAfter } of [...change.items].reverse()) {
    const current = board.item(id);
    const untouched =
      stampAfter === undefined ? !current : current?.stamp === stampAfter;
    if (!untouched || heldByOther(id)) continue;
    if (!before) board.remove(current!);
    else if (current) board.update(current, before.item);
    else {
      const next = { ...before.item, id, points: before.points };
      if (board.canAdd(next)) board.add(next);
    }
  }
  for (const { link, existedBefore } of [...change.links].reverse()) {
    const current = board.linkById(link.id);
    if (!existedBefore) {
      if (current) board.unlink(current);
    } else if (
      !current &&
      board.hasRoomForLink() &&
      board.canLink(link.fromItemId, link.toItemId)
    ) {
      board.link(link.fromItemId, link.toItemId, link.id);
    }
  }
};

/**
 * Undoes or redoes the tab's latest step. Steps with nothing left to put back
 * (changed since, held, or no room on the board) are dropped and the next one
 * is tried.
 */
export const revert = (ctx: Ctx, me: Presence, from: HistoryStack) => {
  const to: HistoryStack = from === 'Undo' ? 'Redo' : 'Undo';
  const steps = stepsOf(ctx, me.id);
  if (!newest(steps, from))
    throw new SenderError(`Nothing to ${from.toLowerCase()}`);
  for (let step; (step = newest(steps, from));) {
    const change = changeOf(ctx, step);
    drop(ctx, step);
    steps.splice(steps.indexOf(step), 1);
    const undone = editBoard(ctx, me.boardId, board =>
      reverse(board, change, id => heldByOther(ctx, me, id))
    );
    if (!isEmpty(undone)) {
      steps.push(push(ctx, me.id, to, undone, NO_MERGE));
      trim(ctx, steps);
      break;
    }
  }
  syncFlags(ctx, me.id, steps);
};
