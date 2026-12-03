import type { CardFile } from '../../src/staticData/cards';

export default {
  name: 'Sniper',
  type: 'Ship',
  cost: 4,
  attack: 5,
  hull: 2,
  abilities: [
    {
      trigger: 'Play',
      action: 'Boost',
      target: 'FriendlyShips',
      amount: 1,
    },
  ],
} satisfies CardFile;
