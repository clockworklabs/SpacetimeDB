import type { CSSProperties } from 'react';
import { Emblem } from './art/Emblem';
import './Mothership.css';
import { EnergyCrystal } from './art/Icons';
import { FleetMark } from './art/Motherships';
import type * as Types from './module_bindings/types';

function HullMeter({ hull, max }: { hull: number; max: number }) {
  return (
    <span className={hull <= max / 4 ? 'meter critical' : 'meter'}>
      <span className="label">Hull</span>
      <span className="hull-bar">
        {Array.from({ length: max }, (_, index) => (
          <span className={index < hull ? 'cell' : 'cell lost'} key={index} />
        ))}
      </span>
      <span className="value">{hull}</span>
    </span>
  );
}

// Crystals you can still spend are lit, spent ones are hollow, and the ones
// you have not unlocked yet are dark. `cap` is the most a player can have.
function EnergyMeter({
  energy,
  max,
  cap,
}: {
  energy: number;
  max: number;
  cap: number;
}) {
  return (
    <span className="meter">
      <span className="label">Energy</span>
      <span className="energy-bar">
        {Array.from({ length: cap }, (_, index) => {
          const state =
            index < energy ? 'full' : index < max ? 'spent' : 'locked';
          return (
            <span className={`crystal ${state}`} key={index}>
              <EnergyCrystal />
            </span>
          );
        })}
      </span>
      <span className="value">{energy}</span>
    </span>
  );
}

// The enemy's hand, face down: a fan of small card backs, one for each
// card, so you can see a card being drawn and a card being played.
function HandFan({ count }: { count: number }) {
  return (
    <span className="hand-fan">
      {Array.from({ length: count }, (_, index) => (
        <span
          className="mini-back"
          key={index}
          // How far from the middle of the fan this card is.
          style={{ '--turn': index - (count - 1) / 2 } as CSSProperties}
        />
      ))}
    </span>
  );
}

export function Mothership({
  seat,
  rules,
  enemy,
  fan,
  active,
  target,
  targetable,
  aimed,
  onClick,
}: {
  seat: Types.Seat;
  // The meters have a segment for each point of hull or energy there can be.
  rules: Types.RuleSet;
  enemy?: boolean;
  // How many card backs to draw in the enemy's hand. Your own mothership
  // has none: your hand is on the table.
  fan?: number;
  active: boolean;
  // The name a drop finds this mothership by (see targeting.ts).
  target: string;
  targetable: boolean;
  // A drag is over this mothership and may be dropped on it.
  aimed: boolean;
  onClick: () => void;
}) {
  const classes = [
    'mothership',
    enemy ? 'enemy' : 'ally',
    active && 'active',
    targetable && 'targetable',
    aimed && 'aimed',
  ]
    .filter(Boolean)
    .join(' ');
  // The mothership is drawn as a plate of glass along the screen edge: the
  // enemy's hangs from the top and yours runs along the bottom under your
  // hand. The numbers sit on either side of the prow in the middle.
  //
  // It is a button because it can be a target: the enemy's for an attack or
  // a damage spell, yours for a repair.
  return (
    <button
      aria-label={`${seat.name}'s mothership, hull ${seat.hull}, energy ${seat.energy}, hand ${seat.handCount}, deck ${seat.deckCount}`}
      className={classes}
      data-target={target}
      disabled={!targetable}
      onClick={onClick}
      type="button"
    >
      <span className="hull-plate">
        {/* The glass, inside the plate's double frame, and a faint line
            inside the glass. */}
        <span className="hull-glass" />
        <span className="hull-trace" />
      </span>
      <span className="mothership-data">
        <span className="mothership-port">
          <span className="mothership-name">{seat.name}</span>
          <HullMeter hull={seat.hull} max={rules.mothershipHull} />
        </span>
        <span />
        <span className="mothership-starboard">
          <EnergyMeter
            energy={seat.energy}
            max={seat.maxEnergy}
            cap={rules.maxEnergy}
          />
          <span className="counts">
            <span className="count">
              <span className="label">Hand</span>
              {fan !== undefined && <HandFan count={fan} />}
              <span className="value">{seat.handCount}</span>
            </span>
            <span className="count">
              <span className="label">Deck</span>
              <span className="value">{seat.deckCount}</span>
            </span>
          </span>
        </span>
      </span>
      <span className="hull-core">
        <Emblem seed="core">
          <FleetMark enemy={enemy} />
        </Emblem>
      </span>
    </button>
  );
}
