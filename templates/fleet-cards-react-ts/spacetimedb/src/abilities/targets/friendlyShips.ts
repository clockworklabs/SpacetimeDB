import { shipsOf } from '../../game/board';
import type { Target } from '../types';

export const friendlyShips: Target = {
  text: 'your ships',
  shipsOnly: true,
  pick: ({ ctx, gameId, seatIndex }) => ({
    ships: shipsOf(ctx, gameId, seatIndex).map(row => row.id),
    motherships: [],
  }),
};
