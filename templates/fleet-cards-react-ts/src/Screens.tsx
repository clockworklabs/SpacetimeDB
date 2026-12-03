import { useState, type FormEvent, type ReactNode } from 'react';
import type { Timestamp } from 'spacetimedb';
import { MothershipArt } from './art/Motherships';
import { CardCode } from '../spacetimedb/src/codes';
import { ShipArt } from './art/Ships';
import { useTimeLeft } from './board/useTimeLeft';

function Lockup({ hidden }: { hidden?: boolean }) {
  return (
    <div className={hidden ? 'lockup hidden' : 'lockup'}>
      <div className="lockup-fleet" aria-hidden="true">
        <span className="escort outer">
          <ShipArt card={CardCode.LaserScout} />
        </span>
        <span className="escort inner">
          <ShipArt card={CardCode.MissileFrigate} />
        </span>
        <span className="flagship">
          <MothershipArt />
        </span>
        <span className="escort inner right">
          <ShipArt card={CardCode.ArmoredCruiser} />
        </span>
        <span className="escort outer right">
          <ShipArt card={CardCode.Sniper} />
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
