import type { CardFile } from '../../src/staticData/cards';

export default {
  name: 'Flak Burst',
  type: 'Spell',
  cost: 4,
  abilities: [
    {
      trigger: 'Play',
      action: 'Damage',
      target: 'EnemyShips',
      amount: 2,
    },
  ],
} satisfies CardFile;
