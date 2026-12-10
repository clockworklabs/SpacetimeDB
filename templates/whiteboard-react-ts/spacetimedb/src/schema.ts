import type { Infer } from 'spacetimedb';
import {
  schema,
  t,
  table,
  type InferSchema,
  type ReducerCtx,
} from 'spacetimedb/server';

export const ShapeType = t.enum('ShapeType', ['Rect', 'Ellipse']);

// New kinds go last: migrations accept new variants only at the end.
export const ItemKind = t.enum('ItemKind', {
  Note: t.object('NoteItem', { text: t.string() }),
  Shape: t.object('ShapeItem', { shape: ShapeType, text: t.string() }),
  Stroke: t.object('StrokeItem', { thickness: t.u8() }),
  Frame: t.object('FrameItem', { title: t.string() }),
  Sticker: t.object('StickerItem', { emoji: t.u8() }),
  Image: t.object('ImageItem', { imageId: t.u64() }),
});

export const StrokePoint = t.object('StrokePoint', {
  x: t.i32(),
  y: t.i32(),
  pressure: t.u8(),
});

const itemFields = () => ({
  x: t.i32(),
  y: t.i32(),
  width: t.i32(),
  height: t.i32(),
  z: t.u32(),
  color: t.u8(),
  stamp: t.u64(),
  kind: ItemKind,
});

const pointsFields = () => ({
  baseWidth: t.i32(),
  baseHeight: t.i32(),
  points: t.array(StrokePoint),
});

export const ItemData = t.object('ItemData', itemFields());
export const PointsData = t.object('PointsData', pointsFields());
const LinkData = t.object('LinkData', {
  id: t.u64(),
  fromItemId: t.u64(),
  toItemId: t.u64(),
});

const ItemChange = t.object('ItemChange', {
  id: t.u64(),
  before: t.option(
    t.object('ItemSnapshot', {
      item: ItemData,
      points: t.option(PointsData),
    })
  ),
  stampAfter: t.option(t.u64()),
});
const LinkChange = t.object('LinkChange', {
  link: LinkData,
  existedBefore: t.bool(),
});
export const Change = t.object('Change', {
  items: t.array(ItemChange),
  links: t.array(LinkChange),
});

export const HistoryStack = t.enum('HistoryStack', ['Undo', 'Redo']);
export const Merge = t.enum('Merge', {
  None: t.unit(),
  Typing: t.u64(),
  Erase: t.unit(),
  Nudge: t.unit(),
});

/** `x` and `y` are the pointer, or the center of the view for `View`. */
export const PointerAction = t.enum('PointerAction', {
  Move: t.unit(),
  Laser: t.unit(),
  React: t.u8(),
  Drag: t.object('DragDelta', { dx: t.i32(), dy: t.i32() }),
  Resize: t.object('ResizeBox', {
    x: t.i32(),
    y: t.i32(),
    width: t.i32(),
    height: t.i32(),
  }),
  View: t.object('ViewSize', { width: t.i32(), height: t.i32() }),
});

// Viewed by board members through `views.ts`: nothing private goes here.

export const board = table(
  { name: 'board' },
  {
    id: t.u64().primaryKey().autoInc(),
    code: t.string().unique(),
  }
);

export const item = table(
  { name: 'item' },
  {
    id: t.u64().primaryKey().autoInc(),
    boardId: t.u64().index('btree'),
    ...itemFields(),
  }
);

export const strokePoints = table(
  { name: 'stroke_points' },
  {
    itemId: t.u64().primaryKey(),
    boardId: t.u64().index('btree'),
    ...pointsFields(),
  }
);

// Kept when its item is deleted, so undo can bring the picture back. When
// the board's image caps are reached, rows no item uses are deleted.
export const image = table(
  { name: 'image' },
  {
    id: t.u64().primaryKey().autoInc(),
    boardId: t.u64().index('btree'),
    mime: t.string(),
    bytes: t.byteArray(),
  }
);

export const link = table(
  { name: 'link' },
  {
    id: t.u64().primaryKey().autoInc(),
    boardId: t.u64().index('btree'),
    fromItemId: t.u64().index('btree'),
    toItemId: t.u64().index('btree'),
  }
);

export const presence = table(
  { name: 'presence' },
  {
    id: t.u64().primaryKey().autoInc(),
    connectionId: t.connectionId().unique(),
    boardId: t.u64().index('btree'),
    name: t.string(),
    color: t.u8(),
    canUndo: t.bool(),
    canRedo: t.bool(),
    /** Whose view this tab follows, so that tab knows to send it. */
    following: t.option(t.u64()),
  }
);

export const selection = table(
  { name: 'selection' },
  {
    itemId: t.u64().primaryKey(),
    presenceId: t.u64().index('btree'),
    boardId: t.u64().index('btree'),
  }
);

export const ink = table(
  { name: 'ink' },
  {
    id: t.u64().primaryKey().autoInc(),
    boardId: t.u64().index('btree'),
    presenceId: t.u64().index('btree'),
    color: t.u8(),
    thickness: t.u8(),
    points: t.array(StrokePoint),
  }
);

export const bubble = table(
  { name: 'bubble' },
  {
    presenceId: t.u64().primaryKey(),
    boardId: t.u64().index('btree'),
    text: t.string(),
  }
);

export const spotlight = table(
  { name: 'spotlight' },
  {
    boardId: t.u64().primaryKey(),
    presenceId: t.u64().unique(),
  }
);

/** One countdown per board. `done` flips when the server's alarm rings. */
export const timer = table(
  { name: 'timer' },
  {
    boardId: t.u64().primaryKey(),
    endsAt: t.timestamp(),
    done: t.bool(),
  }
);

/** One voting round per board. Counts stay hidden until it closes. */
export const voteRound = table(
  { name: 'vote_round' },
  {
    boardId: t.u64().primaryKey(),
    votesEach: t.u8(),
    open: t.bool(),
  }
);

/** A closed round's count for one item. */
export const voteResult = table(
  { name: 'vote_result' },
  {
    itemId: t.u64().primaryKey(),
    boardId: t.u64().index('btree'),
    count: t.u32(),
  }
);

// Private: no view reads these, except `my_player` for the caller's own row.

export const player = table(
  { name: 'player' },
  {
    identity: t.identity().primaryKey(),
    name: t.string(),
    lastSeen: t.timestamp().index('btree'),
    lastBoardAt: t.timestamp(),
  }
);

// A person's votes, by identity, so a new tab can't vote again. Each
// person sees only their own, through `my_votes`.
export const vote = table(
  { name: 'vote' },
  {
    id: t.u64().primaryKey().autoInc(),
    boardId: t.u64().index('btree'),
    itemId: t.u64().index('btree'),
    identity: t.identity().index('btree'),
  }
);

export const presencePrivate = table(
  { name: 'presence_private' },
  {
    presenceId: t.u64().primaryKey(),
    boardId: t.u64(),
    identity: t.identity().index('btree'),
    lastActive: t.timestamp().index('btree'),
    lastChatAt: t.timestamp(),
    lastReactionAt: t.timestamp(),
  }
);

export const boardUsage = table(
  { name: 'board_usage' },
  {
    boardId: t.u64().primaryKey(),
    expiresAt: t.timestamp().index('btree'),
    items: t.u32(),
    links: t.u32(),
    strokePoints: t.u32(),
    images: t.u32(),
    imageBytes: t.u32(),
    topZ: t.u32(),
    stamp: t.u64(),
  }
);

// One undo or redo step. The change is apart, so reading a tab's steps
// doesn't decode every change.
export const history = table(
  { name: 'history' },
  {
    id: t.u64().primaryKey().autoInc(),
    presenceId: t.u64().index('btree'),
    stack: HistoryStack,
    bytes: t.u32(),
    merge: Merge,
    at: t.timestamp(),
  }
);

export const historyChange = table(
  { name: 'history_change' },
  {
    historyId: t.u64().primaryKey(),
    change: Change,
  }
);

export const sweepTimer = table(
  { name: 'sweep_timer' },
  {
    scheduledId: t.u64().primaryKey().autoInc(),
    scheduledAt: t.scheduleAt(),
  }
);

export const timerAlarm = table(
  { name: 'timer_alarm' },
  {
    scheduledId: t.u64().primaryKey().autoInc(),
    scheduledAt: t.scheduleAt(),
    boardId: t.u64().index('btree'),
  }
);

// Public and never stored: positions only, no content.
export const pointer = table(
  { name: 'pointer', public: true, event: true },
  {
    boardId: t.u64(),
    presenceId: t.u64(),
    x: t.i32(),
    y: t.i32(),
    action: PointerAction,
  }
);

const spacetimedb = schema({
  board,
  item,
  strokePoints,
  image,
  link,
  presence,
  selection,
  ink,
  bubble,
  spotlight,
  timer,
  voteRound,
  voteResult,
  player,
  vote,
  presencePrivate,
  boardUsage,
  history,
  historyChange,
  sweepTimer,
  timerAlarm,
  pointer,
});
export default spacetimedb;

export type Ctx = ReducerCtx<InferSchema<typeof spacetimedb>>;
export type Item = Infer<typeof item.rowType>;
export type ItemData = Infer<typeof ItemData>;
export type ItemKind = Infer<typeof ItemKind>;
export type ItemKindTag = ItemKind['tag'];
export type PointsData = Infer<typeof PointsData>;
export type StrokePoint = Infer<typeof StrokePoint>;
export type Link = Infer<typeof link.rowType>;
export type Presence = Infer<typeof presence.rowType>;
export type Player = Infer<typeof player.rowType>;
export type Change = Infer<typeof Change>;
export type Merge = Infer<typeof Merge>;
export type HistoryStack = Infer<typeof HistoryStack>['tag'];
export type HistoryStep = Infer<typeof history.rowType>;
export type PointerAction = Infer<typeof PointerAction>;
