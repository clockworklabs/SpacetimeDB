import { ITEMS_PER_CHANGE, TEXT_LENGTH } from '../../spacetimedb/src/limits.ts';
import { NOTE_SIZE } from '../config.ts';
import type {
  Item,
  Link,
  PasteItem,
  PasteLink,
  StrokePoints,
} from '../module_bindings/types.ts';
import { bounds, boxAt, center, legalBox, type Point } from './geometry.ts';

const FORMAT = 'whiteboard/v1';

type Paste = { items: PasteItem[]; links: PasteLink[] };

const isItem = (item: PasteItem | null) =>
  typeof item?.kind?.tag === 'string' &&
  [item.x, item.y, item.width, item.height].every(Number.isFinite);
const isIndex = (n: number, length: number) =>
  Number.isInteger(n) && n >= 0 && n < length;
type Copied = Paste & { format: typeof FORMAT };

export const copyText = (
  items: readonly Item[],
  points: ReadonlyMap<bigint, StrokePoints>,
  links: Iterable<Link>
) => {
  const index = new Map(items.map((item, i) => [item.id, i]));
  const copied: Copied = {
    format: FORMAT,
    items: items.map(({ x, y, width, height, color, kind, id }) => {
      const p = points.get(id);
      return {
        x,
        y,
        width,
        height,
        color,
        kind,
        points: p && {
          baseWidth: p.baseWidth,
          baseHeight: p.baseHeight,
          points: p.points,
        },
      };
    }),
    links: [],
  };
  for (const link of links) {
    const from = index.get(link.fromItemId);
    const to = index.get(link.toItemId);
    if (from !== undefined && to !== undefined) copied.links.push({ from, to });
  }
  return JSON.stringify(copied, (_k, v) =>
    typeof v === 'bigint' ? v.toString() : v
  );
};

export const pasteFrom = (text: string, at: Point, color: number): Paste => {
  const nothing = { items: [], links: [] };
  let copied: Copied | undefined;
  try {
    // Picture ids are the only bigints in a copied item.
    const parsed = JSON.parse(text, (k, v) =>
      k === 'imageId' ? BigInt(v) : v
    ) as Copied;
    if (parsed?.format === FORMAT) {
      if (
        !Array.isArray(parsed.items) ||
        !Array.isArray(parsed.links) ||
        !parsed.items.every(isItem)
      )
        return nothing;
      copied = parsed;
    }
  } catch {
    // Not ours.
  }
  if (!copied) {
    const trimmed = text.trim().slice(0, TEXT_LENGTH);
    if (!trimmed) return nothing;
    const kind = { tag: 'Note' as const, value: { text: trimmed } };
    const note = { ...boxAt(at, NOTE_SIZE), color, kind, points: undefined };
    return { items: [note], links: [] };
  }
  const items = copied.items.slice(0, ITEMS_PER_CHANGE);
  const box = bounds(items);
  if (!box) return nothing;
  const from = center(box);
  const dx = Math.round(at.x - from.x);
  const dy = Math.round(at.y - from.y);
  return {
    items: items.map(item => ({
      ...item,
      ...legalBox({ ...item, x: item.x + dx, y: item.y + dy }),
    })),
    links: copied.links.filter(
      l => isIndex(l?.from, items.length) && isIndex(l?.to, items.length)
    ),
  };
};

export const keepOnly = (
  { items, links }: Paste,
  keep: (item: PasteItem) => boolean
) => {
  const index = new Map<number, number>();
  const kept = items.filter((item, i) => {
    if (!keep(item)) return false;
    index.set(i, index.size);
    return true;
  });
  return {
    items: kept,
    links: links.flatMap(l => {
      const from = index.get(l.from);
      const to = index.get(l.to);
      return from === undefined || to === undefined ? [] : [{ from, to }];
    }),
    dropped: items.length - kept.length,
  };
};
