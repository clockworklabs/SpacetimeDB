import type { Ctx, Effect, Seat, ShipRow } from '../schema';
import { rulesOf, schedule, seatOf } from './board';

export function damageShip(
  ctx: Ctx,
  target: ShipRow,
  amount: number,
  source: bigint | undefined,
  effects: Effect[]
): ShipRow | undefined {
  const { id, seatIndex } = target;
  const effect = { seatIndex, shipId: id, sourceShipId: source };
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
    seatIndex: seatIndex,
    shipId: undefined,
    amount,
    sourceShipId: source,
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
  const hull = Math.min(target.maxHull, Math.min(255, target.hull + amount));
  ctx.db.ship.id.update({ ...target, hull });
  effects.push({
    kind: { tag: 'Repair' },
    seatIndex: target.seatIndex,
    shipId: target.id,
    amount: hull - target.hull,
    sourceShipId: source,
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
  const max = Math.max(seatRow.hull, rulesOf(ctx).mothershipHull);
  const hull = Math.min(max, seatRow.hull + amount);
  ctx.db.seat.id.update({ ...seatRow, hull });
  effects.push({
    kind: { tag: 'Repair' },
    seatIndex: seatIndex,
    shipId: undefined,
    amount: hull - seatRow.hull,
    sourceShipId: source,
  });
}

export function drawCard(ctx: Ctx, seatRow: Seat, effects: Effect[]) {
  const deck = [...ctx.db.card.gameId.filter(seatRow.gameId)].filter(
    row => row.seatIndex === seatRow.seatIndex && !row.inHand
  );
  if (deck.length === 0) {
    const fatigue = seatRow.fatigue + 1;
    ctx.db.seat.id.update({ ...seatRow, fatigue });
    damageMothership(
      ctx,
      seatRow.gameId,
      seatRow.seatIndex,
      fatigue,
      undefined,
      effects
    );
    return;
  }
  if (seatRow.handCount >= rulesOf(ctx).maxHand) return;
  const drawn = deck[ctx.random.integerInRange(0, deck.length - 1)]!;
  ctx.db.card.id.update({ ...drawn, inHand: true });
  ctx.db.seat.id.update({
    ...seatRow,
    handCount: seatRow.handCount + 1,
    deckCount: seatRow.deckCount - 1,
  });
}

export function finishGame(ctx: Ctx, gameId: bigint, winnerSeat: number) {
  const gameRow = ctx.db.game.id.find(gameId);
  if (!gameRow || gameRow.phase.tag === 'Finished') return;
  ctx.db.game.id.update({
    ...gameRow,
    phase: { tag: 'Finished' },
    winnerSeat: winnerSeat,
  });
  schedule(ctx, gameId, gameRow.turn, 'Cleanup', rulesOf(ctx).cleanupSeconds);
}
