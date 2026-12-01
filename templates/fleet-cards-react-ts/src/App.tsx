import { useEffect, useState, type FormEvent, type ReactNode } from 'react';
import { useReducer, useSpacetimeDB, useTable } from 'spacetimedb/react';
import './App.css';
import { MothershipArt } from './art/Motherships';
import { Board } from './Board';
import { GameMenu } from './GameMenu';
import { reducers, tables } from './module_bindings';
import { Lockup, Radar } from './Screens';

function messageFor(error: unknown) {
  return error instanceof Error ? error.message : 'The request failed.';
}

// The form that takes your commander name. Its label goes on the line above
// it in the lobby, so it is passed in from there by `id`.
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

// Every screen before the game has the same layout, so nothing moves when
// you go from one to the next, when you type, or when an error comes and
// goes. From the top: a stage for the title or the radar, one line of
// text, one control, and a line kept free for an error. Each has its place
// and its size whatever is in it.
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
        {/* The title keeps its room while the radar is shown over it. */}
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
  const [players, playersReady] = useTable(tables.player);
  const [games, gamesReady] = useTable(tables.game);
  const [seats, seatsReady] = useTable(tables.seat);
  const [ships] = useTable(tables.ship);
  const [hand] = useTable(tables.myHand);
  const [played, playedReady] = useTable(tables.played);
  const [combat, combatReady] = useTable(tables.combat);
  const [[rules]] = useTable(tables.rules);
  const setName = useReducer(reducers.setName);
  const findGame = useReducer(reducers.findGame);
  const playCard = useReducer(reducers.playCard);
  const castSpell = useReducer(reducers.castSpell);
  const attack = useReducer(reducers.attack);
  const endTurn = useReducer(reducers.endTurn);
  const concede = useReducer(reducers.concede);
  const [error, setError] = useState('');

  // A rejected move's message is only useful for a moment.
  useEffect(() => {
    if (!error) return;
    const timer = window.setTimeout(() => setError(''), 4000);
    return () => window.clearTimeout(timer);
  }, [error]);

  // Makes a move, and says whether the server accepted it.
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

  if (
    !connected ||
    !identity ||
    !rules ||
    !playersReady ||
    !gamesReady ||
    !seatsReady
  ) {
    return <Lobby line={<p className="status">Connecting</p>} />;
  }

  const player = players.find(row => identity.isEqual(row.identity));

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

  // Your game is the newest one you have a seat in.
  const mySeat = seats
    .filter(row => identity.isEqual(row.identity))
    .sort((a, b) => Number(b.gameId - a.gameId))[0];
  const game = games.find(row => row.id === mySeat?.gameId);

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
          <button
            className="large"
            onClick={() => run(() => findGame())}
            type="button"
          >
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

  const enemy = seats.find(
    row => row.gameId === game.id && row.seatIndex !== mySeat.seatIndex
  );
  if (!enemy) return null;
  const gameShips = ships.filter(row => row.gameId === game.id);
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
      {/* In the game an error floats over the board, and pushes nothing. */}
      {error && (
        <p className="error" role="alert">
          {error}
        </p>
      )}
      <Board
        // A new game starts with a new board, so nothing is animated from
        // the last game's ships to this one's.
        key={game.id.toString()}
        game={game}
        rules={rules}
        me={mySeat}
        enemy={enemy}
        myShips={gameShips.filter(row => row.seatIndex === mySeat.seatIndex)}
        enemyShips={gameShips.filter(row => row.seatIndex === enemy.seatIndex)}
        hand={hand.filter(row => row.gameId === game.id)}
        // Left out until the tables have loaded, so the board can tell the
        // cards and attacks from before it opened from the ones after.
        plays={
          playedReady ? played.filter(row => row.gameId === game.id) : undefined
        }
        attacks={
          combatReady ? combat.filter(row => row.gameId === game.id) : undefined
        }
        onPlayCard={(cardId, slot) => run(() => playCard({ cardId, slot }))}
        onCastSpell={(cardId, targetShipId) =>
          run(() => castSpell({ cardId, targetShipId }))
        }
        onAttack={(shipId, targetShipId) =>
          run(() => attack({ shipId, targetShipId }))
        }
        onEndTurn={() => run(() => endTurn())}
        // The board shows this once it has shown the move that ended the
        // game.
        result={
          finished && (
            <section className={won ? 'result ally' : 'result enemy'}>
              <MothershipArt enemy={!won} />
              <h2>{won ? 'Victory' : 'Defeat'}</h2>
              <button
                className="large"
                onClick={() => run(() => findGame())}
                type="button"
              >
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
