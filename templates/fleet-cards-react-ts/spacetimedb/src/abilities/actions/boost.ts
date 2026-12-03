import { shipsOf } from '../../game/board';
import type { Action } from '../types';

export const boost: Action = {
  side: 'Friendly',
  shipsOnly: true,
  text: (amount, target) => `give ${target ?? 'a ship'} +${amount}/+${amount}`,
  run({ ctx, self, effects }, amount, { ships }) {
    for (const id of ships) {
      const target = ctx.db.ship.id.find(id);
      if (!target) continue;
      ctx.db.ship.id.update({
        ...target,
        attack: Math.min(255, target.attack + amount),
        hull: Math.min(255, target.hull + amount),
        maxHull: Math.min(255, target.maxHull + amount),
      });
      effects.push({
        kind: { tag: 'Boost' },
        seatIndex: target.seatIndex,
        shipId: id,
        amount,
        sourceShipId: self,
      });
    }
    return [];
  },
  botTarget({ ctx, gameId, seatIndex }) {
    const best = shipsOf(ctx, gameId, seatIndex).sort(
      (a, b) => b.attack - a.attack
    )[0];
    return best ? { target: best.id } : null;
  },
};
