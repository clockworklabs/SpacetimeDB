import type { CardFile } from '../../src/staticData/cards';

export default {
  name: 'Missile Frigate',
  type: 'Ship',
  cost: 3,
  attack: 3,
  hull: 3,
  abilities: [
    {
      trigger: 'Play',
      action: 'Damage',
      target: 'RandomEnemy',
      amount: 2,
    },
  ],
} satisfies CardFile;
