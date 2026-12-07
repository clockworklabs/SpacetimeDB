import { TargetCode } from '../codes';
import { shipsOf } from '../game/board';
import type { Target } from './types';

export const TARGETS: Record<TargetCode, Target> = {
  [TargetCode.Chosen]: {
    chosen: true,
    pick: ({ seatIndex, chosen }, side) =>
      chosen !== undefined
        ? { ships: [chosen], motherships: [] }
        : {
            ships: [],
            motherships: [side === 'Enemy' ? 1 - seatIndex : seatIndex],
          },
  },
  [TargetCode.EnemyShips]: {
    side: 'Enemy',
    text: 'every enemy ship',
    shipsOnly: true,
    pick: ({ ctx, gameId, seatIndex }) => ({
      ships: shipsOf(ctx, gameId, 1 - seatIndex).map(row => row.id),
      motherships: [],
    }),
  },
  [TargetCode.FriendlyShips]: {
    side: 'Friendly',
    text: 'your ships',
    shipsOnly: true,
    pick: ({ ctx, gameId, seatIndex }) => ({
      ships: shipsOf(ctx, gameId, seatIndex).map(row => row.id),
      motherships: [],
    }),
  },
  [TargetCode.RandomEnemy]: {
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
  },
  [TargetCode.MyMothership]: {
    side: 'Friendly',
    text: 'your mothership',
    pick: ({ seatIndex }) => ({ ships: [], motherships: [seatIndex] }),
  },
  [TargetCode.Self]: {
    side: 'Friendly',
    text: 'this ship',
    self: true,
    shipsOnly: true,
    pick: ({ self }) => ({
      ships: self !== undefined ? [self] : [],
      motherships: [],
    }),
  },
};
