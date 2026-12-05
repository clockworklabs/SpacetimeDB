import type { CardDefinition, Ctx } from '../schema';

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

// False only while the game is being played.
export const gameOver = (ctx: Ctx, gameId: bigint) =>
  ctx.db.game.id.find(gameId)?.phase.tag !== 'Playing';

// The caller's game that has not finished.
export function currentGame(ctx: Ctx) {
  for (const seatRow of ctx.db.seat.identity.filter(ctx.sender)) {
    const gameRow = ctx.db.game.id.find(seatRow.gameId);
    if (gameRow && gameRow.phase.tag !== 'Finished') {
      return { seatRow, gameRow };
    }
  }
  return undefined;
}
