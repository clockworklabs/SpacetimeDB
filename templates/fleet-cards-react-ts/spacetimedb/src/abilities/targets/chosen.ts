import type { Target } from '../types';

export const chosen: Target = {
  chosen: true,
  pick: ({ seatIndex, chosen }, side) =>
    chosen !== undefined
      ? { ships: [chosen], motherships: [] }
      : {
          ships: [],
          motherships: [side === 'Enemy' ? 1 - seatIndex : seatIndex],
        },
};
