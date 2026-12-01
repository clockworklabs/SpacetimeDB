import { useEffect, useState } from 'react';
import type * as Types from './module_bindings/types';

// An enemy card is held up for SHOW_MS before it takes effect, so you can
// read it, and stays LINGER_MS more while its effect lands. Together they
// are a little shorter than the pause the computer leaves between its moves
// (`BOT_MOVE_SECONDS` in spacetimedb/src/index.ts), so the computer's cards
// never queue up. A move with no card, an attack, is given ATTACK_MS.
const SHOW_MS = 1100;
const LINGER_MS = 450;
const ATTACK_MS = 450;

// Everything on the board that a move can change.
export type View = {
  me: Types.Seat;
  enemy: Types.Seat;
  myShips: Types.Ship[];
  enemyShips: Types.Ship[];
  // Whose turn it is.
  activeSeat: number;
};

// A card that is being shown.
export type Showing = {
  play: Types.Played;
  mine: boolean;
  // Its effect has reached the board.
  resolved: boolean;
  // The board as it was just before the card was played.
  before: View;
};

// One move by the enemy that the board has not finished showing: the board
// before it and after it, and the card it played, if it played one.
type Step = {
  before: View;
  after: View;
  plays: Types.Played[];
  // The board now draws `after`.
  released: boolean;
};

// Two boards with the same text here look the same.
const textOf = ({ me, enemy, myShips, enemyShips, activeSeat }: View) =>
  [
    activeSeat,
    ...[me, enemy].map(
      seat => `${seat.hull}/${seat.energy}/${seat.handCount}/${seat.deckCount}`
    ),
    ...[...myShips, ...enemyShips].map(
      ship => `${ship.id}:${ship.hull}:${ship.ready}`
    ),
  ].join(' ');

// Shows each card as it is played, from the public `played` table.
//
// The server sends a move whole: the row in `played` arrives in the same
// update as the new ship, or as the damage already done, and React draws
// each update in one go. To show the enemy's card first and its effect
// after, this hook decides what the board draws. Each of the enemy's moves
// becomes a step. While a step waits, `view` is the board from before it,
// and steps are let through one at a time, so the board never shows two
// moves at once.
//
// Your own moves are never held back: you see them at once, and your card
// is drawn travelling over the result.
//
// `rows` is undefined until the table has loaded. `hold` is false whenever
// the board must be up to date: on your turn, and once the game is over.
export function usePlays(
  rows: Types.Played[] | undefined,
  live: View,
  hold: boolean
) {
  const [steps, setSteps] = useState<Step[]>([]);
  const [mine, setMine] = useState<Showing[]>([]);
  // What the last render was given: the board, and the rows already dealt
  // with. The rows that are there when the table first loads are history,
  // which a reload must not show again.
  const [last, setLast] = useState({
    live,
    text: textOf(live),
    ids: rows && new Set(rows.map(row => row.id)),
  });

  // When a render is given something new, the state is brought up to date
  // straight away, and React starts the render again before drawing
  // anything. See "Storing information from previous renders" in the React
  // documentation for `useState`.
  const text = textOf(live);
  const fresh = (rows ?? [])
    .filter(row => last.ids && !last.ids.has(row.id))
    .sort((a, b) => Number(a.id - b.id));
  if (text !== last.text || fresh.length > 0 || (rows && !last.ids)) {
    setLast({ live, text, ids: rows && new Set(rows.map(row => row.id)) });
    const own = fresh.filter(play => play.seatIndex === live.me.seatIndex);
    if (own.length > 0) {
      const shown = own.map(play => ({
        play,
        mine: true,
        resolved: true,
        before: last.live,
      }));
      setMine(all => [...all, ...shown]);
    }
    // A move joins the queue if it played a card, or if there are moves
    // ahead of it.
    if (hold && (fresh.length > own.length || steps.length > 0)) {
      const step = {
        before: last.live,
        after: live,
        plays: fresh.filter(play => !own.includes(play)),
        released: false,
      };
      setSteps(all => [...all, step]);
    }
  }
  // Once the board must be up to date, whatever is still waiting is dropped.
  if (!hold && steps.length > 0) setSteps([]);

  // The step at the head of the queue moves on by the clock: its card is
  // held up, then the board is let through, then the next step has its go.
  const head = steps[0];
  useEffect(() => {
    if (!head) return;
    const carded = head.plays.length > 0;
    const timer = window.setTimeout(
      () =>
        setSteps(all =>
          all[0] !== head
            ? all
            : head.released
              ? all.slice(1)
              : [{ ...head, released: true }, ...all.slice(1)]
        ),
      head.released ? (carded ? LINGER_MS : ATTACK_MS) : carded ? SHOW_MS : 0
    );
    return () => window.clearTimeout(timer);
  }, [head]);

  // Each of your own cards is shown while it flies, then forgotten.
  useEffect(() => {
    if (mine.length === 0) return;
    const timer = window.setTimeout(
      () => setMine(all => all.slice(1)),
      LINGER_MS
    );
    return () => window.clearTimeout(timer);
  }, [mine]);

  const theirs: Showing[] = (head?.plays ?? []).map(play => ({
    play,
    mine: false,
    resolved: head!.released,
    before: head!.before,
  }));
  return {
    view: !head ? live : head.released ? head.after : head.before,
    showing: [...theirs, ...mine],
  };
}
