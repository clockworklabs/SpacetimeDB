import {
  ActionCode,
  CardCode,
  TargetCode,
  TriggerCode,
} from '../../spacetimedb/src/codes.ts';
import type { CardFile } from '../../spacetimedb/src/staticData/cards.ts';

export default {
  id: CardCode.RepairDrones,
  name: 'Repair Drones',
  type: 'Spell',
  cost: 1,
  abilities: [
    {
      trigger: TriggerCode.Play,
      action: ActionCode.Repair,
      target: TargetCode.Chosen,
      amount: 4,
    },
  ],
} satisfies CardFile;
