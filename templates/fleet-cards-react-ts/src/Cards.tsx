import type { PointerEventHandler } from 'react';
import { AttackMark, EnergyCrystal, HullPlate, ShieldField } from './art/Icons';
import { ShipArt } from './art/Ships';
import { SpellArt } from './art/Spells';
import type * as Types from './module_bindings/types';
import type { Drag } from './useDrag';
import { useHullChange } from './useHullChange';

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

// A spell's card text, built from what the server says the spell does. A
// ship card has none.
function effectOf(card: Types.HandCard) {
  switch (card.kind.tag) {
    case 'Damage':
      return `Deal ${card.amount} damage`;
    case 'DamageAll':
      return `Deal ${card.amount} damage to every enemy ship`;
    case 'Repair':
      return `Restore ${card.amount} hull`;
    default:
      return undefined;
  }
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
  target,
  selected,
  targetable,
  aimed,
  onClick,
  onPointerDown,
}: {
  ship: Types.Ship;
  // The name a drop finds this ship by (see targeting.ts).
  target: string;
  selected?: boolean;
  targetable?: boolean;
  // A drag is over this ship and may be dropped on it.
  aimed?: boolean;
  onClick?: () => void;
  onPointerDown?: PointerEventHandler<HTMLElement>;
}) {
  const damaged = ship.hull < ship.maxHull;
  const change = useHullChange(ship.hull);
  const classes = [
    'unit',
    !ship.ready && 'idle',
    selected && 'selected',
    targetable && 'targetable',
    aimed && 'aimed',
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
      data-target={target}
      onClick={onClick}
      onPointerDown={onPointerDown}
      type="button"
    >
      <span className="unit-ring" />
      {/* The key restarts the animation every time the hull changes. */}
      <span className={`unit-art ${change ?? ''}`} key={ship.hull}>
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

// The face of a card. A ship card is a blueprint with the ship's numbers
// down a rail. A spell card has its own frame: four cut corners, the art in
// a round scope, and its effect written out instead of attack and hull.
function CardFace({ card }: { card: Types.HandCard }) {
  if (card.kind.tag !== 'Ship') {
    return (
      <span className="card">
        <span className="card-art">
          <SpellArt name={card.name} />
        </span>
        <span className="card-cost">
          <Stat kind="cost" value={card.cost} />
        </span>
        <span className="card-title">
          <span className="card-name">{card.name}</span>
          <span className="card-text">{effectOf(card)}</span>
        </span>
      </span>
    );
  }
  const weight = weightClass(card.cost);
  return (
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
  );
}

// The classes that pick a card's frame and trim colour.
function frameOf(card: Types.HandCard) {
  return card.kind.tag === 'Ship'
    ? `weight-${weightClass(card.cost)}`
    : `spell spell-${card.kind.tag.toLowerCase()}`;
}

// A card in your hand. A click plays a ship. A click arms a spell instead,
// and `onCast` adds the button that casts an armed spell with no target.
export function HandCard({
  card,
  playable,
  armed,
  away,
  onClick,
  onPointerDown,
  onCast,
}: {
  card: Types.HandCard;
  playable: boolean;
  armed: boolean;
  // The card is out of the hand: being carried, or on its way to the server.
  away: boolean;
  onClick: () => void;
  onPointerDown?: PointerEventHandler<HTMLElement>;
  onCast?: () => void;
}) {
  const effect = effectOf(card);
  const classes = ['hand-card', frameOf(card), armed && 'armed', away && 'away']
    .filter(Boolean)
    .join(' ');
  return (
    <span className="hand-slot">
      <button
        aria-label={
          effect
            ? `${card.name}, cost ${card.cost}, ${effect}`
            : describe(card.name, card, card.shield)
        }
        aria-pressed={effect ? armed : undefined}
        className={classes}
        disabled={!playable}
        onClick={onClick}
        onPointerDown={onPointerDown}
        type="button"
      >
        <CardFace card={card} />
      </button>
      {onCast && (
        <button className="cast" onClick={onCast} type="button">
          Cast
        </button>
      )}
    </span>
  );
}

// The card you are carrying out of your hand. It is drawn over the page
// instead of moving the card in the hand, because the hand clips whatever
// leaves it once it scrolls.
export function DraggedCard({
  card,
  drag,
}: {
  card: Types.HandCard;
  drag: Drag<unknown>;
}) {
  const classes = ['hand-card', 'dragged-card', frameOf(card)];
  if (drag.returning) classes.push('returning');
  return (
    <span
      className={classes.join(' ')}
      style={{
        left: drag.box.left,
        top: drag.box.top,
        translate: `${drag.dx}px ${drag.dy}px`,
      }}
    >
      <CardFace card={card} />
    </span>
  );
}
