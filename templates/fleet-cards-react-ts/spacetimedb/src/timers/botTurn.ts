import { playBotMove } from '../game/bot';
import type { Timer } from './types';

export const botTurn: Timer = (ctx, gameRow, turn) => {
  if (gameRow.phase.tag !== 'Playing' || gameRow.turn !== turn) return;
  playBotMove(ctx, gameRow);
};
