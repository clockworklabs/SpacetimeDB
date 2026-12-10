import { useEffect, useRef, useState } from 'react';
import { usePeople } from '../board/people.ts';
import { useSession } from '../board/session.ts';
import { useStore } from '../util/store.ts';

/** Tells screen reader users who joins and leaves, whom they follow, and when the connection drops. */
export const Announcer = () => {
  const s = useSession();
  const people = usePeople(s);
  const following = useStore(s.ui, u => u.following);
  const ready = useStore(s.data, d => d.status === 'ready');
  const online = useStore(s.online);
  const [message, setMessage] = useState('');
  const known = useRef<Map<bigint, string>>();
  const wasOnline = useRef(online);

  // Waits for the board, so those already on it aren't announced.
  useEffect(() => {
    if (!ready) return;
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
  }, [people, ready]);

  const followedName = people.find(p => p.id === following)?.name;
  useEffect(() => {
    // Clears the line on Stop, so following the same person again is heard.
    if (followedName) setMessage(`Following ${followedName}`);
    else setMessage(m => (m.startsWith('Following ') ? '' : m));
  }, [followedName]);

  useEffect(() => {
    const was = wasOnline.current;
    wasOnline.current = online;
    if (ready && was !== online)
      setMessage(online ? 'Back online' : 'Offline, reconnecting');
  }, [ready, online]);

  return (
    <div className="sr-only" aria-live="polite">
      {message}
    </div>
  );
};
