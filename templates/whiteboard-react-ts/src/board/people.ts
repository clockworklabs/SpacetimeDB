import { useMemo } from 'react';
import { ME_COLOR, PERSON_COLORS } from '../config.ts';
import type { Presence } from '../module_bindings/types.ts';
import { useStore } from '../util/store.ts';
import type { Session } from './session.ts';

export type Person = Presence & { me: boolean; paint: string; initial: string };

/** The color a person is drawn in. This tab always sees itself in its own color. */
export const paintOf = (person: Presence | undefined, meId?: bigint) =>
  person && person.id === meId ? ME_COLOR : PERSON_COLORS[person?.color ?? 0];

/** Everyone on the board, this tab first, each with the color it is drawn in. */
export const usePeople = (s: Session): Person[] => {
  const people = useStore(s.data, d => d.people);
  const meId = useMeId(s);
  return useMemo(() => {
    return [...people.values()]
      .map(p => ({
        ...p,
        me: p.id === meId,
        paint: paintOf(p, meId),
        initial: [...p.name.trim()][0]?.toUpperCase() ?? '?',
      }))
      .sort((a, b) => Number(b.me) - Number(a.me) || (a.id < b.id ? -1 : 1));
  }, [people, meId]);
};

export const useMe = (s: Session) => useStore(s.data, d => s.me(d));

export const useMeId = (s: Session) => useStore(s.data, d => s.me(d)?.id);

export const useSpotlight = (s: Session) =>
  useStore(s.data, d => {
    for (const spot of d.spotlights.values()) return spot.presenceId;
    return undefined;
  });
