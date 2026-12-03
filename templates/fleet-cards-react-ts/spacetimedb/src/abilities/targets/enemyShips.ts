import { shipsOf } from '../../game/board';
import type { Target } from '../types';

export const enemyShips: Target = {
  side: 'Enemy',
  text: 'every enemy ship',
  shipsOnly: true,
  pick: ({ ctx, gameId, seatIndex }) => ({
    ships: shipsOf(ctx, gameId, 1 - seatIndex).map(row => row.id),
    motherships: [],
  }),
};
