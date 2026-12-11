import { SenderError } from 'spacetimedb/server';
import { handlerOf } from '../items';
import { knownColor } from '../items/checks';
import type { Box } from '../items/types';
import {
  COORD_LIMIT,
  ITEMS_PER_BOARD,
  LINKS_PER_BOARD,
  MAX_SIZE,
  MIN_SIZE,
  POINTS_PER_BOARD,
} from '../limits';
import type { Change, Ctx, Item, ItemData, Link, PointsData } from '../schema';
import { expiryOf } from './boards';
import { restack } from './columns';

export type NewItem = Box & {
  color: number;
  kind: Item['kind'];
  points?: PointsData;
  /** Undo puts an item back with its old id, z and stamp. */
  id?: bigint;
  z?: number;
  stamp?: bigint;
};

const dataOf = ({ id: _id, boardId: _boardId, ...data }: Item): ItemData =>
  data;

export const json = (value: unknown) =>
  JSON.stringify(value, (_k, v) => (typeof v === 'bigint' ? v.toString() : v));

export const pointsOf = (ctx: Ctx, itemId: bigint) => {
  const row = ctx.db.strokePoints.itemId.find(itemId);
  if (!row) return undefined;
  const { itemId: _itemId, boardId: _boardId, ...points } = row;
  return points;
};

const inRange = (v: number, min: number, max: number) =>
  Number.isInteger(v) && v >= min && v <= max;

export const withinCoordLimit = (v: number) =>
  inRange(v, -COORD_LIMIT, COORD_LIMIT);

const checkBox = ({ x, y, width, height }: Box) => {
  if (!withinCoordLimit(x) || !withinCoordLimit(y))
    throw new SenderError('Item is off the board');
  if (
    !inRange(width, MIN_SIZE, MAX_SIZE) ||
    !inRange(height, MIN_SIZE, MAX_SIZE)
  )
    throw new SenderError('Item size is out of range');
};

const checkColor = (color: number) => {
  if (!knownColor(color)) throw new SenderError('Unknown color');
};

/**
 * The only writer of items, stroke points and links. Keeps the board's
 * counters, stacking order and stamps, cascades deletes, and logs every write
 * as a `Change` that undo can reverse.
 */
class BoardWriter {
  readonly change: Change = { items: [], links: [] };
  #usage;

  constructor(
    private ctx: Ctx,
    readonly boardId: bigint
  ) {
    const usage = ctx.db.boardUsage.boardId.find(boardId);
    if (!usage) throw new SenderError('No such board');
    this.#usage = usage;
  }

  get #on() {
    return { ctx: this.ctx, boardId: this.boardId };
  }

  #stamp() {
    this.#usage.stamp += 1n;
    return this.#usage.stamp;
  }

  item(id: bigint) {
    const row = this.ctx.db.item.id.find(id);
    return row?.boardId === this.boardId ? row : undefined;
  }

  items() {
    return this.ctx.db.item.boardId.filter(this.boardId);
  }

  #checkAdd({ points, ...data }: NewItem) {
    checkBox(data);
    checkColor(data.color);
    handlerOf(data.kind).validate(data.kind.value, points, this.#on);
    if (this.#usage.items >= ITEMS_PER_BOARD)
      throw new SenderError('Board is full');
    const pointCount = points?.points.length ?? 0;
    if (this.#usage.strokePoints + pointCount > POINTS_PER_BOARD)
      throw new SenderError('Board has too much ink');
  }

  canAdd(next: NewItem) {
    try {
      this.#checkAdd(next);
      return true;
    } catch (error) {
      if (error instanceof SenderError) return false;
      throw error;
    }
  }

  add(next: NewItem) {
    this.#checkAdd(next);
    const { points, ...data } = next;
    const usage = this.#usage;
    const pointCount = points?.points.length ?? 0;
    const z = data.z ?? usage.topZ + 1;
    usage.topZ = Math.max(usage.topZ, z);
    const row = this.ctx.db.item.insert({
      ...data,
      id: data.id ?? 0n,
      boardId: this.boardId,
      z,
      stamp: data.stamp ?? this.#stamp(),
    });
    if (points) {
      this.ctx.db.strokePoints.insert({
        itemId: row.id,
        boardId: this.boardId,
        ...points,
      });
    }
    usage.items += 1;
    usage.strokePoints += pointCount;
    this.change.items.push({
      id: row.id,
      before: undefined,
      stampAfter: row.stamp,
    });
    return row;
  }

  update(row: Item, next: Partial<ItemData>) {
    const updated = { ...row, ...next, stamp: next.stamp ?? this.#stamp() };
    checkBox(updated);
    checkColor(updated.color);
    if (next.kind) {
      if (next.kind.tag !== row.kind.tag)
        throw new SenderError('Kinds never change');
      const points = pointsOf(this.ctx, row.id);
      handlerOf(next.kind).validate(next.kind.value, points, this.#on);
    }
    this.#usage.topZ = Math.max(this.#usage.topZ, updated.z);
    this.ctx.db.item.id.update(updated);
    this.change.items.push({
      id: row.id,
      before: { item: dataOf(row), points: undefined },
      stampAfter: updated.stamp,
    });
    return updated;
  }

  raise(row: Item) {
    return this.update(row, { z: this.#usage.topZ + 1 });
  }

  remove(row: Item) {
    for (const l of this.linksOf(row.id)) this.unlink(l);
    const points = pointsOf(this.ctx, row.id);
    if (points) {
      this.ctx.db.strokePoints.itemId.delete(row.id);
      this.#usage.strokePoints -= points.points.length;
    }
    this.ctx.db.selection.itemId.delete(row.id);
    // Undo brings an item back without its votes.
    this.ctx.db.vote.itemId.delete(row.id);
    this.ctx.db.voteResult.itemId.delete(row.id);
    this.ctx.db.item.id.delete(row.id);
    this.#usage.items -= 1;
    this.change.items.push({
      id: row.id,
      before: { item: dataOf(row), points },
      stampAfter: undefined,
    });
  }

  linksOf(itemId: bigint) {
    return [
      ...this.ctx.db.link.fromItemId.filter(itemId),
      ...this.ctx.db.link.toItemId.filter(itemId),
    ];
  }

  linkById(id: bigint) {
    const row = this.ctx.db.link.id.find(id);
    return row?.boardId === this.boardId ? row : undefined;
  }

  canLink(fromItemId: bigint, toItemId: bigint) {
    return (
      fromItemId !== toItemId &&
      !!this.item(fromItemId) &&
      !!this.item(toItemId) &&
      !this.linksOf(fromItemId).some(
        l => l.fromItemId === toItemId || l.toItemId === toItemId
      )
    );
  }

  hasRoomForLink() {
    return this.#usage.links < LINKS_PER_BOARD;
  }

  link(fromItemId: bigint, toItemId: bigint, id = 0n) {
    if (!this.canLink(fromItemId, toItemId))
      throw new SenderError('An arrow joins two different items once');
    if (!this.hasRoomForLink())
      throw new SenderError('Board has too many arrows');
    const row = this.ctx.db.link.insert({
      id,
      boardId: this.boardId,
      fromItemId,
      toItemId,
    });
    this.#usage.links += 1;
    this.change.links.push({ link: linkData(row), existedBefore: false });
    return row;
  }

  unlink(row: Link) {
    this.ctx.db.link.id.delete(row.id);
    this.#usage.links -= 1;
    this.change.links.push({ link: linkData(row), existedBefore: true });
  }

  /** Forgets writes that left an item as it was, stamp included. */
  dropNoOps() {
    const first = new Map<bigint, ItemData | undefined>();
    for (const { id, before } of this.change.items)
      if (!first.has(id)) first.set(id, before?.item);
    const same = new Set<bigint>();
    for (const [id, was] of first) {
      const now = this.item(id);
      if (
        !was ||
        !now ||
        json({ ...dataOf(now), stamp: was.stamp }) !== json(was)
      )
        continue;
      this.ctx.db.item.id.update({ ...now, stamp: was.stamp });
      same.add(id);
    }
    if (same.size)
      this.change.items = this.change.items.filter(c => !same.has(c.id));
  }

  save() {
    this.#usage.expiresAt = expiryOf(this.ctx, this.#usage);
    this.ctx.db.boardUsage.boardId.update(this.#usage);
  }
}

const linkData = ({ id, fromItemId, toItemId }: Link) => ({
  id,
  fromItemId,
  toItemId,
});

export type { BoardWriter };

export const editBoard = (
  ctx: Ctx,
  boardId: bigint,
  edit: (board: BoardWriter) => void
) => {
  const writer = new BoardWriter(ctx, boardId);
  edit(writer);
  restack(writer);
  writer.dropNoOps();
  writer.save();
  return writer.change;
};

/** Arrows name their ends by index into `items`. Returns the copies' ids. */
export const copyItems = (
  board: BoardWriter,
  items: (Box & Pick<NewItem, 'color' | 'kind' | 'points'>)[],
  links: { from: number; to: number }[]
) => {
  const ids = items.map(
    ({ x, y, width, height, color, kind, points }) =>
      board.add({ x, y, width, height, color, kind, points }).id
  );
  for (const { from, to } of links) {
    if (ids[from] === undefined || ids[to] === undefined)
      throw new SenderError('Arrow end is missing');
    board.link(ids[from], ids[to]);
  }
  return ids;
};
