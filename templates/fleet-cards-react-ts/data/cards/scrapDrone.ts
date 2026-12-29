import {
  ActionCode,
  CardCode,
  TargetCode,
  TriggerCode,
} from '../../spacetimedb/src/codes.ts';
import type { CardFile } from '../../spacetimedb/src/staticData/cards.ts';

export default {
  id: CardCode.ScrapDrone,
  name: 'Scrap Drone',
  type: 'Ship',
  cost: 1,
  attack: 1,
  hull: 2,
  abilities: [
    {
      trigger: TriggerCode.Destroyed,
      action: ActionCode.Repair,
      target: TargetCode.MyMothership,
      amount: 2,
    },
  ],
} satisfies CardFile;
