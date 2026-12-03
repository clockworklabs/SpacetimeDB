import type { CardFile } from '../../src/staticData/cards';

export default {
  name: 'Armored Cruiser',
  type: 'Ship',
  cost: 5,
  attack: 3,
  hull: 7,
  passives: ['Shield'],
  abilities: [
    {
      trigger: 'TurnStart',
      action: 'Boost',
      target: 'Self',
      amount: 1,
    },
  ],
} satisfies CardFile;
