import { SenderError } from 'spacetimedb/server';
import { handlerOf } from '../items';
import type { Box } from '../items/types';
import {
  COORD_LIMIT,
  ITEM_COLORS,
  ITEMS_PER_BOARD,
  LINKS_PER_BOARD,
  MAX_SIZE,
  MIN_SIZE,
  POINTS_PER_BOARD,
} from '../limits';
import type {
  Change,
  Ctx,
  Item,
  ItemData,
  ItemKind,
  Link,
  PointsData,
} from '../schema';
import { expiryOf } from './boards';

export type NewItem = Box & {
  color: number;
  kind: Item['kind'];
  points?: PointsData;
  /** Undo puts an item back with its old id, z and stamp. */
  id?: bigint;
  z?: number;
  stamp?: bigint;
};

const emptyChange = (): Change => ({ items: [], links: [] });

export const dataOf = ({
  id: _id,
  boardId: _boardId,
  ...data
}: Item): ItemData => data;

const checkBox = ({ x, y, width, height }: Box) => {
  const inRange = (v: number, min: number, max: number) =>
    Number.isInteger(v) && v >= min && v <= max;
  if (
    !inRange(x, -COORD_LIMIT, COORD_LIMIT) ||
    !inRange(y, -COORD_LIMIT, COORD_LIMIT)
  ) {
    throw new SenderError('Item is off the board');
  }
  if (
    !inRange(width, MIN_SIZE, MAX_SIZE) ||
    !inRange(height, MIN_SIZE, MAX_SIZE)
  ) {
    throw new SenderError('Item size is out of range');
  }
};

const checkColor = (color: number) => {
  if (!Number.isInteger(color) || color < 0 || color >= ITEM_COLORS) {
    throw new SenderError('Unknown color');
  }
};

/**
 * The only writer of items, stroke points and links. Keeps the board's
 * counters, stacking order and stamps, cascades deletes, and logs every write
 * as a `Change` that undo can reverse.
 */
class BoardWriter {
  readonly change = emptyChange();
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

  item(id: bigint): Item | undefined {
    const row = this.ctx.db.item.id.find(id);
    return row?.boardId === this.boardId ? row : undefined;
  }

  /** Whether an item of this kind could be written, such as on undo. */
  valid(kind: ItemKind, points: PointsData | undefined) {
    try {
      handlerOf(kind).validate(kind.value, points, this.#on);
      return true;
    } catch (error) {
      if (error instanceof SenderError) return false;
      throw error;
    }
  }

  add(next: NewItem): Item {
    const { points, ...data } = next;
    checkBox(data);
    checkColor(data.color);
    handlerOf(data.kind).validate(data.kind.value, points, this.#on);
    const usage = this.#usage;
    if (usage.items >= ITEMS_PER_BOARD) throw new SenderError('Board is full');
    const pointCount = points?.points.length ?? 0;
    if (usage.strokePoints + pointCount > POINTS_PER_BOARD) {
      throw new SenderError('Board has too much ink');
    }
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

  update(row: Item, next: Partial<ItemData>): Item {
    const updated = { ...row, ...next, stamp: next.stamp ?? this.#stamp() };
    checkBox(updated);
    checkColor(updated.color);
    if (next.kind) {
      if (next.kind.tag !== row.kind.tag)
        throw new SenderError('Kinds never change');
      const points = this.ctx.db.strokePoints.itemId.find(row.id) ?? undefined;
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

  /** Bring to the front of the stack. */
  raise(row: Item): Item {
    return this.update(row, { z: this.#usage.topZ + 1 });
  }

  remove(row: Item) {
    for (const l of this.linksOf(row.id)) this.unlink(l);
    const points = this.ctx.db.strokePoints.itemId.find(row.id);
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
    const { itemId: _i, boardId: _b, ...pointsData } = points ?? {};
    this.change.items.push({
      id: row.id,
      before: {
        item: dataOf(row),
        points: points ? (pointsData as PointsData) : undefined,
      },
      stampAfter: undefined,
    });
  }

  linksOf(itemId: bigint): Link[] {
    return [
      ...this.ctx.db.link.fromItemId.filter(itemId),
      ...this.ctx.db.link.toItemId.filter(itemId),
    ];
  }

  linkById(id: bigint): Link | undefined {
    const row = this.ctx.db.link.id.find(id);
    return row?.boardId === this.boardId ? row : undefined;
  }

  /** Two different items on this board, not yet joined either way. */
  canLink(fromItemId: bigint, toItemId: bigint): boolean {
    return (
      fromItemId !== toItemId &&
      !!this.item(fromItemId) &&
      !!this.item(toItemId) &&
      !this.linksOf(fromItemId).some(
        l => l.fromItemId === toItemId || l.toItemId === toItemId
      )
    );
  }

  link(fromItemId: bigint, toItemId: bigint, id = 0n): Link {
    if (!this.canLink(fromItemId, toItemId)) {
      throw new SenderError('An arrow joins two different items once');
    }
    if (this.#usage.links >= LINKS_PER_BOARD) {
      throw new SenderError('Board has too many arrows');
    }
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

/** Runs `edit` with a writer for the board and returns what it changed. */
export const editBoard = (
  ctx: Ctx,
  boardId: bigint,
  edit: (board: BoardWriter) => void
): Change => {
  const writer = new BoardWriter(ctx, boardId);
  edit(writer);
  writer.save();
  return writer.change;
};
