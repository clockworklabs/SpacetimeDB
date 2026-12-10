import { SenderError } from 'spacetimedb/server';
import { sweepBoards, sweepPlayers, sweepTabs } from '../board/sweep';
import spacetimedb, { sweepTimer } from '../schema';

export const sweep = spacetimedb.reducer(
  { onSchedule: sweepTimer },
  { timer: sweepTimer.rowType },
  ctx => {
    if (!ctx.senderAuth.isInternal) {
      throw new SenderError('Only the scheduler runs the sweep');
    }
    sweepTabs(ctx);
    sweepBoards(ctx);
    sweepPlayers(ctx);
  }
);
