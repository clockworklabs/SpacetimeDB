import { useEffect, useState, type FormEvent } from 'react';
import { useReducer } from 'spacetimedb/react';
import { NAME_LENGTH } from '../../spacetimedb/src/limits.ts';
import { STARTERS } from '../config.ts';
import { reducers } from '../module_bindings/index.ts';
import { CODE_LENGTH, isCode, newCode, readCode } from '../util/codes.ts';

const messageOf = (error: unknown) =>
  error instanceof Error ? error.message : 'The request failed';

/** Picks a name, then starts a board or joins one by code. */
export const Join = ({
  connected,
  savedName,
  initialCode,
  initialError,
  onOpen,
}: {
  connected: boolean;
  savedName: string | undefined;
  initialCode: string;
  initialError: string;
  onOpen: (code: string) => void;
}) => {
  const setName = useReducer(reducers.setName);
  const createBoard = useReducer(reducers.createBoard);
  const [name, setNameText] = useState(savedName ?? '');
  const [code, setCode] = useState(initialCode);
  const [error, setError] = useState(initialError);
  const [busy, setBusy] = useState(false);
  const [starter, setStarter] = useState(0);

  // The saved name arrives after the first render.
  useEffect(() => {
    if (savedName) setNameText(typed => typed || savedName);
  }, [savedName]);

  const run = async (action: () => Promise<string>) => {
    setBusy(true);
    setError('');
    try {
      const trimmed = name.trim();
      if (trimmed !== savedName) await setName({ name: trimmed });
      onOpen(await action());
    } catch (caught) {
      setError(messageOf(caught));
    } finally {
      setBusy(false);
    }
  };

  const start = () =>
    run(async () => {
      const next = newCode();
      await createBoard({ code: next, starter });
      return next;
    });

  const join = (e: FormEvent) => {
    e.preventDefault();
    const next = readCode(code);
    if (!isCode(next)) return setError(`No board ${next || 'code'}`);
    void run(async () => next);
  };

  const ready = connected && name.trim() !== '' && !busy;
  return (
    <main className="join">
      <h1 className="title">Whiteboard</h1>
      <form className="panel join-card" onSubmit={join}>
        <label className="field">
          <span className="label">Name</span>
          <input
            value={name}
            maxLength={NAME_LENGTH}
            autoComplete="nickname"
            onChange={e => setNameText(e.target.value)}
          />
        </label>
        <div className="field">
          <span className="label" id="starter-label">
            Start with
          </span>
          <div
            className="starters"
            role="radiogroup"
            aria-labelledby="starter-label"
          >
            {STARTERS.map((name, i) => (
              <button
                key={name}
                type="button"
                role="radio"
                className="secondary"
                aria-checked={starter === i}
                onClick={() => setStarter(i)}
              >
                {name}
              </button>
            ))}
          </div>
        </div>
        <button
          type="button"
          className="large"
          disabled={!ready}
          onClick={start}
        >
          Start a board
        </button>
        <div className="join-row">
          <label className="field">
            <span className="label">Board code</span>
            <input
              value={code}
              maxLength={CODE_LENGTH}
              autoCapitalize="characters"
              spellCheck={false}
              className="code-input"
              onChange={e => setCode(e.target.value.toUpperCase())}
            />
          </label>
          <button
            type="submit"
            className="secondary"
            disabled={!ready || !code.trim()}
          >
            Join
          </button>
        </div>
        <p className="error" role="alert">
          {connected ? error : 'Connecting'}
        </p>
      </form>
    </main>
  );
};
