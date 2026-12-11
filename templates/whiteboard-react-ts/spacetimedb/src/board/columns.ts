import { SenderError } from 'spacetimedb/server';
import type { Box } from '../items/types';
import { MAX_SIZE } from '../limits';
import type { Item, ItemData } from '../schema';
import { centerOf, columnOf, contains, stackLayout } from '../stack';
import type { BoardWriter } from './store';

const boxOf = ({ x, y, width, height }: Box): Box => ({ x, y, width, height });
const sameBox = (a: Box, b: Box) =>
  a.x === b.x && a.y === b.y && a.width === b.width && a.height === b.height;

const isCard = (kind: Item['kind']) => kind.tag === 'Note';
const isColumn = (kind: Item['kind']) =>
  kind.tag === 'Frame' && kind.value.column;

/**
 * Restacks the columns this edit moved notes into or out of, and columns it
 * moved or resized. Runs after the edit's own writes, so one undo restores
 * the column too.
 */
export const restack = (board: BoardWriter) => {
  const was = new Map<bigint, ItemData | undefined>();
  for (const { id, before } of board.change.items)
    if (!was.has(id)) was.set(id, before?.item);

  const moved: { id: bigint; boxes: Box[]; column: boolean }[] = [];
  for (const [id, before] of was) {
    const now = board.item(id);
    const kind = (now ?? before)!.kind;
    if (!isCard(kind) && !isColumn(kind)) continue;
    if (before && now && sameBox(before, now)) continue;
    const boxes = [before, now].flatMap(b => (b ? [boxOf(b)] : []));
    moved.push({ id, boxes, column: isColumn(kind) });
  }
  if (!moved.length) return;

  // A moved or resized column keeps the cards it had, and grows to fit them.
  const columns: { id: bigint; z: number; box: Box; row: Item }[] = [];
  const cards: Item[] = [];
  for (const row of board.items()) {
    if (isColumn(row.kind)) {
      const before = was.get(row.id);
      for (const box of before ? [row, before] : [row])
        columns.push({ id: row.id, z: row.z, box: boxOf(box), row });
    } else if (isCard(row.kind)) cards.push(row);
  }

  const touched = new Map<bigint, Item>();
  for (const c of columns)
    if (
      moved.some(m =>
        m.column
          ? m.id === c.id
          : m.boxes.some(b => contains(c.box, centerOf(b)))
      )
    )
      touched.set(c.id, c.row);
  const members = new Map<bigint, Item[]>();
  for (const card of cards) {
    const column = columnOf(columns, card);
    if (!column || !touched.has(column.id)) continue;
    const list = members.get(column.id) ?? [];
    list.push(card);
    members.set(column.id, list);
  }

  for (const column of touched.values()) {
    const list = members.get(column.id) ?? [];
    const { slots, height } = stackLayout(
      boxOf(column),
      list.map(card => ({ id: card.id, box: boxOf(card) }))
    );
    if (height > MAX_SIZE) throw new SenderError('Column is full');
    if (height !== column.height) board.update(column, { height });
    for (const card of list) {
      const slot = slots.get(card.id)!;
      if (!sameBox(slot, card)) board.update(card, slot);
    }
  }
};
