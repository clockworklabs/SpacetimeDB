import { EnergyCrystal } from './art/Icons';
import { MothershipArt } from './art/Motherships';
import type * as Types from './module_bindings/types';

// These match the constants at the top of spacetimedb/src/index.ts. The
// meters need them to know how many segments to draw.
const MOTHERSHIP_HULL = 20;
const MAX_ENERGY = 8;

function HullMeter({ hull }: { hull: number }) {
  return (
    <span className={hull <= MOTHERSHIP_HULL / 4 ? 'meter critical' : 'meter'}>
      <span className="label">Hull</span>
      <span className="hull-bar">
        {Array.from({ length: MOTHERSHIP_HULL }, (_, index) => (
          <span className={index < hull ? 'cell' : 'cell lost'} key={index} />
        ))}
      </span>
      <span className="value">{hull}</span>
    </span>
  );
}

// Crystals you can still spend are lit, spent ones are hollow, and the ones
// you have not unlocked yet are dark.
function EnergyMeter({ energy, max }: { energy: number; max: number }) {
  return (
    <span className="meter">
      <span className="label">Energy</span>
      <span className="energy-bar">
        {Array.from({ length: MAX_ENERGY }, (_, index) => {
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

export function Mothership({
  seat,
  enemy,
  active,
  targetable,
  onClick,
}: {
  seat: Types.Seat;
  enemy?: boolean;
  active: boolean;
  targetable?: boolean;
  onClick?: () => void;
}) {
  const classes = ['mothership', active && 'active', targetable && 'targetable']
    .filter(Boolean)
    .join(' ');
  const damaged = seat.hull < MOTHERSHIP_HULL;
  const content = (
    <>
      {/* The key restarts the hit animation every time the hull changes. */}
      <span
        className={damaged ? 'mothership-figure hit' : 'mothership-figure'}
        key={seat.hull}
      >
        <MothershipArt enemy={enemy} />
      </span>
      <span className="mothership-data">
        <span className="mothership-name">{seat.name}</span>
        <HullMeter hull={seat.hull} />
        <EnergyMeter energy={seat.energy} max={seat.maxEnergy} />
        <span className="counts">
          <span className="count">
            <span className="label">Hand</span>
            <span className="value">{seat.handCount}</span>
          </span>
          <span className="count">
            <span className="label">Deck</span>
            <span className="value">{seat.deckCount}</span>
          </span>
        </span>
      </span>
    </>
  );

  // Only the enemy mothership can be clicked, as an attack target.
  if (!onClick) return <div className={classes}>{content}</div>;
  return (
    <button
      aria-label={`${seat.name}'s mothership, hull ${seat.hull}, energy ${seat.energy}, hand ${seat.handCount}, deck ${seat.deckCount}`}
      className={classes}
      disabled={!targetable}
      onClick={onClick}
      type="button"
    >
      {content}
    </button>
  );
}
