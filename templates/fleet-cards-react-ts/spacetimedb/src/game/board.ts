import { ScheduleAt, Timestamp } from 'spacetimedb';
import type { CardDefinition, Ctx, TimerKindTag } from '../schema';

export const rulesOf = (ctx: Ctx) => ctx.db.rules.id.find(0)!;

export const definitionOf = (ctx: Ctx, id: number) =>
  ctx.db.cardDefinition.id.find(id)!;

export function faceOf(def: CardDefinition, holo: boolean) {
  const { id, name, cost, type, attack, hull, shield, charge, text, harm } =
    def;
  return {
    definitionId: id,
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
    scheduledId: 0n,
    scheduledAt: ScheduleAt.time(
      secondsFromNow(ctx, seconds).microsSinceUnixEpoch
    ),
    gameId: gameId,
    turn,
    kind: { tag: kind },
  });
}

export function seatsOf(ctx: Ctx, gameId: bigint) {
  return [...ctx.db.seat.gameId.filter(gameId)].sort(
    (a, b) => a.seatIndex - b.seatIndex
  );
}

// Abilities can change any row, so re-read rows after triggering them.
export const seatOf = (ctx: Ctx, gameId: bigint, seatIndex: number) =>
  seatsOf(ctx, gameId)[seatIndex]!;

export function shipsOf(ctx: Ctx, gameId: bigint, seatIndex: number) {
  return [...ctx.db.ship.gameId.filter(gameId)].filter(
    row => row.seatIndex === seatIndex
  );
}

export const finished = (ctx: Ctx, gameId: bigint) =>
  ctx.db.game.id.find(gameId)?.phase.tag !== 'Playing';
