import { shipsOf } from '../../game/board';
import type { Target } from '../types';

export const randomEnemy: Target = {
  side: 'Enemy',
  text: 'a random enemy',
  pick: ({ ctx, gameId, seatIndex }) => {
    const ships = shipsOf(ctx, gameId, 1 - seatIndex);
    return ships.length > 0
      ? {
          ships: [ships[ctx.random.integerInRange(0, ships.length - 1)]!.id],
          motherships: [],
        }
      : { ships: [], motherships: [1 - seatIndex] };
  },
};
