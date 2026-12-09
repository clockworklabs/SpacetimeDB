import { Timestamp } from 'spacetimedb';
import { BOARD_IDLE_TIME, EMPTY_BOARD_TIME } from '../limits';
import type { Ctx } from '../schema';

/** When the sweep deletes a board nobody is on. Empty boards go sooner. */
export const expiryOf = (ctx: Ctx, usage: { items: number }) =>
  new Timestamp(
    ctx.timestamp.microsSinceUnixEpoch +
      (usage.items ? BOARD_IDLE_TIME : EMPTY_BOARD_TIME)
  );

/** Restarts the board's idle clock. */
export const touchBoard = (ctx: Ctx, boardId: bigint) => {
  const usage = ctx.db.boardUsage.boardId.find(boardId);
  if (usage) {
    ctx.db.boardUsage.boardId.update({
      ...usage,
      expiresAt: expiryOf(ctx, usage),
    });
  }
};

/** Deletes a board nobody is on, with everything on it. */
export const deleteBoard = (ctx: Ctx, boardId: bigint) => {
  ctx.db.item.boardId.delete(boardId);
  ctx.db.strokePoints.boardId.delete(boardId);
  ctx.db.image.boardId.delete(boardId);
  ctx.db.link.boardId.delete(boardId);
  ctx.db.selection.boardId.delete(boardId);
  ctx.db.ink.boardId.delete(boardId);
  ctx.db.bubble.boardId.delete(boardId);
  ctx.db.spotlight.boardId.delete(boardId);
  ctx.db.timer.boardId.delete(boardId);
  ctx.db.timerAlarm.boardId.delete(boardId);
  ctx.db.voteRound.boardId.delete(boardId);
  ctx.db.vote.boardId.delete(boardId);
  ctx.db.voteResult.boardId.delete(boardId);
  ctx.db.boardUsage.boardId.delete(boardId);
  ctx.db.board.id.delete(boardId);
};
