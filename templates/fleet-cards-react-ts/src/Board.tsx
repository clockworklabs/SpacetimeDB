import { useEffect, useState } from 'react';
import type { Timestamp } from 'spacetimedb';
import './Board.css';
import { HandCard, ShipUnit } from './Cards';
import { Mothership } from './Mothership';
import type * as Types from './module_bindings/types';
import { useTimeLeft } from './useTimeLeft';

// These match the constants at the top of spacetimedb/src/index.ts.
const TURN_SECONDS = 45;
const MAX_SHIPS_IN_PLAY = 5;

// The turn clock: a line that drains, and the seconds left.
function TurnTimer({ deadline }: { deadline: Timestamp }) {
  const timeLeft = useTimeLeft(deadline);
  const seconds = Math.ceil(timeLeft / 1000);
  const fraction = Math.min(1, timeLeft / (TURN_SECONDS * 1000));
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

// Empty landing rings for the ships a fleet still has room for.
function EmptySlots({ used }: { used: number }) {
  const free = Math.max(0, MAX_SHIPS_IN_PLAY - used);
  return Array.from({ length: free }, (_, index) => (
    <span className="slot" key={`slot-${index}`} />
  ));
}

type BoardProps = {
  game: Types.Game;
  me: Types.Seat;
  enemy: Types.Seat;
  myShips: Types.Ship[];
  enemyShips: Types.Ship[];
  hand: Types.HandCard[];
  onPlayCard: (cardId: bigint) => void;
  onAttack: (shipId: bigint, targetShipId?: bigint) => void;
  onEndTurn: () => void;
  onConcede: () => void;
};

export function Board({
  game,
  me,
  enemy,
  myShips,
  enemyShips,
  hand,
  onPlayCard,
  onAttack,
  onEndTurn,
  onConcede,
}: BoardProps) {
  // The only targeting state: which of your ships is about to attack.
  const [selectedShipId, setSelectedShipId] = useState<bigint>();
  const playing = game.phase.tag === 'Playing';
  const myTurn = playing && game.activeSeat === me.seatIndex;
  const selected = myShips.find(ship => ship.id === selectedShipId);
  const attacking = myTurn && selected?.ready;
  const shieldUp = enemyShips.some(ship => ship.shield);

  useEffect(() => {
    if (!myTurn) setSelectedShipId(undefined);
  }, [myTurn]);

  const attackTarget = (targetShipId?: bigint) => {
    if (!selected) return;
    onAttack(selected.id, targetShipId);
    setSelectedShipId(undefined);
  };

  const turnOwner = !playing ? 'nobody' : myTurn ? 'ally' : 'enemy';

  return (
    <section className={attacking ? 'board targeting' : 'board'}>
      <Mothership
        seat={enemy}
        enemy
        active={turnOwner === 'enemy'}
        targetable={attacking && !shieldUp}
        onClick={() => attackTarget()}
      />
      <div className={`zone enemy${turnOwner === 'enemy' ? ' active' : ''}`}>
        <div className="lane">
          {enemyShips.map(ship => {
            const targetable = attacking && (!shieldUp || ship.shield);
            return (
              <ShipUnit
                key={ship.id.toString()}
                ship={ship}
                targetable={targetable}
                onClick={targetable ? () => attackTarget(ship.id) : undefined}
              />
            );
          })}
          <EmptySlots used={enemyShips.length} />
        </div>
      </div>

      <div className={`turn-bar turn-${turnOwner}`}>
        {/* The key replays the turn-change animation on every new turn. */}
        <span className="turn-label" key={game.turn}>
          {playing
            ? myTurn
              ? 'Your turn'
              : `${enemy.name}'s turn`
            : 'Game over'}
        </span>
        {playing ? <TurnTimer deadline={game.deadline} /> : <span />}
        <button
          className="secondary"
          disabled={!playing}
          onClick={onConcede}
          type="button"
        >
          Concede
        </button>
        <button disabled={!myTurn} onClick={onEndTurn} type="button">
          End turn
        </button>
      </div>

      <div className={`zone ally${turnOwner === 'ally' ? ' active' : ''}`}>
        <div className="lane">
          {myShips.map(ship => {
            const canSelect = myTurn && ship.ready;
            return (
              <ShipUnit
                key={ship.id.toString()}
                ship={ship}
                selected={ship.id === selectedShipId}
                onClick={
                  canSelect
                    ? () =>
                        setSelectedShipId(
                          ship.id === selectedShipId ? undefined : ship.id
                        )
                    : undefined
                }
              />
            );
          })}
          <EmptySlots used={myShips.length} />
        </div>
      </div>

      <div className="deck">
        <Mothership seat={me} active={turnOwner === 'ally'} />
        <div className="hand">
          {hand.map(card => (
            <HandCard
              key={card.id.toString()}
              card={card}
              playable={
                myTurn &&
                card.cost <= me.energy &&
                myShips.length < MAX_SHIPS_IN_PLAY
              }
              onPlay={() => onPlayCard(card.id)}
            />
          ))}
        </div>
      </div>
    </section>
  );
}
