import { t } from 'spacetimedb/server';
import spacetimedb, { Aim, cardFace, game, player, seat, ship } from './schema';
import { faceOf } from './game/board';

const handCardRow = t.row('HandCard', {
  id: t.u64(),
  game_id: t.u64(),
  ...cardFace(),
  aim: Aim,
});

export const my_hand = spacetimedb.view(
  { name: 'my_hand', public: true },
  t.array(handCardRow),
  ctx =>
    [...ctx.db.card.owner.filter(ctx.sender)]
      .filter(row => row.in_hand)
      .map(row => {
        const def = ctx.db.cardDefinition.id.find(row.definition_id)!;
        return {
          id: row.id,
          game_id: row.game_id,
          ...faceOf(def, row.holo),
          aim: def.aim,
        };
      })
);

export const my_player = spacetimedb.view(
  { name: 'my_player', public: true },
  t.array(player.rowType),
  ctx => ctx.from.player.where(row => row.identity.eq(ctx.sender))
);

export const my_games = spacetimedb.view(
  { name: 'my_games', public: true },
  t.array(game.rowType),
  ctx =>
    ctx.from.seat
      .where(row => row.identity.eq(ctx.sender))
      .rightSemijoin(ctx.from.game, (mine, row) => mine.game_id.eq(row.id))
);

// A query can't join a table to itself, so this view isn't a query.
export const my_seats = spacetimedb.view(
  { name: 'my_seats', public: true },
  t.array(seat.rowType),
  ctx =>
    [...ctx.db.seat.identity.filter(ctx.sender)].flatMap(mine => [
      ...ctx.db.seat.game_id.filter(mine.game_id),
    ])
);

export const my_ships = spacetimedb.view(
  { name: 'my_ships', public: true },
  t.array(ship.rowType),
  ctx =>
    ctx.from.seat
      .where(row => row.identity.eq(ctx.sender))
      .rightSemijoin(ctx.from.ship, (mine, row) => mine.game_id.eq(row.game_id))
);
