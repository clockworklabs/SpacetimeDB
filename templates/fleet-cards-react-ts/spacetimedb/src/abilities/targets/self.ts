import type { Target } from '../types';

export const self: Target = {
  text: 'this ship',
  self: true,
  shipsOnly: true,
  pick: ({ self }) => ({
    ships: self !== undefined ? [self] : [],
    motherships: [],
  }),
};
