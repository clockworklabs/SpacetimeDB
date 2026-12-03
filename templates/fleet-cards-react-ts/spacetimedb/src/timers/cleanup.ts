import { deleteGame } from '../game/turns';
import type { Timer } from './types';

export const cleanup: Timer = (ctx, gameRow) => {
  if (gameRow.phase.tag === 'Finished') deleteGame(ctx, gameRow.id);
};
