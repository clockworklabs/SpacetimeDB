import type { CardFile } from '../../src/staticData/cards';

export default {
  name: 'Repair Drones',
  type: 'Spell',
  cost: 1,
  abilities: [
    {
      trigger: 'Play',
      action: 'Repair',
      target: 'Chosen',
      amount: 4,
    },
  ],
} satisfies CardFile;
