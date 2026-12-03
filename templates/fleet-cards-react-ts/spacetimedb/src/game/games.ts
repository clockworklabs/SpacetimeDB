import type { Identity } from 'spacetimedb';
import type { Ctx, Game } from '../schema';
import { rulesOf, seatsOf } from './board';
import { drawCard } from './effects';
import { startTurn } from './turns';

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
  for (const { definitionId, copies } of deck) {
    for (let copy = 0; copy < copies; copy++) {
      ctx.db.card.insert({
        id: 0n,
        gameId,
        identity,
        seatIndex,
        definitionId,
        holo: ctx.random.integerInRange(1, rules.holoOneIn) === 1,
        inHand: false,
      });
      deckCount++;
    }
  }
  ctx.db.seat.insert({
    id: 0n,
    gameId,
    seatIndex,
    identity,
    name,
    isBot,
    hull: rules.mothershipHull,
    energy: 0,
    maxEnergy: 0,
    handCount: 0,
    deckCount,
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
