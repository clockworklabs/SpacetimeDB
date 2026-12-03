import { ScheduleAt, Timestamp } from 'spacetimedb';
import type { CardDefinition, Ctx, TimerKindTag } from '../schema';

export const rulesOf = (ctx: Ctx) => ctx.db.rules.id.find(0)!;

export const definitionOf = (ctx: Ctx, id: number) =>
  ctx.db.cardDefinition.id.find(id)!;

export function faceOf(def: CardDefinition, holo: boolean) {
  const { id, name, cost, type, attack, hull, shield, charge, text, harm } =
    def;
  return {
    definition_id: id,
    name,
    cost,
    type,
    attack,
    hull,
    shield,
    charge,
    text,
    harm,
    holo,
  };
}

export function secondsFromNow(ctx: Ctx, seconds: number) {
  return new Timestamp(
    ctx.timestamp.microsSinceUnixEpoch + BigInt(Math.round(seconds * 1e6))
  );
}

export function schedule(
  ctx: Ctx,
  gameId: bigint,
  turn: number,
  kind: TimerKindTag,
  seconds: number
) {
  ctx.db.gameTimer.insert({
    scheduled_id: 0n,
    scheduled_at: ScheduleAt.time(
      secondsFromNow(ctx, seconds).microsSinceUnixEpoch
    ),
    game_id: gameId,
    turn,
    kind: { tag: kind },
  });
}

export function seatsOf(ctx: Ctx, gameId: bigint) {
  return [...ctx.db.seat.game_id.filter(gameId)].sort(
    (a, b) => a.seat_index - b.seat_index
  );
}

// Abilities can change any row, so re-read rows after triggering them.
export const seatOf = (ctx: Ctx, gameId: bigint, seatIndex: number) =>
  seatsOf(ctx, gameId)[seatIndex]!;

export function shipsOf(ctx: Ctx, gameId: bigint, seatIndex: number) {
  return [...ctx.db.ship.game_id.filter(gameId)].filter(
    row => row.seat_index === seatIndex
  );
}

export const finished = (ctx: Ctx, gameId: bigint) =>
  ctx.db.game.id.find(gameId)?.phase.tag !== 'Playing';
