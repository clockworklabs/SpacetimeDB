import { definitionOf, finished } from '../game/board';
import type { Ability, CardDefinition, Ctx, Effect, ShipRow } from '../schema';
import { boost } from './actions/boost';
import { damage } from './actions/damage';
import { draw } from './actions/draw';
import { repair } from './actions/repair';
import { chosen } from './targets/chosen';
import { enemyShips } from './targets/enemyShips';
import { friendlyShips } from './targets/friendlyShips';
import { myMothership } from './targets/myMothership';
import { randomEnemy } from './targets/randomEnemy';
import { self } from './targets/self';
import type { Action, Target, Use } from './types';

export const ACTIONS = {
  Damage: damage,
  Repair: repair,
  Boost: boost,
  Draw: draw,
} satisfies Record<string, Action>;
export type ActionKind = keyof typeof ACTIONS;

export const TARGETS = {
  Chosen: chosen,
  EnemyShips: enemyShips,
  FriendlyShips: friendlyShips,
  RandomEnemy: randomEnemy,
  MyMothership: myMothership,
  Self: self,
} satisfies Record<string, Target>;
export type TargetKind = keyof typeof TARGETS;

export const TRIGGERS = {
  Play: 'Played',
  Destroyed: 'Destroyed',
  TurnStart: 'Turn start',
  TurnEnd: 'Turn end',
};
export type Trigger = keyof typeof TRIGGERS;

export const actionOf = (ability: Ability): Action =>
  ACTIONS[ability.action as ActionKind];
export const targetOf = (ability: Ability): Target | undefined =>
  ability.target === undefined
    ? undefined
    : TARGETS[ability.target as TargetKind];

export function runAbilities(use: Use, def: CardDefinition, when: Trigger) {
  for (const ability of def.abilities) {
    if (ability.trigger !== when || finished(use.ctx, use.gameId)) continue;
    const action = actionOf(ability);
    const picked = targetOf(ability)?.pick(use, action.side!) ?? {
      ships: [],
      motherships: [],
    };
    for (const wreck of action.run(use, ability.amount, picked)) {
      runDestroyed(use.ctx, wreck, use.effects);
    }
  }
}

export function runDestroyed(ctx: Ctx, wreck: ShipRow, effects: Effect[]) {
  runAbilities(
    {
      ctx,
      gameId: wreck.game_id,
      seatIndex: wreck.seat_index,
      self: wreck.id,
      effects,
    },
    definitionOf(ctx, wreck.definition_id),
    'Destroyed'
  );
}
