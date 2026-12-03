import { shipsOf } from '../../game/board';
import type { Target } from '../types';

export const friendlyShips: Target = {
  whom: 'your ships',
  ships: true,
  sweep: true,
  pick: ({ ctx, gameId, seatIndex }) => ({
    ships: shipsOf(ctx, gameId, seatIndex).map(row => row.id),
    motherships: [],
  }),
};
