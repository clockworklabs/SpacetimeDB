import { shipsOf } from '../../game/board';
import { damageMothership, damageShip } from '../../game/effects';
import type { ShipRow } from '../../schema';
import type { Action } from '../types';

export const damage: Action = {
  side: 'Enemy',
  text: (amount, target) =>
    `deal ${amount} damage${target ? ` to ${target}` : ''}`,
  run({ ctx, gameId, self, effects }, amount, { ships, motherships }) {
    const wrecks: ShipRow[] = [];
    for (const id of ships) {
      const target = ctx.db.ship.id.find(id);
      const wreck = target && damageShip(ctx, target, amount, self, effects);
      if (wreck) wrecks.push(wreck);
    }
    for (const side of motherships) {
      damageMothership(ctx, gameId, side, amount, self, effects);
    }
    return wrecks;
  },
  botTarget({ ctx, gameId, seatIndex }, amount) {
    const kill = shipsOf(ctx, gameId, 1 - seatIndex)
      .filter(row => row.hull <= amount)
      .sort((a, b) => b.attack - a.attack)[0];
    return { target: kill?.id };
  },
};
