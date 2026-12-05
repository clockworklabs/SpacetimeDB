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
import { boardOf, type BoardState } from '../board/boardState';
import { STRIKE_MS } from './animate';

const SHOW_MS = 1100;
const LINGER_MS = 450;
const AFTER_MS = 700;

export type Step = {
  move: Types.Move;
  mine: boolean;
  before: BoardState;
  after: BoardState;
};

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

// Views cannot read event tables yet, so `move` is subscribed to directly.
// The SDK applies the rows a move changed before running its callback.
// useSyncExternalStore renders a move together with the rows it changed.
export function useMoves(gameId: bigint, live: BoardState) {
  const connection = useSpacetimeDB().getConnection() as DbConnection | null;
  const seatIndex = live.me.seatIndex;
  const arrived = useRef<Step[]>([]);

  const subscribe = useCallback(
    (changed: () => void) => {
      if (!connection) return () => {};
      const { db } = connection;
      const read = () =>
        boardOf(db.mySeats.iter(), db.myShips.iter(), gameId, seatIndex);
      let board = read();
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
    drawnBoard: !current ? live : landed ? current.after : current.before,
  };
}
