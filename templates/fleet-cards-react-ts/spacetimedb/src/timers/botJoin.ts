import { addSeat, startGame } from '../game/turns';
import type { Timer } from './types';

export const botJoin: Timer = (ctx, gameRow) => {
  if (gameRow.phase.tag !== 'Waiting') return;
  addSeat(ctx, gameRow.id, 1, ctx.identity, 'Fleet AI', true);
  startGame(ctx, gameRow);
};
