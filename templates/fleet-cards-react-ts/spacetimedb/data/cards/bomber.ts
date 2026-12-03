import type { CardFile } from '../../src/staticData/cards';

export default {
  name: 'Bomber',
  type: 'Ship',
  cost: 6,
  attack: 6,
  hull: 5,
  abilities: [
    {
      trigger: 'Play',
      action: 'Damage',
      target: 'EnemyShips',
      amount: 1,
    },
  ],
} satisfies CardFile;
