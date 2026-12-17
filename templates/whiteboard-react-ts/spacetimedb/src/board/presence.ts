import { Timestamp } from 'spacetimedb';
import { SenderError } from 'spacetimedb/server';
import { PEOPLE_PER_BOARD, PERSON_COLORS } from '../limits';
import type { Ctx } from '../schema';
import { presenceOf } from './access';
import { touchBoard } from './boards';
import { forget, syncFlags } from './history';

export const clearPreview = (ctx: Ctx, presenceId: bigint) => {
  if (!ctx.db.ink.presenceId.delete(presenceId)) return;
  const tab = ctx.db.presencePrivate.presenceId.find(presenceId)!;
  ctx.db.presencePrivate.presenceId.update({ ...tab, inkPoints: 0 });
};

/** Keeps the tab's undo history for a rejoin. */
const dropPresence = (ctx: Ctx, presenceId: bigint) => {
  const row = ctx.db.presence.id.find(presenceId);
  ctx.db.presence.id.delete(presenceId);
  ctx.db.selection.presenceId.delete(presenceId);
  ctx.db.ink.presenceId.delete(presenceId);
  ctx.db.bubble.presenceId.delete(presenceId);
  ctx.db.spotlight.presenceId.delete(presenceId);
  if (!row) return;
  // Idle clocks run from when the board and name were last in use.
  touchBoard(ctx, row.boardId);
  const owner = ctx.db.presencePrivate.presenceId.find(presenceId);
  const player = owner && ctx.db.player.identity.find(owner.identity);
  if (player)
    ctx.db.player.identity.update({ ...player, lastSeen: ctx.timestamp });
};

export const leavePresence = (ctx: Ctx, presenceId: bigint) => {
  dropPresence(ctx, presenceId);
  ctx.db.presencePrivate.presenceId.delete(presenceId);
  forget(ctx, presenceId);
};

/** Starts the wait for the tab to rejoin. */
export const disconnectPresence = (ctx: Ctx, presenceId: bigint) => {
  dropPresence(ctx, presenceId);
  const row = ctx.db.presencePrivate.presenceId.find(presenceId);
  if (row)
    ctx.db.presencePrivate.presenceId.update({
      ...row,
      inkPoints: 0,
      lastActive: ctx.timestamp,
    });
};

const crowd = (ctx: Ctx, boardId: bigint) => {
  const uses = new Array<number>(PERSON_COLORS).fill(0);
  let count = 0;
  for (const p of ctx.db.presence.boardId.filter(boardId)) {
    uses[p.color] += 1;
    count += 1;
  }
  return { count, color: uses.indexOf(Math.min(...uses)) };
};

export const joinBoard = (
  ctx: Ctx,
  code: string,
  previousPresenceId: bigint | undefined
) => {
  const connectionId = ctx.connectionId;
  if (!connectionId) throw new SenderError('Join from a client connection');
  const player = ctx.db.player.identity.find(ctx.sender);
  if (!player) throw new SenderError('Choose a name first');
  const board = ctx.db.board.code.find(code);
  if (!board) throw new SenderError('No such board');

  // A reconnecting tab takes back its id and undo history.
  const previous =
    previousPresenceId === undefined
      ? undefined
      : ctx.db.presencePrivate.presenceId.find(previousPresenceId);
  const resumed =
    previous?.identity.isEqual(ctx.sender) && previous.boardId === board.id
      ? previous
      : undefined;
  const current = presenceOf(ctx);
  if (current && current.id !== resumed?.presenceId)
    leavePresence(ctx, current.id);
  if (resumed) dropPresence(ctx, resumed.presenceId);

  const { count, color } = crowd(ctx, board.id);
  if (count >= PEOPLE_PER_BOARD) throw new SenderError('Board is full');
  const presence = ctx.db.presence.insert({
    id: resumed?.presenceId ?? 0n,
    connectionId,
    boardId: board.id,
    name: player.name,
    color,
    canUndo: false,
    canRedo: false,
    following: undefined,
  });
  if (resumed) {
    ctx.db.presencePrivate.presenceId.update({
      ...resumed,
      inkPoints: 0,
      lastActive: ctx.timestamp,
    });
    syncFlags(ctx, presence.id);
  } else {
    ctx.db.presencePrivate.insert({
      presenceId: presence.id,
      boardId: board.id,
      identity: ctx.sender,
      lastActive: ctx.timestamp,
      lastChatAt: Timestamp.UNIX_EPOCH,
      lastReactionAt: Timestamp.UNIX_EPOCH,
      inkPoints: 0,
    });
  }
  ctx.db.player.identity.update({ ...player, lastSeen: ctx.timestamp });
  touchBoard(ctx, board.id);
};
