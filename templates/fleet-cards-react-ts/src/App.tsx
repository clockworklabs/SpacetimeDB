import { useEffect, useState, type FormEvent } from 'react';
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

function NameForm({ onSubmit }: { onSubmit: (name: string) => void }) {
  const [name, setName] = useState('');
  const submit = (event: FormEvent) => {
    event.preventDefault();
    onSubmit(name);
  };
  return (
    <form className="name-form" onSubmit={submit}>
      <label className="label" htmlFor="name">
        Commander name
      </label>
      <div>
        <input
          id="name"
          maxLength={20}
          onChange={event => setName(event.target.value)}
          value={name}
        />
        <button disabled={name.trim().length === 0} type="submit">
          Enter
        </button>
      </div>
    </form>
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

  const run = async (action: () => Promise<void>) => {
    setError('');
    try {
      await action();
    } catch (caught) {
      setError(messageFor(caught));
    }
  };

  if (!connected || !identity || !playersReady || !gamesReady || !seatsReady) {
    return (
      <main className="screen">
        <Lockup />
        <p className="status">Connecting</p>
      </main>
    );
  }

  const player = players.find(row => identity.isEqual(row.identity));
  const errorBox = error && (
    <p className="error" role="alert">
      {error}
    </p>
  );

  if (!player) {
    return (
      <main className="screen">
        <Lockup />
        {errorBox}
        <NameForm onSubmit={name => run(() => setName({ name }))} />
      </main>
    );
  }

  // Your game is the newest one you have a seat in.
  const mySeat = seats
    .filter(row => identity.isEqual(row.identity))
    .sort((a, b) => Number(b.gameId - a.gameId))[0];
  const game = games.find(row => row.id === mySeat?.gameId);

  if (!game || !mySeat) {
    return (
      <main className="screen">
        <Lockup />
        <p className="commander">
          <span className="label">Commander</span>
          <span className="value">{player.name}</span>
        </p>
        {errorBox}
        <button
          className="large"
          onClick={() => run(() => findGame())}
          type="button"
        >
          Find a game
        </button>
      </main>
    );
  }

  if (game.phase.tag === 'Waiting') {
    return (
      <main className="screen">
        <Radar deadline={game.deadline} />
        <p className="status">Searching</p>
        {errorBox}
        <button
          className="secondary"
          onClick={() => run(() => concede())}
          type="button"
        >
          Cancel
        </button>
      </main>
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
      {errorBox}
      <Board
        // A new game starts with a new board, so nothing is animated from
        // the last game's ships to this one's.
        key={game.id.toString()}
        game={game}
        me={mySeat}
        enemy={enemy}
        myShips={gameShips.filter(row => row.seatIndex === mySeat.seatIndex)}
        enemyShips={gameShips.filter(row => row.seatIndex === enemy.seatIndex)}
        hand={hand.filter(row => row.gameId === game.id)}
        // Left out until the table has loaded, so the board can tell the
        // cards played before it opened from the ones played after.
        plays={
          playedReady ? played.filter(row => row.gameId === game.id) : undefined
        }
        onPlayCard={cardId => run(() => playCard({ cardId }))}
        onCastSpell={(cardId, targetShipId) =>
          run(() => castSpell({ cardId, targetShipId }))
        }
        onAttack={(shipId, targetShipId) =>
          run(() => attack({ shipId, targetShipId }))
        }
        onEndTurn={() => run(() => endTurn())}
      />
      {finished && (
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
      )}
    </main>
  );
}

export default App;
