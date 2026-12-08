import type { Ctx } from '../schema';

/** Deletes a board nobody is on, with everything on it. */
export const deleteBoard = (ctx: Ctx, boardId: bigint) => {
  ctx.db.item.boardId.delete(boardId);
  ctx.db.strokePoints.boardId.delete(boardId);
  ctx.db.link.boardId.delete(boardId);
  ctx.db.selection.boardId.delete(boardId);
  ctx.db.ink.boardId.delete(boardId);
  ctx.db.bubble.boardId.delete(boardId);
  ctx.db.spotlight.boardId.delete(boardId);
  ctx.db.boardUsage.boardId.delete(boardId);
  ctx.db.board.id.delete(boardId);
};
