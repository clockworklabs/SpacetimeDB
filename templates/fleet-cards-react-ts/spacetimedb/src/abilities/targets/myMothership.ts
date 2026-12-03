import type { Target } from '../types';

export const myMothership: Target = {
  side: 'Friendly',
  text: 'your mothership',
  pick: ({ seatIndex }) => ({ ships: [], motherships: [seatIndex] }),
};
