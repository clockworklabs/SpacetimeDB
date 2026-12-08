import { useEffect, useRef, useState } from 'react';
import { usePeople } from '../board/people.ts';
import { useSession } from '../board/session.ts';
import { useStore } from '../util/store.ts';

/** Tells screen reader users who joined, who left and whom they follow. */
export const Announcer = () => {
  const s = useSession();
  const people = usePeople(s);
  const following = useStore(s.ui, u => u.following);
  const [message, setMessage] = useState('');
  const known = useRef<Map<bigint, string>>();

  useEffect(() => {
    const now = new Map(people.filter(p => !p.me).map(p => [p.id, p.name]));
    const before = known.current;
    known.current = now;
    if (!before) return;
    const joined = [...now]
      .filter(([id]) => !before.has(id))
      .map(([, name]) => `${name} joined`);
    const left = [...before]
      .filter(([id]) => !now.has(id))
      .map(([, name]) => `${name} left`);
    if (joined.length || left.length)
      setMessage([...joined, ...left].join('. '));
  }, [people]);

  const followedName = people.find(p => p.id === following)?.name;
  useEffect(() => {
    setMessage(followedName ? `Following ${followedName}` : '');
  }, [followedName]);

  return (
    <div className="sr-only" aria-live="polite">
      {message}
    </div>
  );
};
