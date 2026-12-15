import { useEffect, useState } from 'react';
import { createPortal } from 'react-dom';
import { Flame, HandHeart, Heart, Sparkles, UsersRound } from 'lucide-react';
import { useReducer, useSpacetimeDB } from 'spacetimedb/react';
import {
  reducers,
  tables,
  type DbConnection,
  type EventContext,
} from './module_bindings';
import type { RoomReaction } from './module_bindings/types';
import { Signal } from './Signal';
import './audience.css';

const reactions = [
  { kind: 'heart', label: 'Love', Icon: Heart },
  { kind: 'fire', label: 'Fire', Icon: Flame },
  { kind: 'clap', label: 'Applause', Icon: HandHeart },
  { kind: 'wow', label: 'Wow', Icon: Sparkles },
];

export function Presence({ online }: { online: number }) {
  return (
    <span
      className="presence"
      title="Distinct people connected, including the host"
    >
      <UsersRound size={16} />
      {online} online
    </span>
  );
}

export function Reactions({
  code,
  stage,
}: {
  code: string;
  stage: HTMLDivElement | null;
}) {
  const { getConnection, isActive } = useSpacetimeDB();
  const connection = getConnection() as DbConnection | null;
  const send = useReducer(reducers.react);
  const [cooldown, setCooldown] = useState(false);
  const [error, setError] = useState('');
  const [bursts, setBursts] = useState<RoomReaction[]>([]);

  useEffect(() => {
    if (!connection) return;
    let ready = false;
    const table = connection.db.roomReactions;
    const insert = (_: EventContext, row: RoomReaction) => {
      // Ignore the initial cache so reconnecting doesn't replay old reactions.
      if (ready && row.code === code)
        setBursts(current => [...current.slice(-15), row]);
    };
    const remove = (_: EventContext, row: RoomReaction) => {
      if (ready) setBursts(current => current.filter(r => r.id !== row.id));
    };
    table.onInsert(insert);
    table.onDelete(remove);
    const sub = connection
      .subscriptionBuilder()
      .onApplied(() => {
        ready = true;
      })
      .onError(() => setError('Reactions unavailable.'))
      .subscribe(`SELECT * FROM ${tables.roomReactions.sourceName}('${code}')`);
    return () => {
      table.removeOnInsert(insert);
      table.removeOnDelete(remove);
      if (!sub.isEnded()) sub.unsubscribe();
      setBursts([]);
    };
  }, [connection, code]);

  useEffect(() => {
    if (!cooldown) return;
    const timeout = window.setTimeout(() => setCooldown(false), 950);
    return () => window.clearTimeout(timeout);
  }, [cooldown]);

  async function react(kind: string) {
    if (cooldown) return;
    setCooldown(true);
    setError('');
    try {
      await send({ code, kind });
    } catch {
      setError('Could not send. Try again.');
    }
  }

  const stream = (
    <div className="bursts" aria-hidden="true">
      {bursts.map(row => {
        const Icon = reactions.find(r => r.kind === row.kind)?.Icon;
        return (
          Icon && (
            <span
              key={String(row.id)}
              data-kind={row.kind}
              style={{ left: 15 + Number((row.id * 31n) % 70n) + '%' }}
            >
              <Icon size={32} />
            </span>
          )
        );
      })}
    </div>
  );
  return (
    <div className="room-activity">
      <div className="activity-strip">
        <Signal />
        {stage ? createPortal(stream, stage) : stream}
      </div>
      <div className="reactions" role="group" aria-label="Live reactions">
        {reactions.map(({ kind, label, Icon }) => {
          const recent = bursts.filter(row => row.kind === kind).length;
          return (
            <button
              key={kind}
              disabled={!isActive}
              aria-disabled={cooldown}
              data-kind={kind}
              aria-label={label}
              title={label}
              onClick={() => void react(kind)}
            >
              <Icon size={21} />
              {recent > 0 && (
                <span className="reaction-count" aria-hidden="true">
                  {recent}
                </span>
              )}
            </button>
          );
        })}
        {error && <span role="alert">{error}</span>}
      </div>
    </div>
  );
}
