import type { CardFile } from '../../src/staticData/cards';

export default {
  name: 'Scrap Drone',
  type: 'Ship',
  cost: 1,
  attack: 1,
  hull: 2,
  abilities: [
    {
      trigger: 'Destroyed',
      action: 'Repair',
      target: 'MyMothership',
      amount: 2,
    },
  ],
} satisfies CardFile;
