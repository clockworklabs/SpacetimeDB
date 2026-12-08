import { NOTE_SIZE } from '../config.ts';
import type { Item } from '../module_bindings/types.ts';
import type { Box } from './geometry.ts';
import type { Session } from './session.ts';

const GAP = 24;
const WAIT_MS = 3000;

const newest = (s: Session) => {
  let max = 0n;
  for (const id of s.data.get().items.keys()) if (id > max) max = id;
  return max;
};

/** The item this tab selected after `after`, once its row arrives. */
const selectedAfter = (s: Session, after: bigint) =>
  new Promise<bigint | undefined>(resolve => {
    const find = () => {
      const me = s.me()?.id;
      for (const sel of s.data.get().selection.values()) {
        if (sel.presenceId === me && sel.itemId > after) return sel.itemId;
      }
      return undefined;
    };
    const done = (id: bigint | undefined) => {
      unsubscribe();
      clearTimeout(timer);
      resolve(id);
    };
    const unsubscribe = s.data.subscribe(() => {
      const id = find();
      if (id !== undefined) done(id);
    });
    const timer = setTimeout(() => done(undefined), WAIT_MS);
    const now = find();
    if (now !== undefined) done(now);
  });

/** Adds an item and opens its text for typing. */
export const addAndEdit = async (s: Session, add: () => Promise<boolean>) => {
  const before = newest(s);
  if (!(await add())) return;
  const id = await selectedAfter(s, before);
  if (id !== undefined) s.ui.patch({ editing: id, tool: 'select' });
};

export const addNote = (s: Session, box: Box, color: number) =>
  addAndEdit(s, () => s.call('addNote', { ...box, color, text: '' }));

/** Starts a note beside `from`: to the right, or below when `below`. */
export const nextNote = (s: Session, from: Item, below: boolean) =>
  addNote(
    s,
    {
      x: below ? from.x : from.x + from.width + GAP,
      y: below ? from.y + from.height + GAP : from.y,
      ...NOTE_SIZE,
    },
    from.color
  );
