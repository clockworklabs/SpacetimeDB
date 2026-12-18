import { CardCode } from '../../spacetimedb/src/codes.ts';
import type { CardFile } from '../../spacetimedb/src/staticData/cards.ts';

export default {
  id: CardCode.LaserScout,
  name: 'Laser Scout',
  type: 'Ship',
  cost: 1,
  attack: 2,
  hull: 1,
  passives: ['Charge'],
} satisfies CardFile;
