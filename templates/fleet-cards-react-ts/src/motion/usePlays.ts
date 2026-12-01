import { useEffect, useState } from 'react';
import type * as Types from '../module_bindings/types';
import { STRIKE_MS } from './animate';

// An enemy card is held up for SHOW_MS before it takes effect, so you can
// read it, and stays LINGER_MS more while its effect lands. Together they
// are a little shorter than the pause the computer leaves between its moves
// (`BOT_MOVE_SECONDS` in spacetimedb/src/index.ts), so the computer's cards
// never queue up. An attack takes STRIKE_MS to reach its target, and the
// enemy's is given AFTER_MS more for the damage to be seen.
const SHOW_MS = 1100;
const LINGER_MS = 450;
const AFTER_MS = 700;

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

// An attack that is being shown.
export type Strike = {
  attack: Types.Combat;
  // The attacker has reached its target, and the board shows the damage.
  landed: boolean;
};

// One move that the board has not finished showing: the board before it
// and after it, and the card it played or the attack it made, if any.
type Step = {
  before: View;
  after: View;
  mine: boolean;
  // The cards the enemy played in this move, which are held up first.
  plays: Types.Played[];
  attack?: Types.Combat;
  // The board now draws `after`.
  released: boolean;
};

// How long a step waits before the board is let through, and how long it
// then keeps the queue to itself. Your own attack gives the queue up as soon
// as it lands, so your next move is never kept waiting, unless it ended the
// game: then the blow is given its moment before the result is shown.
function waitOf({ plays, attack, mine, released }: Step, over: boolean) {
  if (attack) return released ? (mine && !over ? 0 : AFTER_MS) : STRIKE_MS;
  if (plays.length === 0) return 0;
  return released ? LINGER_MS : SHOW_MS;
}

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

const idsOf = (rows: { id: bigint }[] | undefined) =>
  rows && new Set(rows.map(row => row.id));

// Shows each card as it is played and each attack as it is made, from the
// public `played` and `combat` tables.
//
// The server sends a move whole: the row in `played` or `combat` arrives in
// the same update as the new ship, or as the damage already done and the
// ships already destroyed, and React draws each update in one go. To show
// the enemy's card first and its effect after, and to let an attacker
// reach its target before the damage shows, this hook decides what the
// board draws. Such a move becomes a step. While a step waits, `view` is
// the board from before it, and steps are let through one at a time, so the
// board never shows two moves at once.
//
// Your own cards are not held back: you see what they did at once, and the
// card is drawn travelling over the result. Your own attacks are, for the
// moment it takes your ship to get there; a card you play in that moment
// makes the attack land at once. The board lags behind the truth only in
// what it draws: what you may do next is always worked out from `live`.
//
// `plays` and `attacks` are undefined until their tables have loaded.
// `myTurn` drops whatever the enemy still had waiting, so your turn starts
// on an up-to-date board. `over` says the game has ended. `busy` says there
// is still something to watch.
export function usePlays(
  plays: Types.Played[] | undefined,
  attacks: Types.Combat[] | undefined,
  live: View,
  myTurn: boolean,
  over: boolean
) {
  const [steps, setSteps] = useState<Step[]>([]);
  const [mine, setMine] = useState<Showing[]>([]);
  // What the last render was given: the board, and the rows already dealt
  // with. The rows that are there when a table first loads are history,
  // which a reload must not show again.
  const [last, setLast] = useState({
    live,
    text: textOf(live),
    plays: idsOf(plays),
    attacks: idsOf(attacks),
  });

  // When a render is given something new, the state is brought up to date
  // straight away, and React starts the render again before drawing
  // anything. See "Storing information from previous renders" in the React
  // documentation for `useState`.
  const text = textOf(live);
  const loaded = (plays && !last.plays) || (attacks && !last.attacks);
  const freshPlays = (plays ?? [])
    .filter(row => last.plays && !last.plays.has(row.id))
    .sort((a, b) => Number(a.id - b.id));
  const attack = (attacks ?? []).find(
    row => last.attacks && !last.attacks.has(row.id)
  );
  if (text !== last.text || loaded || freshPlays.length > 0 || attack) {
    const isMine = (row: { seatIndex: number }) =>
      row.seatIndex === live.me.seatIndex;
    const own = freshPlays.filter(isMine);
    const theirs = freshPlays.filter(play => !isMine(play));
    setLast({ live, text, plays: idsOf(plays), attacks: idsOf(attacks) });
    if (own.length > 0) {
      // Your own card is shown at once, on the real board. If an attack of
      // yours was still on its way, it lands now, on that same board, so
      // that the board never has to hold your card back.
      const shown = own.map(play => ({
        play,
        mine: true,
        resolved: true,
        before: last.live,
      }));
      setMine(all => [...all, ...shown]);
      const flying = steps[0]?.attack && !steps[0].released && steps[0];
      setSteps(flying ? [{ ...flying, after: live, released: true }] : []);
    } else if (attack || theirs.length > 0 || steps.length > 0) {
      // A move joins the queue if it is an attack, if the enemy played a
      // card, or if there are moves ahead of it.
      const step = {
        before: last.live,
        after: live,
        mine: attack ? isMine(attack) : theirs.length === 0 && myTurn,
        plays: theirs,
        attack,
        released: false,
      };
      setSteps(all => [...all, step]);
    }
  }
  if (myTurn && steps.some(step => !step.mine)) {
    setSteps(steps.filter(step => step.mine));
  }

  // The step at the head of the queue moves on by the clock: it waits, then
  // the board is let through, then the next step has its go.
  const head = steps[0];
  useEffect(() => {
    if (!head) return;
    const timer = window.setTimeout(
      () =>
        setSteps(all =>
          all[0] !== head
            ? all
            : head.released
              ? all.slice(1)
              : [{ ...head, released: true }, ...all.slice(1)]
        ),
      waitOf(head, over)
    );
    return () => window.clearTimeout(timer);
  }, [head, over]);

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
  const strike: Strike | undefined = head?.attack && {
    attack: head.attack,
    landed: head.released,
  };
  return {
    view: !head ? live : head.released ? head.after : head.before,
    showing: [...theirs, ...mine],
    strike,
    busy: steps.length > 0 || mine.length > 0,
  };
}
