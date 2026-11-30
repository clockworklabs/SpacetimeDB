import { AttackMark, EnergyCrystal, HullPlate, ShieldField } from './art/Icons';
import { ShipArt } from './art/Ships';
import type * as Types from './module_bindings/types';

// Cards are grouped into three weight classes by cost. The class picks the
// trim colour and the number of chevrons on the card.
function weightClass(cost: number) {
  if (cost <= 2) return 1;
  if (cost <= 4) return 2;
  return 3;
}

// The name a screen reader announces for a ship or card, since the art and
// the stat shapes carry no text of their own.
function describe(
  name: string,
  stats: { cost?: number; attack: number; hull: number; maxHull?: number },
  shield: boolean,
  ready?: boolean
) {
  const parts = [name];
  if (stats.cost !== undefined) parts.push(`cost ${stats.cost}`);
  parts.push(`attack ${stats.attack}`);
  parts.push(
    stats.maxHull !== undefined && stats.hull < stats.maxHull
      ? `hull ${stats.hull} of ${stats.maxHull}`
      : `hull ${stats.hull}`
  );
  if (shield) parts.push('shield');
  if (ready) parts.push('ready');
  return parts.join(', ');
}

// One number on its shape: a crystal for cost, a burst for attack, an
// armour plate for hull.
function Stat({
  kind,
  value,
  damaged,
}: {
  kind: 'cost' | 'attack' | 'hull';
  value: number;
  damaged?: boolean;
}) {
  const label = { cost: 'Cost', attack: 'Attack', hull: 'Hull' }[kind];
  return (
    <span
      className={`stat stat-${kind}${damaged ? ' damaged' : ''}`}
      title={label}
    >
      {kind === 'cost' && <EnergyCrystal />}
      {kind === 'attack' && <AttackMark />}
      {kind === 'hull' && <HullPlate damaged={damaged} />}
      <span className="stat-value">{value}</span>
    </span>
  );
}

// A ship in play. It is drawn as the ship itself on a landing ring, not as
// a small card.
export function ShipUnit({
  ship,
  selected,
  targetable,
  onClick,
}: {
  ship: Types.Ship;
  selected?: boolean;
  targetable?: boolean;
  onClick?: () => void;
}) {
  const damaged = ship.hull < ship.maxHull;
  const classes = [
    'unit',
    !ship.ready && 'idle',
    selected && 'selected',
    targetable && 'targetable',
    onClick && !targetable && 'can-attack',
  ]
    .filter(Boolean)
    .join(' ');

  return (
    <button
      aria-label={describe(
        ship.name,
        { attack: ship.attack, hull: ship.hull, maxHull: ship.maxHull },
        ship.shield,
        Boolean(onClick) && !targetable
      )}
      aria-pressed={onClick && !targetable ? Boolean(selected) : undefined}
      // Not `disabled`, so keyboard users can still reach the ship and hear
      // its stats when it cannot act.
      aria-disabled={!onClick}
      className={classes}
      onClick={onClick}
      type="button"
    >
      <span className="unit-ring" />
      {/* The key restarts the hit animation every time the hull changes. */}
      <span className={damaged ? 'unit-art hit' : 'unit-art'} key={ship.hull}>
        <ShipArt name={ship.name} />
        {ship.shield && <ShieldField />}
      </span>
      <span className="unit-name">{ship.name}</span>
      <span className="unit-stats">
        <Stat kind="attack" value={ship.attack} />
        <Stat kind="hull" value={ship.hull} damaged={damaged} />
      </span>
      <span className="hull-pips">
        {Array.from({ length: ship.maxHull }, (_, index) => (
          <span
            className={index < ship.hull ? 'pip' : 'pip lost'}
            key={index}
          />
        ))}
      </span>
    </button>
  );
}

// A card in your hand.
export function HandCard({
  card,
  playable,
  onPlay,
}: {
  card: Types.HandCard;
  playable: boolean;
  onPlay: () => void;
}) {
  const weight = weightClass(card.cost);
  return (
    <button
      aria-label={describe(card.name, card, card.shield)}
      className={`hand-card weight-${weight}`}
      disabled={!playable}
      onClick={onPlay}
      type="button"
    >
      <span className="card">
        <span className="card-rail">
          <Stat kind="cost" value={card.cost} />
          <span className="card-chevrons">
            {Array.from({ length: weight }, (_, index) => (
              <span key={index} />
            ))}
          </span>
          <Stat kind="attack" value={card.attack} />
          <Stat kind="hull" value={card.hull} />
        </span>
        <span className="card-art">
          <ShipArt name={card.name} />
          {card.shield && <ShieldField />}
        </span>
        <span className="card-title">
          <span className="card-name">{card.name}</span>
          {card.shield && <span className="card-keyword">Shield</span>}
        </span>
      </span>
    </button>
  );
}
