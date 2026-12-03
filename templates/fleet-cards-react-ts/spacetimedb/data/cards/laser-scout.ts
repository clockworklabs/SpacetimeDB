import type { CardFile } from '../../src/staticData/cards';

export default {
  name: 'Laser Scout',
  type: 'Ship',
  cost: 1,
  attack: 2,
  hull: 1,
  passives: ['Charge'],
} satisfies CardFile;
