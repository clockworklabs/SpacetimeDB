import type { CardFile } from '../../src/staticData/cards';

export default {
  name: 'Shield Tender',
  type: 'Ship',
  cost: 2,
  attack: 1,
  hull: 4,
  passives: ['Shield'],
  abilities: [
    {
      trigger: 'TurnEnd',
      action: 'Repair',
      target: 'FriendlyShips',
      amount: 1,
    },
  ],
} satisfies CardFile;
