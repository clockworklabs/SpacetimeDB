import { finished, seatOf } from '../../game/board';
import { drawCard } from '../../game/effects';
import type { Action } from '../types';

export const draw: Action = {
  sentence: amount => (amount === 1 ? 'draw a card' : `draw ${amount} cards`),
  run({ ctx, gameId, seatIndex, effects }, amount) {
    for (let i = 0; i < amount && !finished(ctx, gameId); i++) {
      drawCard(ctx, seatOf(ctx, gameId, seatIndex), effects);
    }
    return [];
  },
};
