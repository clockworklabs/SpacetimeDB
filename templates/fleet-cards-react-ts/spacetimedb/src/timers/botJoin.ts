import { addSeat, startGame } from '../game/games';
import type { Timer } from './types';

export const botJoin: Timer = (ctx, gameRow) => {
  if (gameRow.phase.tag !== 'Waiting') return;
  addSeat(ctx, gameRow.id, 1, ctx.databaseIdentity, 'Fleet AI', true);
  startGame(ctx, gameRow);
};
