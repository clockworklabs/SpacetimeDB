import type { Target } from '../types';

export const myMothership: Target = {
  text: 'your mothership',
  pick: ({ seatIndex }) => ({ ships: [], motherships: [seatIndex] }),
};
