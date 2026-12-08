import { Range, SenderError } from 'spacetimedb/server';
import { ago } from '../board/access';
import { deleteBoard } from '../board/boards';
import { leavePresence } from '../board/presence';
import { BOARD_IDLE_TIME, BOARDS_PER_SWEEP, IDLE_TIME } from '../limits';
import spacetimedb, { sweepTimer } from '../schema';

/**
 * Frees selections of idle tabs, forgets tabs that didn't rejoin, and deletes
 * boards nobody uses.
 */
export const sweep = spacetimedb.reducer(
  { onSchedule: sweepTimer },
  { timer: sweepTimer.rowType },
  ctx => {
    if (!ctx.senderAuth.isInternal) {
      throw new SenderError('Only the scheduler runs the sweep');
    }
    const idle = new Range(
      { tag: 'unbounded' },
      { tag: 'excluded', value: ago(ctx, IDLE_TIME) }
    );
    for (const tab of [...ctx.db.presencePrivate.lastActive.filter(idle)]) {
      if (ctx.db.presence.id.find(tab.presenceId))
        ctx.db.selection.presenceId.delete(tab.presenceId);
      else leavePresence(ctx, tab.presenceId);
    }

    const stale = new Range(
      { tag: 'unbounded' },
      { tag: 'excluded', value: ago(ctx, BOARD_IDLE_TIME) }
    );
    const unused: bigint[] = [];
    for (const usage of ctx.db.boardUsage.lastActive.filter(stale)) {
      if (unused.length >= BOARDS_PER_SWEEP) break;
      if (ctx.db.presence.boardId.filter(usage.boardId).next().done) {
        unused.push(usage.boardId);
      }
    }
    unused.forEach(boardId => deleteBoard(ctx, boardId));
  }
);
