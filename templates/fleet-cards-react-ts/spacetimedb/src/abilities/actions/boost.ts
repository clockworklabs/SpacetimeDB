import type { Action } from '../types';

export const boost: Action = {
  side: 'Friendly',
  shipsOnly: true,
  text: (amount, target) => `give ${target} +${amount}/+${amount}`,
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
};
