import { t } from 'spacetimedb/server';
import spacetimedb, { Aim, cardFace, game, player, seat, ship } from './schema';
import { faceOf } from './game/board';

const handCardRow = t.row('HandCard', {
  id: t.u64(),
  gameId: t.u64(),
  ...cardFace(),
  aim: Aim,
});

export const myHand = spacetimedb.view(
  { name: 'my_hand', public: true },
  t.array(handCardRow),
  ctx =>
    [...ctx.db.card.identity.filter(ctx.sender)]
      .filter(row => row.inHand)
      .map(row => {
        const def = ctx.db.cardDefinition.id.find(row.definitionId)!;
        return {
          id: row.id,
          gameId: row.gameId,
          ...faceOf(def, row.holo),
          aim: def.aim,
        };
      })
);

export const myPlayer = spacetimedb.view(
  { name: 'my_player', public: true },
  t.array(player.rowType),
  ctx => ctx.from.player.where(row => row.identity.eq(ctx.sender))
);

export const myGames = spacetimedb.view(
  { name: 'my_games', public: true },
  t.array(game.rowType),
  ctx =>
    ctx.from.seat
      .where(row => row.identity.eq(ctx.sender))
      .rightSemijoin(ctx.from.game, (mine, row) => mine.gameId.eq(row.id))
);

// Query-builder views do not support self-joins, so look up both seats procedurally via indexes.
export const mySeats = spacetimedb.view(
  { name: 'my_seats', public: true },
  t.array(seat.rowType),
  ctx =>
    [...ctx.db.seat.identity.filter(ctx.sender)].flatMap(mine => [
      ...ctx.db.seat.gameId.filter(mine.gameId),
    ])
);

export const myShips = spacetimedb.view(
  { name: 'my_ships', public: true },
  t.array(ship.rowType),
  ctx =>
    ctx.from.seat
      .where(row => row.identity.eq(ctx.sender))
      .rightSemijoin(ctx.from.ship, (mine, row) => mine.gameId.eq(row.gameId))
);
