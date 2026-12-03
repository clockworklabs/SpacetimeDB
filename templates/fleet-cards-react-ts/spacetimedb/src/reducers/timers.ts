import { SenderError } from 'spacetimedb/server';
import spacetimedb, { gameTimer } from '../schema';
import { TIMERS } from '../timers';

export const run_timer = spacetimedb.reducer(
  { onSchedule: gameTimer },
  { arg: gameTimer.rowType },
  (ctx, { arg }) => {
    if (!ctx.sender.isEqual(ctx.identity)) {
      throw new SenderError('Timers can only be run by the scheduler');
    }
    const gameRow = ctx.db.game.id.find(arg.game_id);
    if (gameRow) TIMERS[arg.kind.tag](ctx, gameRow, arg.turn);
  }
);
