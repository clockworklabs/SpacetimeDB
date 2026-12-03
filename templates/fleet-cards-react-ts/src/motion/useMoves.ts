import {
  useCallback,
  useEffect,
  useRef,
  useState,
  useSyncExternalStore,
} from 'react';
import { useSpacetimeDB } from 'spacetimedb/react';
import {
  tables,
  type DbConnection,
  type EventContext,
} from '../module_bindings';
import type * as Types from '../module_bindings/types';
import { viewOf, type View } from '../view';
import { STRIKE_MS } from './animate';

// An enemy card is held up for SHOW_MS before it takes effect, so you can
// read it, and any card stays LINGER_MS more while its effect lands. An
// attack takes STRIKE_MS to reach its target, and then AFTER_MS for the
// damage to be seen.
const SHOW_MS = 1100;
const LINGER_MS = 450;
const AFTER_MS = 700;

// A move, and the board just before it and just after it.
export type Step = {
  move: Types.Move;
  mine: boolean;
  before: View;
  after: View;
};

// How long the board waits before it shows what a move did, and how long
// the next move then waits.
function timingOf({ move, mine }: Step) {
  switch (move.kind.tag) {
    case 'Card':
      return { hold: mine ? 0 : SHOW_MS, rest: LINGER_MS };
    case 'Attack':
      return { hold: STRIKE_MS, rest: AFTER_MS };
    case 'TurnEnd':
      return {
        hold: 0,
        rest: move.effects.some(effect => effect.amount > 0) ? AFTER_MS : 0,
      };
  }
}

// Shows a game's moves one at a time, in the order they were made.
//
// `move` is an event table: it never keeps its rows, so `useTable` has none
// to give, and each one is only seen by a callback as it arrives. It is
// public, because a view cannot read an event table yet, so this subscribes
// to this game's moves alone. The server sends a move together with the
// rows it changed, and the SDK stores those before it runs any callback. So
// the board the callback reads is the board just after that move.
//
// The moves go through `useSyncExternalStore`, as rows do inside `useTable`,
// so that React draws a move and the board it changed together. With
// `useState`, the new board would be drawn once before the move was known.
//
// `view` is the board to draw. It lags behind `live` only while there are
// moves to show. `current` is the move being shown, `pending` is the same
// move until it lands, and `landed` counts the moves that have landed: those
// whose results the board shows. Your own cards and attacks are never kept
// waiting: every move ahead of one lands as soon as it arrives.
export function useMoves(gameId: bigint, live: View) {
  const connection = useSpacetimeDB().getConnection() as DbConnection | null;
  const seatIndex = live.me.seatIndex;
  const arrived = useRef<Step[]>([]);

  const subscribe = useCallback(
    (changed: () => void) => {
      if (!connection) return () => {};
      const { db } = connection;
      const read = () =>
        viewOf(db.mySeats.iter(), db.myShips.iter(), gameId, seatIndex);
      let board = read();
      // A move made before the subscription starts is not shown, but the
      // board it changed is where the next move starts from.
      const moves = connection
        .subscriptionBuilder()
        .onApplied(() => {
          board = read();
        })
        .subscribe(tables.move.where(row => row.gameId.eq(gameId)));
      const onMove = (_ctx: EventContext, move: Types.Move) => {
        if (move.gameId !== gameId) return;
        const before = board;
        const after = read();
        board = after;
        if (!before || !after) return;
        const mine = move.seatIndex === seatIndex;
        arrived.current = [...arrived.current, { move, mine, before, after }];
        changed();
      };
      db.move.onInsert(onMove);
      return () => {
        db.move.removeOnInsert(onMove);
        moves.unsubscribe();
      };
    },
    [connection, gameId, seatIndex]
  );
  const steps = useSyncExternalStore(subscribe, () => arrived.current);

  // How many moves have been shown in full, and whether the one after them
  // has landed.
  const [shown, setShown] = useState({ count: 0, landed: false });
  const latestOwn = steps
    .map(step => step.mine && step.move.kind.tag !== 'TurnEnd')
    .lastIndexOf(true);
  const at = Math.max(shown.count, latestOwn);
  const current: Step | undefined = steps[at];
  const { hold, rest } = current ? timingOf(current) : { hold: 0, rest: 0 };
  const landed = hold === 0 || (shown.count === at && shown.landed);

  useEffect(() => {
    if (!current) return;
    const timer = window.setTimeout(
      () =>
        setShown(
          landed
            ? { count: at + 1, landed: false }
            : { count: at, landed: true }
        ),
      landed ? rest : hold
    );
    return () => window.clearTimeout(timer);
  }, [current, at, landed, hold, rest]);

  return {
    steps,
    current,
    pending: landed ? undefined : current,
    landed: current && landed ? at + 1 : at,
    view: !current ? live : landed ? current.after : current.before,
  };
}
