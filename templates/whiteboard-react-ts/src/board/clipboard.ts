import { ITEMS_PER_CHANGE, TEXT_LENGTH } from '../../spacetimedb/src/limits.ts';
import { NOTE_SIZE } from '../config.ts';
import type {
  Item,
  Link,
  PasteItem,
  PasteLink,
  StrokePoints,
} from '../module_bindings/types.ts';
import { bounds, boxAround, center, legalBox, type Point } from './geometry.ts';

const FORMAT = 'whiteboard/v1';

type Copied = { format: typeof FORMAT; items: PasteItem[]; links: PasteLink[] };

const json = (value: unknown) =>
  JSON.stringify(value, (_k, v) => (typeof v === 'bigint' ? v.toString() : v));

/** Text for the clipboard holding items and the arrows among them. */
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
  return json(copied);
};

/**
 * What to paste for clipboard text, centered on `at`. Plain text becomes a
 * note; anything unreadable pastes nothing.
 */
export const pasteFrom = (
  text: string,
  at: Point,
  color: number
): { items: PasteItem[]; links: PasteLink[] } => {
  const nothing = { items: [], links: [] };
  let copied: Copied | undefined;
  try {
    // Picture ids are the only bigints in a copied item.
    const parsed = JSON.parse(text, (k, v) =>
      k === 'imageId' ? BigInt(v) : v
    ) as Copied;
    if (parsed?.format === FORMAT) {
      if (!Array.isArray(parsed.items) || !Array.isArray(parsed.links))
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
    return {
      items: [
        {
          ...legalBox(boxAround(at, NOTE_SIZE)),
          color,
          kind,
          points: undefined,
        },
      ],
      links: [],
    };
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
      l => l.from < items.length && l.to < items.length
    ),
  };
};

/** The pasted items `keep` accepts, with the arrows between them. */
export const keepOnly = (
  { items, links }: { items: PasteItem[]; links: PasteLink[] },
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
