import { actionOf, targetOf } from '../abilities';
import type { CardDefinition, Ctx, Game, Seat } from '../schema';
import { definitionOf, rulesOf, schedule, seatOf, shipsOf } from './board';
import { castSpell, playCard, resolveAttack } from './moves';
import { endTurn } from './turns';

function botSlot(ctx: Ctx, gameId: bigint, seatIndex: number) {
  const { slots } = rulesOf(ctx);
  const taken = shipsOf(ctx, gameId, seatIndex).map(ship => ship.slot);
  const middle = (slots - 1) / 2;
  return Array.from({ length: slots }, (_, slot) => slot)
    .filter(slot => !taken.includes(slot))
    .sort((a, b) => Math.abs(a - middle) - Math.abs(b - middle))[0]!;
}

// null: keep the spell.
function botAim(ctx: Ctx, me: Seat, def: CardDefinition) {
  const use = {
    ctx,
    gameId: me.game_id,
    seatIndex: me.seat_index,
    effects: [],
  };
  const aimed = def.abilities.find(ability => targetOf(ability)?.chosen);
  if (aimed) return actionOf(aimed).botTarget?.(use, aimed.amount) ?? {};
  // Wait until the spell hits two ships or a mothership.
  const weak = def.abilities
    .filter(ability => actionOf(ability).side === 'Enemy')
    .map(ability => targetOf(ability)!.pick(use, 'Enemy'))
    .some(picked => picked.motherships.length === 0 && picked.ships.length < 2);
  return weak ? null : {};
}

export function playBotMove(ctx: Ctx, gameRow: Game) {
  const seatIndex = gameRow.active_seat;
  // Otherwise a long bot turn cut short by the timer counts as missed.
  const me = ctx.db.seat.id.update({
    ...seatOf(ctx, gameRow.id, seatIndex),
    missed_turns: 0,
  });
  const nextMove = () =>
    schedule(
      ctx,
      gameRow.id,
      gameRow.turn,
      'BotTurn',
      rulesOf(ctx).bot_move_seconds
    );

  const hand = [...ctx.db.card.game_id.filter(gameRow.id)]
    .filter(row => row.seat_index === seatIndex && row.in_hand)
    .map(row => ({ row, def: definitionOf(ctx, row.definition_id) }))
    .sort((a, b) => b.def.cost - a.def.cost);
  for (const { row, def } of hand) {
    if (def.cost > me.energy) continue;
    if (def.type.tag === 'Ship') {
      if (shipsOf(ctx, gameRow.id, seatIndex).length >= rulesOf(ctx).slots) {
        continue;
      }
      playCard(ctx, me, row.id, botSlot(ctx, gameRow.id, seatIndex));
    } else {
      const aim = botAim(ctx, me, def);
      if (!aim) continue;
      castSpell(ctx, me, row.id, aim.target);
    }
    nextMove();
    return;
  }

  const attacker = shipsOf(ctx, gameRow.id, seatIndex).find(row => row.ready);
  if (attacker) {
    const shield = shipsOf(ctx, gameRow.id, 1 - seatIndex).find(
      row => row.shield
    );
    resolveAttack(ctx, me, attacker.id, shield?.id);
    nextMove();
    return;
  }
  endTurn(ctx, gameRow.id);
}
