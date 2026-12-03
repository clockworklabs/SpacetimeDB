import type { CSSProperties } from 'react';
import { Emblem } from '../art/Emblem';
import './Mothership.css';
import { EnergyCrystal } from '../art/Icons';
import { FleetMark } from '../art/Motherships';
import type * as Types from '../module_bindings/types';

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

function HandFan({ count }: { count: number }) {
  return (
    <span className="hand-fan">
      {Array.from({ length: count }, (_, index) => (
        <span
          className="mini-back"
          key={index}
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
  rules: Types.Rules;
  enemy?: boolean;
  fan?: number;
  active: boolean;
  target: string;
  targetable: boolean;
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
