import {
  useEffect,
  useState,
  type CSSProperties,
  type FormEvent,
  type ReactNode,
} from 'react';
import type { Timestamp } from 'spacetimedb';
import { CardCode } from '../spacetimedb/src/codes';
import { PaintedMothership, PaintedShip } from './art/Painted';
import { play } from './motion/sound';
import { useTimeLeft } from './board/useTimeLeft';

function Lockup({ hidden }: { hidden?: boolean }) {
  return (
    <div className={hidden ? 'lockup hidden' : 'lockup'}>
      <div className="lockup-fleet" aria-hidden="true">
        <span className="escort outer">
          <PaintedShip card={CardCode.LaserScout} flying />
        </span>
        <span className="escort inner">
          <PaintedShip card={CardCode.MissileFrigate} flying />
        </span>
        <span className="flagship">
          <PaintedMothership />
        </span>
        <span className="escort inner right">
          <PaintedShip card={CardCode.ArmoredCruiser} flying />
        </span>
        <span className="escort outer right">
          <PaintedShip card={CardCode.Sniper} flying />
        </span>
      </div>
      <h1 className="title">
        Fleet <span>Cards</span>
      </h1>
    </div>
  );
}

export function Radar({ deadline }: { deadline: Timestamp }) {
  const seconds = Math.ceil(useTimeLeft(deadline) / 1000);
  return (
    <div className="radar">
      <span className="radar-sweep" />
      <span className="radar-blip" />
      <span className="radar-value">{seconds}</span>
    </div>
  );
}

export function NameForm({ onSubmit }: { onSubmit: (name: string) => void }) {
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

export function Lobby({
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

// Confetti for a victory, wreckage for a defeat: `x` is percent across the
// screen, `wait` and `fall` are seconds.
const FALLING = Array.from({ length: 36 }, (_, index) => ({
  x: (index * 37) % 100,
  wait: ((index * 7) % 23) / 10,
  fall: 2.6 + ((index * 5) % 11) / 5,
  turn: index % 2 ? 540 : -540,
}));

export function Result({
  won,
  onPlayAgain,
}: {
  won: boolean;
  onPlayAgain: () => void;
}) {
  useEffect(() => play(won ? 'win' : 'lose'), [won]);
  return (
    <section className={won ? 'result ally' : 'result enemy'}>
      <span aria-hidden="true" className="result-sky">
        {FALLING.slice(0, won ? 36 : 16).map((piece, index) => (
          <span
            className="result-piece"
            key={index}
            style={
              {
                left: `${piece.x}%`,
                animationDelay: `${piece.wait}s`,
                animationDuration: `${won ? piece.fall : piece.fall * 1.8}s`,
                '--turn': `${piece.turn}deg`,
              } as CSSProperties
            }
          />
        ))}
      </span>
      <PaintedMothership enemy={!won} />
      <h2>{won ? 'Victory' : 'Defeat'}</h2>
      <button className="large" onClick={onPlayAgain} type="button">
        Play again
      </button>
    </section>
  );
}
