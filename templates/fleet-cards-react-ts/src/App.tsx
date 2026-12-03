import { useEffect, useState, type FormEvent, type ReactNode } from 'react';
import { useReducer, useSpacetimeDB, useTable } from 'spacetimedb/react';
import './App.css';
import { MothershipArt } from './art/Motherships';
import { Board } from './board/Board';
import { GameMenu } from './board/GameMenu';
import { reducers, tables } from './module_bindings';
import { Lockup, Radar } from './Screens';
import { viewOf } from './board/view';

function messageFor(error: unknown) {
  return error instanceof Error ? error.message : 'The request failed.';
}

function NameForm({ onSubmit }: { onSubmit: (name: string) => void }) {
  const [name, setName] = useState('');
  const submit = (event: FormEvent) => {
    event.preventDefault();
    onSubmit(name);
  };
  return (
    <form className="name-form" onSubmit={submit}>
      <input
        id="name"
        maxLength={20}
        onChange={event => setName(event.target.value)}
        value={name}
      />
      <button disabled={name.trim().length === 0} type="submit">
        Enter
      </button>
    </form>
  );
}

function Lobby({
  radar,
  line,
  control,
  error,
}: {
  radar?: ReactNode;
  line: ReactNode;
  control?: ReactNode;
  error?: string;
}) {
  return (
    <main className="screen">
      <div className="stage">
        <Lockup hidden={Boolean(radar)} />
        {radar}
      </div>
      <div className="lobby-line">{line}</div>
      <div className="lobby-control">{control}</div>
      <p className="error" role={error ? 'alert' : undefined}>
        {error}
      </p>
    </main>
  );
}

function App() {
  const { identity, isActive: connected } = useSpacetimeDB();
  const [[player], playerReady] = useTable(tables.myPlayer);
  const [games, gamesReady] = useTable(tables.myGames);
  const [seats, seatsReady] = useTable(tables.mySeats);
  const [ships, shipsReady] = useTable(tables.myShips);
  const [hand, handReady] = useTable(tables.myHand);

  const mySeat = seats
    .filter(row => identity?.isEqual(row.identity))
    .sort((a, b) => Number(b.gameId - a.gameId))[0];
  const game = games.find(row => row.id === mySeat?.gameId);
  const [[rules], rulesReady] = useTable(tables.rules);
  const setName = useReducer(reducers.setName);
  const findGame = useReducer(reducers.findGame);
  const playCard = useReducer(reducers.playCard);
  const castSpell = useReducer(reducers.castSpell);
  const attack = useReducer(reducers.attack);
  const endTurn = useReducer(reducers.endTurn);
  const concede = useReducer(reducers.concede);
  const [error, setError] = useState('');
  const [searching, setSearching] = useState(false);

  useEffect(() => {
    if (!error) return;
    const timer = window.setTimeout(() => setError(''), 4000);
    return () => window.clearTimeout(timer);
  }, [error]);

  const run = async (action: () => Promise<void>) => {
    setError('');
    try {
      await action();
      return true;
    } catch (caught) {
      setError(messageFor(caught));
      return false;
    }
  };

  const find = async () => {
    if (searching) return;
    setSearching(true);
    await run(() => findGame());
    setSearching(false);
  };

  if (
    !connected ||
    !identity ||
    !rulesReady ||
    !playerReady ||
    !gamesReady ||
    !seatsReady ||
    !shipsReady ||
    !handReady
  ) {
    return <Lobby line={<p className="status">Connecting</p>} />;
  }

  if (!player) {
    return (
      <Lobby
        line={
          <label className="label" htmlFor="name">
            Commander name
          </label>
        }
        control={<NameForm onSubmit={name => run(() => setName({ name }))} />}
        error={error}
      />
    );
  }

  if (!game || !mySeat) {
    return (
      <Lobby
        line={
          <p className="commander">
            <span className="label">Commander</span>
            <span className="value">{player.name}</span>
          </p>
        }
        control={
          <button className="large" onClick={find} type="button">
            Find a game
          </button>
        }
        error={error}
      />
    );
  }

  if (game.phase.tag === 'Waiting') {
    return (
      <Lobby
        radar={<Radar deadline={game.deadline} />}
        line={<p className="status">Searching</p>}
        control={
          <button
            className="secondary"
            onClick={() => run(() => concede())}
            type="button"
          >
            Cancel
          </button>
        }
        error={error}
      />
    );
  }

  const live = viewOf(seats, ships, game.id, mySeat.seatIndex);
  if (!live || !rules) return null;
  const finished = game.phase.tag === 'Finished';
  const won = game.winnerSeat === mySeat.seatIndex;

  return (
    <main className="app">
      <header className="topbar">
        <h1 className="title">
          Fleet <span>Cards</span>
        </h1>
        <div className="topbar-end">
          <p className="turn-count">
            <span className="label">Turn</span>
            <span className="value">{game.turn}</span>
          </p>
          <GameMenu
            canConcede={!finished}
            onConcede={() => run(() => concede())}
          />
        </div>
      </header>
      {error && (
        <p className="error" role="alert">
          {error}
        </p>
      )}
      <Board
        key={game.id.toString()}
        game={game}
        rules={rules}
        live={live}
        hand={hand.filter(row => row.gameId === game.id)}
        onPlayCard={(cardId, slot) => run(() => playCard({ cardId, slot }))}
        onCastSpell={(cardId, targetShipId) =>
          run(() => castSpell({ cardId, targetShipId }))
        }
        onAttack={(shipId, targetShipId) =>
          run(() => attack({ shipId, targetShipId }))
        }
        onEndTurn={() => run(() => endTurn())}
        result={
          finished && (
            <section className={won ? 'result ally' : 'result enemy'}>
              <MothershipArt enemy={!won} />
              <h2>{won ? 'Victory' : 'Defeat'}</h2>
              <button className="large" onClick={find} type="button">
                Play again
              </button>
            </section>
          )
        }
      />
    </main>
  );
}

export default App;
