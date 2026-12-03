import type * as Types from './module_bindings/types';

// The board of a game, from one player's side: everything on it that a move
// can change.
export type View = {
  me: Types.Seat;
  enemy: Types.Seat;
  myShips: Types.Ship[];
  enemyShips: Types.Ship[];
};

// Picks one game out of your seats and ships. There is no board until both players
// have a seat.
export function viewOf(
  seats: Iterable<Types.Seat>,
  ships: Iterable<Types.Ship>,
  gameId: bigint,
  seatIndex: number
): View | undefined {
  const inGame = [...seats].filter(row => row.gameId === gameId);
  const me = inGame.find(row => row.seatIndex === seatIndex);
  const enemy = inGame.find(row => row.seatIndex !== seatIndex);
  if (!me || !enemy) return undefined;
  const fleet = [...ships].filter(row => row.gameId === gameId);
  return {
    me,
    enemy,
    myShips: fleet.filter(row => row.seatIndex === seatIndex),
    enemyShips: fleet.filter(row => row.seatIndex !== seatIndex),
  };
}
