import { rulesOf, seatOf } from '../game/board';
import { finishGame } from '../game/effects';
import { endTurn } from '../game/turns';
import type { Timer } from './types';

export const turnTimeout: Timer = (ctx, gameRow, turn) => {
  if (gameRow.phase.tag !== 'Playing' || gameRow.turn !== turn) return;
  const active = seatOf(ctx, gameRow.id, gameRow.active_seat);
  const missed = active.missed_turns + 1;
  ctx.db.seat.id.update({ ...active, missed_turns: missed });
  if (missed >= rulesOf(ctx).max_missed_turns) {
    finishGame(ctx, gameRow.id, 1 - active.seat_index);
  } else {
    endTurn(ctx, gameRow.id);
  }
};
