import type { Target } from '../types';

export const self: Target = {
  whom: 'this ship',
  self: true,
  ships: true,
  pick: ({ self }) => ({
    ships: self !== undefined ? [self] : [],
    motherships: [],
  }),
};
