import { useState } from 'react';

// Which way a hull last moved: 'hit' when it dropped, 'mend' when it rose.
// The two get different animations.
export function useHullChange(hull: number) {
  const [last, setLast] = useState<{ hull: number; change?: 'hit' | 'mend' }>({
    hull,
  });
  if (last.hull !== hull) {
    setLast({ hull, change: hull < last.hull ? 'hit' : 'mend' });
  }
  return last.change;
}
