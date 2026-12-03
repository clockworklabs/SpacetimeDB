import { runAbilities } from '../abilities';
import { TriggerCode } from '../codes';
import type { Ctx, Effect } from '../schema';
import { schedule, secondsFromNow } from '../timers/schedule';
import { definitionOf, gameOver, rulesOf, seatOf, shipsOf } from './board';
import { drawCard } from './effects';

function fleetAbilities(
  ctx: Ctx,
  gameId: bigint,
  seatIndex: number,
  when: TriggerCode,
  effects: Effect[]
) {
  for (const { id } of shipsOf(ctx, gameId, seatIndex)) {
    const row = ctx.db.ship.id.find(id);
    if (!row || gameOver(ctx, gameId)) continue;
    runAbilities(
      { ctx, gameId, seatIndex, self: row.id, effects },
      definitionOf(ctx, row.definitionId),
      when
    );
  }
}

export function startTurn(
  ctx: Ctx,
  gameId: bigint,
  seatIndex: number,
  turn: number,
  effects: Effect[]
) {
  const rules = rulesOf(ctx);
  const active = seatOf(ctx, gameId, seatIndex);
  const maxEnergy = Math.min(active.maxEnergy + 1, rules.maxEnergy);
  drawCard(
    ctx,
    ctx.db.seat.id.update({
      ...active,
      maxEnergy,
      energy: maxEnergy,
    }),
    effects
  );
  const gameRow = ctx.db.game.id.find(gameId)!;
  if (gameRow.phase.tag === 'Finished') return;
  for (const row of shipsOf(ctx, gameId, seatIndex)) {
    ctx.db.ship.id.update({ ...row, ready: true });
  }
  ctx.db.game.id.update({
    ...gameRow,
    phase: { tag: 'Playing' },
    activeSeat: seatIndex,
    turn,
    deadline: secondsFromNow(ctx, rules.turnSeconds),
  });
  fleetAbilities(ctx, gameId, seatIndex, TriggerCode.TurnStart, effects);
  if (gameOver(ctx, gameId)) return;
  schedule(ctx, gameId, turn, 'TurnTimeout', rules.turnSeconds);
  if (active.isBot) {
    schedule(ctx, gameId, turn, 'BotTurn', rules.botThinkSeconds);
  }
}

export function endTurn(ctx: Ctx, gameId: bigint) {
  const { activeSeat, turn } = ctx.db.game.id.find(gameId)!;
  const effects: Effect[] = [];
  fleetAbilities(ctx, gameId, activeSeat, TriggerCode.TurnEnd, effects);
  if (!gameOver(ctx, gameId)) {
    startTurn(ctx, gameId, 1 - activeSeat, turn + 1, effects);
  }
  ctx.db.move.insert({
    gameId,
    seatIndex: activeSeat,
    kind: { tag: 'TurnEnd' },
    effects,
  });
}
