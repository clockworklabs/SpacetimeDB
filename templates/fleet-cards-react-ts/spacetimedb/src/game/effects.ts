import type { Ctx, Effect, Seat, ShipRow } from '../schema';
import { rulesOf, schedule, seatOf } from './board';

export function damageShip(
  ctx: Ctx,
  target: ShipRow,
  amount: number,
  source: bigint | undefined,
  effects: Effect[]
): ShipRow | undefined {
  const { id, seat_index } = target;
  const effect = { seat_index, ship_id: id, source_ship_id: source };
  effects.push({ ...effect, kind: { tag: 'Damage' }, amount });
  const hull = Math.max(0, target.hull - amount);
  if (hull > 0) {
    ctx.db.ship.id.update({ ...target, hull });
    return undefined;
  }
  ctx.db.ship.id.delete(id);
  effects.push({ ...effect, kind: { tag: 'Destroyed' }, amount: 0 });
  return target;
}

export function damageMothership(
  ctx: Ctx,
  gameId: bigint,
  seatIndex: number,
  amount: number,
  source: bigint | undefined,
  effects: Effect[]
) {
  const seatRow = seatOf(ctx, gameId, seatIndex);
  const hull = Math.max(0, seatRow.hull - amount);
  ctx.db.seat.id.update({ ...seatRow, hull });
  effects.push({
    kind: { tag: 'Damage' },
    seat_index: seatIndex,
    ship_id: undefined,
    amount,
    source_ship_id: source,
  });
  if (hull === 0) finishGame(ctx, gameId, 1 - seatIndex);
}

export function repairShip(
  ctx: Ctx,
  target: ShipRow,
  amount: number,
  source: bigint | undefined,
  effects: Effect[]
) {
  const hull = Math.min(target.max_hull, Math.min(255, target.hull + amount));
  ctx.db.ship.id.update({ ...target, hull });
  effects.push({
    kind: { tag: 'Repair' },
    seat_index: target.seat_index,
    ship_id: target.id,
    amount: hull - target.hull,
    source_ship_id: source,
  });
}

export function repairMothership(
  ctx: Ctx,
  gameId: bigint,
  seatIndex: number,
  amount: number,
  source: bigint | undefined,
  effects: Effect[]
) {
  const seatRow = seatOf(ctx, gameId, seatIndex);
  const max = Math.max(seatRow.hull, rulesOf(ctx).mothership_hull);
  const hull = Math.min(max, seatRow.hull + amount);
  ctx.db.seat.id.update({ ...seatRow, hull });
  effects.push({
    kind: { tag: 'Repair' },
    seat_index: seatIndex,
    ship_id: undefined,
    amount: hull - seatRow.hull,
    source_ship_id: source,
  });
}

export function drawCard(ctx: Ctx, seatRow: Seat, effects: Effect[]) {
  const deck = [...ctx.db.card.game_id.filter(seatRow.game_id)].filter(
    row => row.seat_index === seatRow.seat_index && !row.in_hand
  );
  if (deck.length === 0) {
    const fatigue = seatRow.fatigue + 1;
    ctx.db.seat.id.update({ ...seatRow, fatigue });
    damageMothership(
      ctx,
      seatRow.game_id,
      seatRow.seat_index,
      fatigue,
      undefined,
      effects
    );
    return;
  }
  if (seatRow.hand_count >= rulesOf(ctx).max_hand) return;
  const drawn = deck[ctx.random.integerInRange(0, deck.length - 1)]!;
  ctx.db.card.id.update({ ...drawn, in_hand: true });
  ctx.db.seat.id.update({
    ...seatRow,
    hand_count: seatRow.hand_count + 1,
    deck_count: seatRow.deck_count - 1,
  });
}

export function finishGame(ctx: Ctx, gameId: bigint, winnerSeat: number) {
  const gameRow = ctx.db.game.id.find(gameId);
  if (!gameRow || gameRow.phase.tag === 'Finished') return;
  ctx.db.game.id.update({
    ...gameRow,
    phase: { tag: 'Finished' },
    winner_seat: winnerSeat,
  });
  schedule(ctx, gameId, gameRow.turn, 'Cleanup', rulesOf(ctx).cleanup_seconds);
}
