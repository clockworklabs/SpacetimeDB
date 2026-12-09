import { useMemo } from 'react';
import { ITEMS_PER_CHANGE } from '../../spacetimedb/src/limits.ts';
import type { BoardData } from '../spacetime/boardData.ts';
import { useStore } from '../util/store.ts';
import { useMeId } from './people.ts';
import type { Session } from './session.ts';

/** The items asked for while that is in flight, else the ones held. */
const mine = (
  asked: readonly bigint[] | undefined,
  selection: BoardData['selection'],
  meId: bigint | undefined
) => {
  if (asked) return [...asked];
  const ids: bigint[] = [];
  for (const sel of selection.values()) {
    if (sel.presenceId === meId) ids.push(sel.itemId);
  }
  return ids;
};

export const selectionOf = (s: Session): bigint[] =>
  mine(s.ui.get().selecting, s.data.get().selection, s.me()?.id);

export const useSelection = (s: Session) => {
  const asked = useStore(s.ui, u => u.selecting);
  const selection = useStore(s.data, d => d.selection);
  const meId = useMeId(s);
  return useMemo(() => mine(asked, selection, meId), [asked, selection, meId]);
};

/** Who else holds an item, if anyone. */
export const holderOf = (s: Session, itemId: bigint) => {
  const holder = s.data.get().selection.get(itemId)?.presenceId;
  return holder === undefined || holder === s.me()?.id
    ? undefined
    : s.data.get().people.get(holder);
};

export const select = async (s: Session, ids: readonly bigint[]) => {
  if (ids.length > ITEMS_PER_CHANGE)
    s.ui.notify(`Selected the first ${ITEMS_PER_CHANGE} items`);
  const asked = ids.slice(0, ITEMS_PER_CHANGE);
  s.ui.patch({ selecting: asked, link: undefined });
  await s.call('selectItems', { itemIds: [...asked] });
  if (s.ui.get().selecting === asked) s.ui.patch({ selecting: undefined });
};

/** Selects every item nobody else holds. */
export const selectAll = (s: Session) =>
  select(
    s,
    [...s.data.get().items.keys()].filter(id => !holderOf(s, id))
  );
