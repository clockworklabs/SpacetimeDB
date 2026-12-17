import {
  ActionCode,
  CardCode,
  TargetCode,
  TriggerCode,
} from '../../spacetimedb/src/codes.ts';
import type { CardFile } from '../../spacetimedb/src/staticData/cards.ts';

export default {
  id: CardCode.Bomber,
  name: 'Bomber',
  type: 'Ship',
  cost: 6,
  attack: 6,
  hull: 5,
  abilities: [
    {
      trigger: TriggerCode.Play,
      action: ActionCode.Damage,
      target: TargetCode.EnemyShips,
      amount: 1,
    },
  ],
} satisfies CardFile;
