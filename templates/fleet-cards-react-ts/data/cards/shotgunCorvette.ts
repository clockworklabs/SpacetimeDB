import {
  ActionCode,
  CardCode,
  TriggerCode,
} from '../../spacetimedb/src/codes.ts';
import type { CardFile } from '../../spacetimedb/src/staticData/cards.ts';

export default {
  id: CardCode.ShotgunCorvette,
  name: 'Shotgun Corvette',
  type: 'Ship',
  cost: 2,
  attack: 2,
  hull: 3,
  abilities: [
    {
      trigger: TriggerCode.Play,
      action: ActionCode.Draw,
      amount: 1,
    },
  ],
} satisfies CardFile;
