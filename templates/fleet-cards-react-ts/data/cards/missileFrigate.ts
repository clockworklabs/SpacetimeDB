import {
  ActionCode,
  CardCode,
  TargetCode,
  TriggerCode,
} from '../../spacetimedb/src/codes.ts';
import type { CardFile } from '../../spacetimedb/src/staticData/cards.ts';

export default {
  id: CardCode.MissileFrigate,
  name: 'Missile Frigate',
  type: 'Ship',
  cost: 3,
  attack: 3,
  hull: 3,
  abilities: [
    {
      trigger: TriggerCode.Play,
      action: ActionCode.Damage,
      target: TargetCode.RandomEnemy,
      amount: 2,
    },
  ],
} satisfies CardFile;
