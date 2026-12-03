import { rulesOf, seatOf, shipsOf } from '../../game/board';
import { repairMothership, repairShip } from '../../game/effects';
import type { Action } from '../types';

export const repair: Action = {
  side: 'Friendly',
  sentence: (amount, whom) =>
    `restore ${amount} hull${whom ? ` to ${whom}` : ''}`,
  run({ ctx, gameId, self, effects }, amount, { ships, motherships }) {
    for (const id of ships) {
      const target = ctx.db.ship.id.find(id);
      if (target) repairShip(ctx, target, amount, self, effects);
    }
    for (const side of motherships) {
      repairMothership(ctx, gameId, side, amount, self, effects);
    }
    return [];
  },
  botTarget({ ctx, gameId, seatIndex }, amount) {
    const me = seatOf(ctx, gameId, seatIndex);
    if (me.hull <= rulesOf(ctx).mothership_hull - amount) return {};
    const hurt = shipsOf(ctx, gameId, seatIndex).find(
      row => row.max_hull - row.hull >= amount
    );
    return hurt ? { target: hurt.id } : null;
  },
};
