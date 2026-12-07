import { useEffect, useState } from 'react';
import type { Timestamp } from 'spacetimedb';
import { play } from '../motion/sound';
import { useTimeLeft } from './useTimeLeft';

function TurnTimer({
  deadline,
  length,
}: {
  deadline: Timestamp;
  length: number;
}) {
  const timeLeft = useTimeLeft(deadline);
  const seconds = Math.ceil(timeLeft / 1000);
  const fraction = Math.min(1, timeLeft / (length * 1000));
  return (
    <span className={seconds <= 10 ? 'timer urgent' : 'timer'}>
      <span className="timer-track">
        <span
          className="timer-fill"
          style={{ transform: `scaleX(${fraction})` }}
        />
      </span>
      <span className="timer-value">{seconds}</span>
    </span>
  );
}

export function TurnBar({
  turn,
  turnOwner,
  enemyName,
  playing,
  busy,
  myTurn,
  deadline,
  turnSeconds,
  onEndTurn,
}: {
  turn: number;
  turnOwner: 'ally' | 'enemy' | 'nobody';
  enemyName: string;
  playing: boolean;
  busy: boolean;
  myTurn: boolean;
  deadline: Timestamp;
  turnSeconds: number;
  onEndTurn: () => void;
}) {
  const turnText =
    turnOwner === 'nobody'
      ? 'Game over'
      : turnOwner === 'ally'
        ? 'Your turn'
        : `${enemyName}'s turn`;

  // A new turn is called out once the moves before it have been shown.
  const [calledTurn, setCalledTurn] = useState<number>();
  useEffect(() => {
    if (busy || calledTurn === turn) return;
    setCalledTurn(turn);
    if (turnOwner === 'ally') play('turn');
  }, [busy, calledTurn, turn, turnOwner]);

  return (
    <div className={`turn-bar turn-${turnOwner}`}>
      <span className="turn-label" key={turn}>
        {turnText}
      </span>
      {/* The label already says it to a screen reader. */}
      {playing && calledTurn !== undefined && (
        <span
          aria-hidden="true"
          className="turn-banner"
          key={`banner-${calledTurn}`}
        >
          {turnText}
        </span>
      )}
      {playing ? (
        <TurnTimer deadline={deadline} length={turnSeconds} />
      ) : (
        <span className="timer">
          <span className="timer-track" />
          <span className="timer-value">&nbsp;</span>
        </span>
      )}
      <button disabled={!myTurn} onClick={onEndTurn} type="button">
        End turn
      </button>
    </div>
  );
}
