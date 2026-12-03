import type { Target } from '../types';

export const myMothership: Target = {
  whom: 'your mothership',
  pick: ({ seatIndex }) => ({ ships: [], motherships: [seatIndex] }),
};
