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
  for (const { card_id, copies } of deck) {
    for (let copy = 0; copy < copies; copy++) {
      ctx.db.card.insert({
        id: 0n,
        game_id: gameId,
        owner: identity,
        seat_index: seatIndex,
        definition_id: card_id,
        holo: ctx.random.integerInRange(1, rules.holo_one_in) === 1,
        in_hand: false,
      });
      deckCount++;
    }
  }
  ctx.db.seat.insert({
    id: 0n,
    game_id: gameId,
    seat_index: seatIndex,
    identity,
    name,
    is_bot: isBot,
    hull: rules.mothership_hull,
    energy: 0,
    max_energy: 0,
    hand_count: 0,
    deck_count: deckCount,
    fatigue: 0,
    missed_turns: 0,
  });
}

export function startGame(ctx: Ctx, gameRow: Game) {
  for (let i = 0; i < rulesOf(ctx).starting_hand; i++) {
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
      definitionOf(ctx, row.definition_id),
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
  const maxEnergy = Math.min(active.max_energy + 1, rules.max_energy);
  drawCard(
    ctx,
    ctx.db.seat.id.update({
      ...active,
      max_energy: maxEnergy,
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
    active_seat: seatIndex,
    turn,
    deadline: secondsFromNow(ctx, rules.turn_seconds),
  });
  fleetAbilities(ctx, gameId, seatIndex, TriggerCode.TurnStart, effects);
  if (finished(ctx, gameId)) return;
  schedule(ctx, gameId, turn, 'TurnTimeout', rules.turn_seconds);
  if (active.is_bot) {
    schedule(ctx, gameId, turn, 'BotTurn', rules.bot_think_seconds);
  }
}

export function endTurn(ctx: Ctx, gameId: bigint) {
  const { active_seat, turn } = ctx.db.game.id.find(gameId)!;
  const effects: Effect[] = [];
  fleetAbilities(ctx, gameId, active_seat, TriggerCode.TurnEnd, effects);
  if (!finished(ctx, gameId)) {
    startTurn(ctx, gameId, 1 - active_seat, turn + 1, effects);
  }
  ctx.db.move.insert({
    game_id: gameId,
    seat_index: active_seat,
    kind: { tag: 'TurnEnd' },
    effects,
  });
}

export function deleteGame(ctx: Ctx, gameId: bigint) {
  for (const row of [...ctx.db.card.game_id.filter(gameId)]) {
    ctx.db.card.id.delete(row.id);
  }
  for (const row of [...ctx.db.ship.game_id.filter(gameId)]) {
    ctx.db.ship.id.delete(row.id);
  }
  for (const row of [...ctx.db.seat.game_id.filter(gameId)]) {
    ctx.db.seat.id.delete(row.id);
  }
  ctx.db.game.id.delete(gameId);
}
