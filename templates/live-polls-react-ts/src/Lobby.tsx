import { useRef, useState, type FormEvent } from 'react';
import { ArrowRight, ChartColumn, Hash, Plus, X } from 'lucide-react';
import { useReducer } from 'spacetimedb/react';
import {
  CODE_PATTERN,
  ROOM_RETENTION_DAYS,
  TITLE_LIMIT,
} from '../spacetimedb/src/limits';
import { Results } from './panels/Results';
import { reducers } from './module_bindings';

function DemoPoll() {
  const [choice, setChoice] = useState<number>();
  const counts = [12, 7, 5];
  if (choice !== undefined) counts[choice]++;
  return (
    <section className="demo" aria-label="Demo poll">
      <div className="eyebrow">
        <ChartColumn size={16} /> Demo poll{' '}
        <span>{choice === undefined ? 'Try a vote' : 'Vote recorded'}</span>
      </div>
      <h2>Where should we land?</h2>
      <Results
        poll={{
          options: ['The Moon', 'Mars', 'Europa'],
          counts,
          open: true,
          hidden: false,
        }}
        selected={choice}
        onVote={setChoice}
      />
    </section>
  );
}

function newCode() {
  // 32 symbols, with ambiguous characters omitted.
  const alphabet = 'ABCDEFGHJKLMNPQRSTUVWXYZ23456789';
  return Array.from(
    crypto.getRandomValues(new Uint8Array(6)),
    byte => alphabet[byte % alphabet.length]
  ).join('');
}

export function Lobby({
  connected,
  invalidLink,
}: {
  connected: boolean;
  invalidLink: boolean;
}) {
  const createRoom = useReducer(reducers.createRoom);
  const dialog = useRef<HTMLDialogElement>(null);
  const [code, setCode] = useState('');
  const [title, setTitle] = useState('');
  const [busy, setBusy] = useState(false);
  const [joinError, setJoinError] = useState(
    invalidLink ? 'Invalid room link. Check the code and try again.' : ''
  );
  const [error, setError] = useState('');

  const join = (event: FormEvent) => {
    event.preventDefault();
    if (!CODE_PATTERN.test(code)) {
      setJoinError('Enter six letters or digits. Codes exclude I, O, 0 and 1.');
      return;
    }
    location.hash = code;
  };

  const create = async (event: FormEvent) => {
    event.preventDefault();
    const code = newCode();
    setBusy(true);
    setError('');
    try {
      await createRoom({ code, title: title.trim() });
      location.hash = code;
    } catch (err) {
      setError(
        err instanceof Error ? err.message : 'Could not create the room.'
      );
    } finally {
      setBusy(false);
    }
  };

  return (
    <main className="lobby wrap">
      <div className="intro">
        <h1>
          Live polls
          <br />
          <span>&amp;</span> Q&amp;A
        </h1>
        <p>
          Let everyone vote, ask anonymous questions and see the results in real
          time.
        </p>
        <div className="entry">
          <button
            className="button primary start"
            onClick={() => dialog.current?.showModal()}
          >
            <Plus size={21} /> Create a room
          </button>
          <div className="divider eyebrow">or join with a code</div>
          <form className="join" onSubmit={join}>
            <Hash size={18} />
            <input
              aria-label="Room code"
              placeholder="Room code"
              autoComplete="off"
              autoCapitalize="characters"
              enterKeyHint="go"
              spellCheck={false}
              value={code}
              onChange={e => {
                setCode(e.target.value.replace(/[\s-]/g, '').toUpperCase());
                setJoinError('');
              }}
              maxLength={12}
              required
            />
            <button className="button" disabled={!connected}>
              Join <ArrowRight size={18} />
            </button>
          </form>
          {joinError && (
            <p className="error" role="alert">
              {joinError}
            </p>
          )}
        </div>
      </div>
      <div className="preview">
        <img className="observatory" src="/observatory.svg" alt="" />
        <DemoPoll />
      </div>
      <dialog
        className="dialog"
        ref={dialog}
        aria-labelledby="room-title"
        onClose={() => setError('')}
      >
        <form onSubmit={create} className="create-form">
          <div className="dialog-header">
            <h2 id="room-title">Create a room</h2>
            <button
              type="button"
              className="icon-button"
              aria-label="Close"
              onClick={() => dialog.current?.close()}
            >
              <X />
            </button>
          </div>
          <label>
            Room name
            <input
              autoFocus
              value={title}
              onChange={e => setTitle(e.target.value)}
              required
              maxLength={TITLE_LIMIT}
              placeholder="e.g. Design meetup"
            />
          </label>
          <small>
            Rooms and their data are deleted after {ROOM_RETENTION_DAYS} days
            with no participants.
          </small>
          {error && (
            <p role="alert" className="error">
              {error}
            </p>
          )}
          <button
            className="button primary"
            disabled={!connected || !title.trim() || busy}
          >
            {busy ? 'Creating…' : 'Create room'} <ArrowRight size={18} />
          </button>
        </form>
      </dialog>
    </main>
  );
}
