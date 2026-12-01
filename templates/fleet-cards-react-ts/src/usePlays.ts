import { useEffect, useRef, useState } from 'react';
import type * as Types from './module_bindings/types';

// An enemy card is shown for this long before it takes effect, so you can
// read it. Any card then stays this much longer while its effect lands.
// Together they are shorter than the pause the computer leaves between its
// moves, so its cards never queue up.
const SHOW_MS = 1100;
const LINGER_MS = 450;
// A card and its effect arrive no further apart than this.
const SETTLE_MS = 60;

// Everything on the board that a played card can change.
export type View = {
  me: Types.Seat;
  enemy: Types.Seat;
  myShips: Types.Ship[];
  enemyShips: Types.Ship[];
  // Whose turn it was.
  activeSeat: number;
};

// A card that is being shown.
export type Showing = {
  play: Types.Played;
  mine: boolean;
  // Its effect has been let through to the board.
  resolved: boolean;
  // The board as it was just before the card was played.
  before: View;
};

type Stage = 'shown' | 'resolved' | 'gone';

// Shows each card as it is played, from the public `played` table.
//
// The server sends a card and its effect together: the row in `played`
// arrives with the new ship, or with the damage already done. To show the
// enemy's card first and its effect after, this hook also decides what the
// board draws. While an enemy card is being shown, `view` is the board as
// it was before that card. Your own cards are never held back: you see your
// move at once, and its card is drawn travelling over it.
//
// `rows` is undefined until the table has loaded. `hold` is false whenever
// the board must be up to date: on your turn, and once the game is over.
export function usePlays(
  rows: Types.Played[] | undefined,
  live: View,
  hold: boolean
) {
  // The rows that were already there when the board opened are history. A
  // reload must not play them again.
  const history = useRef<Set<bigint>>();
  if (rows && !history.current) {
    history.current = new Set(rows.map(row => row.id));
  }
  const [stages, setStages] = useState(new Map<bigint, Stage>());
  const fresh = (rows ?? [])
    .filter(row => history.current && !history.current.has(row.id))
    .filter(row => stages.get(row.id) !== 'gone')
    .sort((a, b) => Number(a.id - b.id));

  // Each new card remembers the board from just before it arrived. A card
  // and its effect can reach the page in two renders a moment apart, in
  // either order, so "just before" is the newest board that is at least
  // SETTLE_MS old. These refs are written while rendering, which is safe
  // here because they only ever record what the renders were given.
  const befores = useRef(new Map<bigint, View>());
  const recent = useRef<{ at: number; view: View }[]>([]);
  const now = performance.now();
  for (const play of fresh) {
    if (befores.current.has(play.id)) continue;
    const settled = recent.current.filter(entry => now - entry.at >= SETTLE_MS);
    befores.current.set(
      play.id,
      (settled[settled.length - 1] ?? recent.current[0])?.view ?? live
    );
  }
  recent.current = [...recent.current.slice(-11), { at: now, view: live }];

  // Every new card gets its three moments on a clock: shown, resolved and
  // gone. Enemy cards take turns, each starting when the one before it has
  // gone. Yours start at once.
  const mySeat = live.me.seatIndex;
  const timed = useRef(new Set<bigint>());
  const timers = useRef<number[]>([]);
  const enemyFreeAt = useRef(0);
  useEffect(() => {
    for (const play of fresh) {
      if (timed.current.has(play.id)) continue;
      timed.current.add(play.id);
      const mine = play.seatIndex === mySeat;
      const start = mine ? now : Math.max(now, enemyFreeAt.current);
      const resolve = mine ? now : start + SHOW_MS;
      if (!mine) enemyFreeAt.current = resolve + LINGER_MS;
      const reach = (stage: Stage, at: number) =>
        timers.current.push(
          window.setTimeout(() => {
            if (stage === 'gone') befores.current.delete(play.id);
            setStages(old => new Map(old).set(play.id, stage));
          }, at - now)
        );
      reach('shown', start);
      reach('resolved', resolve);
      reach('gone', resolve + LINGER_MS);
    }
  });
  useEffect(() => () => timers.current.forEach(window.clearTimeout), []);

  const showing = fresh
    .map(play => {
      const mine = play.seatIndex === mySeat;
      const stage = stages.get(play.id);
      return {
        play,
        mine,
        resolved: mine || !hold || stage === 'resolved',
        before: befores.current.get(play.id)!,
        // An enemy card waits for its turn to be shown.
        waiting: !mine && stage === undefined,
      };
    })
    // The board never goes back in time: once one card has been held back,
    // everything after it is held back too.
    .map((entry, index, all) => ({
      ...entry,
      resolved:
        entry.resolved && all.slice(0, index).every(prior => prior.resolved),
    }));

  // The board is held at the first card that has not taken effect yet.
  const held = showing.find(entry => !entry.resolved);
  return {
    view: held ? held.before : live,
    showing: showing.filter(entry => !entry.waiting) as Showing[],
  };
}
