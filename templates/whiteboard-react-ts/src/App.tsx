import { useCallback, useEffect, useState } from 'react';
import { useSpacetimeDB, useTable } from 'spacetimedb/react';
import { Board } from './board/Board.tsx';
import { tables } from './module_bindings/index.ts';
import { Join } from './screens/Join.tsx';
import { isCode, readCode } from './util/codes.ts';

/** The board code lives in the address, so a link opens the board. */
const hashCode = () => readCode(window.location.hash.slice(1));

export const App = () => {
  const { isActive } = useSpacetimeDB();
  const [[player], playerReady] = useTable(tables.myPlayer);
  const [code, setCode] = useState(hashCode);
  const [error, setError] = useState('');
  // A board stays open through a reconnect, while the player row reloads.
  const [named, setNamed] = useState(false);

  useEffect(() => {
    if (player) setNamed(true);
  }, [player]);

  useEffect(() => {
    const read = () => setCode(hashCode());
    window.addEventListener('hashchange', read);
    return () => window.removeEventListener('hashchange', read);
  }, []);

  const open = useCallback((next: string) => {
    setError('');
    window.location.hash = next;
  }, []);

  const leave = useCallback((reason?: string) => {
    setError(reason ?? '');
    history.pushState(
      null,
      '',
      window.location.pathname + window.location.search
    );
    setCode('');
  }, []);

  if (named && isCode(code)) return <Board code={code} onLeave={leave} />;
  return (
    <Join
      connected={isActive && playerReady}
      savedName={player?.name}
      initialCode={code}
      initialError={error}
      onOpen={open}
    />
  );
};
