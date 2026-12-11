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
  type SubscriptionHandle,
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

type SharedMoveSub = {
  users: number;
  closing?: number;
  handle: SubscriptionHandle;
  listeners: Set<() => void>;
};

const activeSubs = new WeakMap<DbConnection, Map<bigint, SharedMoveSub>>();

// One move subscription stays open from Waiting to Playing, and through StrictMode remounts.
function retainMoves(
  connection: DbConnection,
  gameId: bigint,
  onApplied?: () => void
) {
  let byGame = activeSubs.get(connection);
  if (!byGame) {
    byGame = new Map();
    activeSubs.set(connection, byGame);
  }
  let entry = byGame.get(gameId);
  if (!entry) {
    const listeners = new Set<() => void>();
    const handle = connection
      .subscriptionBuilder()
      .onApplied(() => listeners.forEach(fn => fn()))
      .subscribe(tables.move.where(row => row.gameId.eq(gameId)));
    entry = { users: 0, handle, listeners };
    byGame.set(gameId, entry);
  }
  if (entry.closing !== undefined) {
    window.clearTimeout(entry.closing);
    entry.closing = undefined;
  }
  entry.users++;
  if (onApplied) entry.listeners.add(onApplied);
  const current = entry;
  const map = byGame;
  return () => {
    if (onApplied) current.listeners.delete(onApplied);
    current.users--;
    if (current.users <= 0) {
      current.closing = window.setTimeout(() => {
        if (current.users <= 0) {
          current.handle.unsubscribe();
          map.delete(gameId);
        }
      }, 0);
    }
  };
}

export function useWarmMoves(gameId: bigint | undefined) {
  const connection = useSpacetimeDB().getConnection() as DbConnection | null;
  useEffect(() => {
    if (!connection || gameId === undefined) return;
    return retainMoves(connection, gameId);
  }, [connection, gameId]);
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
      let moved = false;
      const release = retainMoves(connection, gameId, () => {
        if (!moved) board = read();
      });
      const onMove = (_ctx: EventContext, move: Types.Move) => {
        if (move.gameId !== gameId) return;
        moved = true;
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
        release();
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
