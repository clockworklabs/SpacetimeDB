import { SenderError } from 'spacetimedb/server';
import spacetimedb, { gameTimer } from '../schema';
import { TIMERS } from '../timers';

export const runTimer = spacetimedb.reducer(
  { onSchedule: gameTimer },
  { arg: gameTimer.rowType },
  (ctx, { arg }) => {
    if (!ctx.sender.isEqual(ctx.databaseIdentity)) {
      throw new SenderError('Timers can only be run by the scheduler');
    }
    const gameRow = ctx.db.game.id.find(arg.gameId);
    if (gameRow) TIMERS[arg.kind.tag](ctx, gameRow, arg.turn);
  }
);
