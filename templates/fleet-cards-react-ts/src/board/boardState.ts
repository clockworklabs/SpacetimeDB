import type * as Types from '../module_bindings/types';

export type BoardState = {
  me: Types.Seat;
  enemy: Types.Seat;
  myShips: Types.Ship[];
  enemyShips: Types.Ship[];
};

export function boardOf(
  seats: Iterable<Types.Seat>,
  ships: Iterable<Types.Ship>,
  gameId: bigint,
  seatIndex: number
): BoardState | undefined {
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
