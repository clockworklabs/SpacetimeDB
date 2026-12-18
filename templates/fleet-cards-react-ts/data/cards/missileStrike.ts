import {
  ActionCode,
  CardCode,
  TargetCode,
  TriggerCode,
} from '../../spacetimedb/src/codes.ts';
import type { CardFile } from '../../spacetimedb/src/staticData/cards.ts';

export default {
  id: CardCode.MissileStrike,
  name: 'Missile Strike',
  type: 'Spell',
  cost: 2,
  abilities: [
    {
      trigger: TriggerCode.Play,
      action: ActionCode.Damage,
      target: TargetCode.Chosen,
      amount: 3,
    },
  ],
} satisfies CardFile;
