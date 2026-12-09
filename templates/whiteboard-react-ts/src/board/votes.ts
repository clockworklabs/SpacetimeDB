import { useMemo } from 'react';
import { useStore } from '../util/store.ts';
import type { Session } from './session.ts';

export const useVoteRound = (s: Session) =>
  useStore(s.data, d => d.voteRounds.values().next().value);

/** How many of this person's votes are on each item. */
export const useMyVotes = (s: Session) => {
  const votes = useStore(s.data, d => d.myVotes);
  return useMemo(() => {
    const counts = new Map<bigint, number>();
    for (const v of votes.values())
      counts.set(v.itemId, (counts.get(v.itemId) ?? 0) + 1);
    return counts;
  }, [votes]);
};
