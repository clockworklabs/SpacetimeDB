import {
  ActionCode,
  CardCode,
  TargetCode,
  TriggerCode,
} from '../../spacetimedb/src/codes.ts';
import type { CardFile } from '../../spacetimedb/src/staticData/cards.ts';

export default {
  id: CardCode.ArmoredCruiser,
  name: 'Armored Cruiser',
  type: 'Ship',
  cost: 5,
  attack: 3,
  hull: 7,
  passives: ['Shield'],
  abilities: [
    {
      trigger: TriggerCode.TurnStart,
      action: ActionCode.Boost,
      target: TargetCode.Self,
      amount: 1,
    },
  ],
} satisfies CardFile;
