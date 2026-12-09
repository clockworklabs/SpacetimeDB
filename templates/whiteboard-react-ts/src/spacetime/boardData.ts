import type { DbConnection, EventContext } from '../module_bindings/index.ts';
import type {
  Board,
  Bubble,
  Image,
  Ink,
  Item,
  Link,
  Presence,
  Selection,
  Spotlight,
  StrokePoints,
  Timer,
  Vote,
  VoteResult,
  VoteRound,
} from '../module_bindings/types.ts';
import { createStore, type Store } from '../util/store.ts';

type Rows = {
  items: Item;
  points: StrokePoints;
  images: Image;
  links: Link;
  people: Presence;
  /** Keyed by item id. */
  selection: Selection;
  ink: Ink;
  /** Keyed by presence id. */
  bubbles: Bubble;
  spotlights: Spotlight;
  /** Keyed by board id. */
  timers: Timer;
  /** Keyed by board id. */
  voteRounds: VoteRound;
  /** Keyed by item id. */
  voteResults: VoteResult;
  /** This person's votes, while a round is open. */
  myVotes: Vote;
};
type Field = keyof Rows;

export type BoardData = {
  status: 'loading' | 'ready' | 'missing' | 'failed';
  /** Why the subscription failed. */
  error?: string;
  board: Board | undefined;
} & { readonly [F in Field]: ReadonlyMap<bigint, Rows[F]> };

// Board views have no primary key, so a changed row arrives as a delete and
// an insert, in either order. A delete only removes the row it names.
type Table<R> = {
  iter(): Iterable<R>;
  onInsert(cb: (ctx: EventContext, row: R) => void): void;
  removeOnInsert(cb: (ctx: EventContext, row: R) => void): void;
  onDelete(cb: (ctx: EventContext, row: R) => void): void;
  removeOnDelete(cb: (ctx: EventContext, row: R) => void): void;
};
type Spec<R> = {
  table: Table<R>;
  view: string;
  key: (row: R) => bigint;
  same: (a: R, b: R) => boolean;
};

const json = (value: unknown) =>
  JSON.stringify(value, (_k, v) => (typeof v === 'bigint' ? `${v}n` : v));
const equal = (a: unknown, b: unknown) => json(a) === json(b);

const specs = (conn: DbConnection): { [F in Field]: Spec<Rows[F]> } => ({
  items: {
    table: conn.db.boardItems,
    view: 'board_items',
    key: r => r.id,
    same: (a, b) => a.stamp === b.stamp,
  },
  points: {
    table: conn.db.boardStrokePoints,
    view: 'board_stroke_points',
    key: r => r.itemId,
    same: () => true,
  },
  images: {
    table: conn.db.boardImages,
    view: 'board_images',
    key: r => r.id,
    same: () => true,
  },
  links: {
    table: conn.db.boardLinks,
    view: 'board_links',
    key: r => r.id,
    same: equal,
  },
  people: {
    table: conn.db.boardPresence,
    view: 'board_presence',
    key: r => r.id,
    same: equal,
  },
  selection: {
    table: conn.db.boardSelection,
    view: 'board_selection',
    key: r => r.itemId,
    same: equal,
  },
  ink: {
    table: conn.db.boardInk,
    view: 'board_ink',
    key: r => r.id,
    same: equal,
  },
  bubbles: {
    table: conn.db.boardBubbles,
    view: 'board_bubbles',
    key: r => r.presenceId,
    same: equal,
  },
  spotlights: {
    table: conn.db.boardSpotlight,
    view: 'board_spotlight',
    key: r => r.boardId,
    same: equal,
  },
  timers: {
    table: conn.db.boardTimer,
    view: 'board_timer',
    key: r => r.boardId,
    same: equal,
  },
  voteRounds: {
    table: conn.db.boardVoteRound,
    view: 'board_vote_round',
    key: r => r.boardId,
    same: equal,
  },
  voteResults: {
    table: conn.db.boardVoteResults,
    view: 'board_vote_results',
    key: r => r.itemId,
    same: equal,
  },
  myVotes: {
    table: conn.db.myVotes,
    view: 'my_votes',
    key: r => r.id,
    same: equal,
  },
});

// A record, so a field missing here fails to compile.
const FIELDS = Object.keys({
  items: 0,
  points: 0,
  images: 0,
  links: 0,
  people: 0,
  selection: 0,
  ink: 0,
  bubbles: 0,
  spotlights: 0,
  timers: 0,
  voteRounds: 0,
  voteResults: 0,
  myVotes: 0,
} satisfies Record<Field, 0>) as Field[];

const empty = (): BoardData =>
  ({
    status: 'loading',
    board: undefined,
    ...Object.fromEntries(FIELDS.map(f => [f, new Map()])),
  }) as BoardData;

export type BoardDataStore = Store<BoardData> & { close(): void };

/**
 * Subscribes to one board's views. The cache holds rows from every board this
 * connection has looked at, so rows are kept only for this board.
 */
export const openBoard = (conn: DbConnection, code: string): BoardDataStore => {
  const store = createStore(empty());
  const all = specs(conn);
  let boardId: bigint | undefined;
  let draft: Partial<{ [F in Field]: Map<bigint, Rows[F]> }> = {};
  let queued = false;

  const flush = () => {
    queued = false;
    const changed = draft;
    draft = {};
    store.set(prev => ({ ...prev, ...changed }));
  };
  const edit = <F extends Field>(
    field: F,
    change: (rows: Map<bigint, Rows[F]>) => void
  ) => {
    const current = store.get()[field] as ReadonlyMap<bigint, Rows[F]>;
    const rows = (draft[field] ??= new Map(current) as never) as Map<
      bigint,
      Rows[F]
    >;
    change(rows);
    if (!queued) {
      queued = true;
      queueMicrotask(flush);
    }
  };

  const unhook: (() => void)[] = [];
  const hook = <F extends Field>(field: F) => {
    const { table, key, same } = all[field] as Spec<Rows[F]>;
    const onInsert = (_: EventContext, row: Rows[F]) => {
      if (row.boardId === boardId) edit(field, rows => rows.set(key(row), row));
    };
    const onDelete = (_: EventContext, row: Rows[F]) => {
      if (row.boardId !== boardId) return;
      edit(field, rows => {
        const current = rows.get(key(row));
        if (current && same(current, row)) rows.delete(key(row));
      });
    };
    table.onInsert(onInsert);
    table.onDelete(onDelete);
    unhook.push(() => {
      table.removeOnInsert(onInsert);
      table.removeOnDelete(onDelete);
    });
  };
  FIELDS.forEach(hook);

  // Runs on the first subscribe and again after every reconnect.
  const load = () => {
    const board = [...conn.db.boardByCode.iter()].find(b => b.code === code);
    boardId = board?.id;
    const next = {
      ...empty(),
      status: board ? 'ready' : 'missing',
      board,
    } as BoardData;
    for (const field of FIELDS) {
      const { table, key } = all[field] as Spec<Rows[Field]>;
      const rows = new Map<bigint, Rows[Field]>();
      for (const row of table.iter())
        if (row.boardId === boardId) rows.set(key(row), row);
      (next as Record<Field, unknown>)[field] = rows;
    }
    draft = {};
    store.set(next);
  };

  const quoted = `'${code}'`;
  const handle = conn
    .subscriptionBuilder()
    .onApplied(load)
    .onError(ctx =>
      store.set(prev => ({
        ...prev,
        status: 'failed',
        error: ctx.event?.message ?? 'Could not load the board',
      }))
    )
    .subscribe([
      `SELECT * FROM board_by_code(${quoted})`,
      ...FIELDS.map(f => `SELECT * FROM ${all[f].view}(${quoted})`),
    ]);

  return {
    ...store,
    close() {
      unhook.forEach(f => f());
      if (!handle.isEnded()) handle.unsubscribe();
    },
  };
};
