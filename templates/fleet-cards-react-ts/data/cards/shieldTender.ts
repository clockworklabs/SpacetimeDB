import {
  ActionCode,
  CardCode,
  TargetCode,
  TriggerCode,
} from '../../spacetimedb/src/codes.ts';
import type { CardFile } from '../../spacetimedb/src/staticData/cards.ts';

export default {
  id: CardCode.ShieldTender,
  name: 'Shield Tender',
  type: 'Ship',
  cost: 2,
  attack: 1,
  hull: 4,
  passives: ['Shield'],
  abilities: [
    {
      trigger: TriggerCode.TurnEnd,
      action: ActionCode.Repair,
      target: TargetCode.FriendlyShips,
      amount: 1,
    },
  ],
} satisfies CardFile;
