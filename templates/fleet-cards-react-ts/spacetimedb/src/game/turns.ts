import type { Identity } from 'spacetimedb';
import { runAbilities } from '../abilities';
import { TriggerCode } from '../codes';
import type { Ctx, Effect, Game } from '../schema';
import {
  definitionOf,
  finished,
  rulesOf,
  schedule,
  seatOf,
  seatsOf,
  secondsFromNow,
  shipsOf,
} from './board';
import { drawCard } from './effects';

export function addSeat(
  ctx: Ctx,
  gameId: bigint,
  seatIndex: number,
  identity: Identity,
  name: string,
  isBot: boolean
) {
  const rules = rulesOf(ctx);
  const deck = ctx.db.deckDefinition.id.find(rules.deck)!.cards;
  let deckCount = 0;
  for (const { cardId, copies } of deck) {
    for (let copy = 0; copy < copies; copy++) {
      ctx.db.card.insert({
        id: 0n,
        gameId: gameId,
        owner: identity,
        seatIndex: seatIndex,
        definitionId: cardId,
        holo: ctx.random.integerInRange(1, rules.holoOneIn) === 1,
        inHand: false,
      });
      deckCount++;
    }
  }
  ctx.db.seat.insert({
    id: 0n,
    gameId: gameId,
    seatIndex: seatIndex,
    identity,
    name,
    isBot: isBot,
    hull: rules.mothershipHull,
    energy: 0,
    maxEnergy: 0,
    handCount: 0,
    deckCount: deckCount,
    fatigue: 0,
    missedTurns: 0,
  });
}

export function startGame(ctx: Ctx, gameRow: Game) {
  for (let i = 0; i < rulesOf(ctx).startingHand; i++) {
    for (const seatRow of seatsOf(ctx, gameRow.id)) drawCard(ctx, seatRow, []);
  }
  startTurn(ctx, gameRow.id, ctx.random.integerInRange(0, 1), 1, []);
}

function fleetAbilities(
  ctx: Ctx,
  gameId: bigint,
  seatIndex: number,
  when: TriggerCode,
  effects: Effect[]
) {
  for (const { id } of shipsOf(ctx, gameId, seatIndex)) {
    const row = ctx.db.ship.id.find(id);
    if (!row || finished(ctx, gameId)) continue;
    runAbilities(
      { ctx, gameId, seatIndex, self: row.id, effects },
      definitionOf(ctx, row.definitionId),
      when
    );
  }
}

function startTurn(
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
      maxEnergy: maxEnergy,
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
  if (finished(ctx, gameId)) return;
  schedule(ctx, gameId, turn, 'TurnTimeout', rules.turnSeconds);
  if (active.isBot) {
    schedule(ctx, gameId, turn, 'BotTurn', rules.botThinkSeconds);
  }
}

export function endTurn(ctx: Ctx, gameId: bigint) {
  const { activeSeat, turn } = ctx.db.game.id.find(gameId)!;
  const effects: Effect[] = [];
  fleetAbilities(ctx, gameId, activeSeat, TriggerCode.TurnEnd, effects);
  if (!finished(ctx, gameId)) {
    startTurn(ctx, gameId, 1 - activeSeat, turn + 1, effects);
  }
  ctx.db.move.insert({
    gameId: gameId,
    seatIndex: activeSeat,
    kind: { tag: 'TurnEnd' },
    effects,
  });
}

export function deleteGame(ctx: Ctx, gameId: bigint) {
  for (const row of [...ctx.db.card.gameId.filter(gameId)]) {
    ctx.db.card.id.delete(row.id);
  }
  for (const row of [...ctx.db.ship.gameId.filter(gameId)]) {
    ctx.db.ship.id.delete(row.id);
  }
  for (const row of [...ctx.db.seat.gameId.filter(gameId)]) {
    ctx.db.seat.id.delete(row.id);
  }
  ctx.db.game.id.delete(gameId);
}
