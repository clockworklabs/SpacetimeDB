import {
  ActionCode,
  CardCode,
  TargetCode,
  TriggerCode,
} from '../../spacetimedb/src/codes.ts';
import type { CardFile } from '../../spacetimedb/src/staticData/cards.ts';

export default {
  id: CardCode.FlakBurst,
  name: 'Flak Burst',
  type: 'Spell',
  cost: 4,
  abilities: [
    {
      trigger: TriggerCode.Play,
      action: ActionCode.Damage,
      target: TargetCode.EnemyShips,
      amount: 2,
    },
  ],
} satisfies CardFile;
