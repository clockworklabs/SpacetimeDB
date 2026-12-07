import { ActionCode, TargetCode, TriggerCode } from '../codes';
import { definitionOf, gameOver } from '../game/board';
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
import type { AbilityUse, Action, Target } from './types';

export const ACTIONS: Record<ActionCode, Action> = {
  [ActionCode.Damage]: damage,
  [ActionCode.Repair]: repair,
  [ActionCode.Boost]: boost,
  [ActionCode.Draw]: draw,
};

export const TARGETS: Record<TargetCode, Target> = {
  [TargetCode.Chosen]: chosen,
  [TargetCode.EnemyShips]: enemyShips,
  [TargetCode.FriendlyShips]: friendlyShips,
  [TargetCode.RandomEnemy]: randomEnemy,
  [TargetCode.MyMothership]: myMothership,
  [TargetCode.Self]: self,
};

export const TRIGGER_TEXT: Record<TriggerCode, string> = {
  [TriggerCode.Play]: 'Played',
  [TriggerCode.Destroyed]: 'Destroyed',
  [TriggerCode.TurnStart]: 'Turn start',
  [TriggerCode.TurnEnd]: 'Turn end',
};

export const actionOf = (ability: Ability) =>
  ACTIONS[ability.action as ActionCode];
export const targetOf = (ability: Ability): Target | undefined =>
  ability.target === undefined
    ? undefined
    : TARGETS[ability.target as TargetCode];

export function runAbilities(
  use: AbilityUse,
  def: CardDefinition,
  when: TriggerCode
) {
  for (const ability of def.abilities) {
    if (ability.trigger !== when || gameOver(use.ctx, use.gameId)) continue;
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
      gameId: wreck.gameId,
      seatIndex: wreck.seatIndex,
      self: wreck.id,
      effects,
    },
    definitionOf(ctx, wreck.definitionId),
    TriggerCode.Destroyed
  );
}
