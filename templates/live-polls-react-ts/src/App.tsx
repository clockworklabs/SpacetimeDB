import { useEffect, useRef, useState } from 'react';
import { useSpacetimeDB } from 'spacetimedb/react';
import { CODE_PATTERN } from '../spacetimedb/src/limits';
import { BookOpen, ChartColumn, MessagesSquare, QrCode, X } from 'lucide-react';
import { Lobby } from './Lobby';
import { Room } from './Room';

function Guide() {
  const guide = useRef<HTMLDialogElement>(null);
  return (
    <>
      <button className="guide" onClick={() => guide.current?.showModal()}>
        <BookOpen size={17} />
        How it works
      </button>
      <dialog
        ref={guide}
        className="dialog guide-dialog"
        aria-labelledby="guide-title"
      >
        <div className="dialog-header">
          <h2 id="guide-title">How Pulse works</h2>
          <button
            className="icon-button"
            aria-label="Close"
            onClick={() => guide.current?.close()}
          >
            <X />
          </button>
        </div>
        <h3>
          <QrCode /> Join a room
        </h3>
        <p>
          Enter a six-character code or scan the host’s QR code. To host, create
          a room and share its link. You can queue polls before anyone joins.
        </p>
        <h3>
          <ChartColumn /> Vote in a poll
        </h3>
        <p>
          Choose one answer. Change your vote until the timer ends or the host
          closes voting. If results are hidden, the host reveals them after
          voting ends.
        </p>
        <h3>
          <MessagesSquare /> Ask a question
        </h3>
        <p>
          Post anonymously or use the up arrow to support a question. Hosts can
          spotlight it on screen and mark it answered.
        </p>
      </dialog>
    </>
  );
}

const readCode = () => location.hash.slice(1).toUpperCase();

export function App() {
  const [code, setCode] = useState(readCode);
  const { isActive, connectionError } = useSpacetimeDB();
  useEffect(() => {
    const navigate = () => setCode(readCode());
    window.addEventListener('hashchange', navigate);
    return () => window.removeEventListener('hashchange', navigate);
  }, []);

  return (
    <div className="app">
      <header className="masthead wrap">
        <a className="brand" href="#" aria-label="Pulse home">
          <img width="35" height="35" src="/pulse.svg" alt="" />
          Pulse
        </a>
        <Guide />
        <span className={isActive ? 'status online' : 'status'} role="status">
          {isActive
            ? 'Connected'
            : connectionError
              ? 'Reconnecting…'
              : 'Connecting…'}
        </span>
      </header>
      {CODE_PATTERN.test(code) ? (
        <Room key={code} code={code} />
      ) : (
        <Lobby key={code} invalidLink={!!code} connected={isActive} />
      )}
      <footer className="wrap">
        <a href="https://spacetimedb.com" target="_blank" rel="noreferrer">
          Powered by <img width="23" height="21" alt="" src="/spacetime.svg" />
          <strong>Spacetime</strong>
        </a>
      </footer>
    </div>
  );
}
