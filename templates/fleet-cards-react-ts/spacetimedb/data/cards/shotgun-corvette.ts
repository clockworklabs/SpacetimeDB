import type { CardFile } from '../../src/staticData/cards';

export default {
  name: 'Shotgun Corvette',
  type: 'Ship',
  cost: 2,
  attack: 2,
  hull: 3,
  abilities: [
    {
      trigger: 'Play',
      action: 'Draw',
      amount: 1,
    },
  ],
} satisfies CardFile;
