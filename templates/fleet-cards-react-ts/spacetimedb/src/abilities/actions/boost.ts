import { shipsOf } from '../../game/board';
import type { Action } from '../types';

export const boost: Action = {
  side: 'Friendly',
  shipsOnly: true,
  sentence: (amount, whom) => `give ${whom ?? 'a ship'} +${amount}/+${amount}`,
  run({ ctx, self, effects }, amount, { ships }) {
    for (const id of ships) {
      const target = ctx.db.ship.id.find(id);
      if (!target) continue;
      ctx.db.ship.id.update({
        ...target,
        attack: Math.min(255, target.attack + amount),
        hull: Math.min(255, target.hull + amount),
        max_hull: Math.min(255, target.max_hull + amount),
      });
      effects.push({
        kind: { tag: 'Boost' },
        seat_index: target.seat_index,
        ship_id: id,
        amount,
        source_ship_id: self,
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
