import {
  ActionCode,
  CardCode,
  TargetCode,
  TriggerCode,
} from '../../spacetimedb/src/codes.ts';
import type { CardFile } from '../../spacetimedb/src/staticData/cards.ts';

export default {
  id: CardCode.Sniper,
  name: 'Sniper',
  type: 'Ship',
  cost: 4,
  attack: 5,
  hull: 2,
  abilities: [
    {
      trigger: TriggerCode.Play,
      action: ActionCode.Boost,
      target: TargetCode.FriendlyShips,
      amount: 1,
    },
  ],
} satisfies CardFile;
