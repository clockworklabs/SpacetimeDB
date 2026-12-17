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
import { createStore } from '../util/store.ts';

type Rows = {
  items: Item;
  points: StrokePoints;
  images: Image;
  links: Link;
  people: Presence;
  selection: Selection;
  ink: Ink;
  bubbles: Bubble;
  spotlights: Spotlight;
  timers: Timer;
  voteRounds: VoteRound;
  voteResults: VoteResult;
  /** This person's votes, while a round is open. */
  myVotes: Vote;
};
type Field = keyof Rows;

export type BoardData = {
  status: 'loading' | 'ready' | 'missing' | 'failed';
  error?: string;
  board: Board | undefined;
} & { readonly [F in Field]: ReadonlyMap<bigint, Rows[F]> };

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
const always = () => true;

// Board views have no primary key, so a changed row arrives as a delete and
// an insert, in either order. `same` tells whether a delete names the row held.
const spec = <R>(
  table: Table<R>,
  view: string,
  key: (row: R) => bigint,
  same: (a: R, b: R) => boolean = equal
): Spec<R> => ({ table, view, key, same });

const specs = ({ db }: DbConnection): { [F in Field]: Spec<Rows[F]> } => ({
  items: spec(
    db.boardItems,
    'board_items',
    r => r.id,
    (a, b) => a.stamp === b.stamp
  ),
  points: spec(
    db.boardStrokePoints,
    'board_stroke_points',
    r => r.itemId,
    always
  ),
  images: spec(db.boardImages, 'board_images', r => r.id, always),
  links: spec(db.boardLinks, 'board_links', r => r.id),
  people: spec(db.boardPresence, 'board_presence', r => r.id),
  selection: spec(db.boardSelection, 'board_selection', r => r.itemId),
  ink: spec(db.boardInk, 'board_ink', r => r.id, always),
  bubbles: spec(db.boardBubbles, 'board_bubbles', r => r.presenceId),
  spotlights: spec(db.boardSpotlight, 'board_spotlight', r => r.boardId),
  timers: spec(db.boardTimer, 'board_timer', r => r.boardId),
  voteRounds: spec(db.boardVoteRound, 'board_vote_round', r => r.boardId),
  voteResults: spec(db.boardVoteResults, 'board_vote_results', r => r.itemId),
  myVotes: spec(db.myVotes, 'my_votes', r => r.id),
});

/**
 * The client cache holds rows from every board this connection has opened, so
 * keep only this board's.
 */
export const openBoard = (conn: DbConnection, code: string) => {
  const all = specs(conn);
  const fields = Object.keys(all) as Field[];
  let boardId: bigint | undefined;

  const snapshot = (status: BoardData['status'], board?: Board) => {
    const data: Record<string, unknown> = { status, board };
    for (const field of fields) {
      const { table, key } = all[field] as Spec<Rows[Field]>;
      const rows = new Map<bigint, Rows[Field]>();
      for (const row of table.iter())
        if (row.boardId === boardId) rows.set(key(row), row);
      data[field] = rows;
    }
    return data as BoardData;
  };
  const store = createStore(snapshot('loading'));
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
    change((draft[field] ??= new Map(current) as never));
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
  fields.forEach(hook);

  // Runs on the first subscribe and again after every reconnect.
  const load = () => {
    const board = [...conn.db.boardByCode.iter()].find(b => b.code === code);
    boardId = board?.id;
    draft = {};
    store.set(snapshot(board ? 'ready' : 'missing', board));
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
      ...fields.map(f => `SELECT * FROM ${all[f].view}(${quoted})`),
    ]);

  return {
    ...store,
    close() {
      unhook.forEach(f => f());
      if (!handle.isEnded()) handle.unsubscribe();
    },
  };
};
