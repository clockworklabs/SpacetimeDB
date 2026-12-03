import type { CardFile } from '../../src/staticData/cards';

export default {
  name: 'Missile Strike',
  type: 'Spell',
  cost: 2,
  abilities: [
    {
      trigger: 'Play',
      action: 'Damage',
      target: 'Chosen',
      amount: 3,
    },
  ],
} satisfies CardFile;
