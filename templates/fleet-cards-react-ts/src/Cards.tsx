import {
  forwardRef,
  type CSSProperties,
  type PointerEventHandler,
} from 'react';
import { CardFrame } from './art/CardFrame';
import './Cards.css';
import { Emblem } from './art/Emblem';
import { AttackMark, EnergyCrystal, HullPlate } from './art/Icons';
import { FleetMark } from './art/Motherships';
import { ShipArt } from './art/Ships';
import { SpellArt } from './art/Spells';
import type * as Types from './module_bindings/types';
import type { Box } from './motion/animate';
import type { Drag } from './useDrag';

// Cards are grouped into three weight classes by cost. The class picks the
// number of bars in the notches on the card's sides.
function weightClass(cost: number) {
  if (cost <= 2) return 1;
  if (cost <= 4) return 2;
  return 3;
}

// What it takes to draw a card's face. A card in your hand has it, and so
// does a move that played a card, which is how a card the enemy played can
// be shown. `text`, what the card's abilities do, is written by the
// server.
export type CardLook = Pick<
  Types.HandCard,
  | 'name'
  | 'cost'
  | 'kind'
  | 'attack'
  | 'hull'
  | 'shield'
  | 'charge'
  | 'text'
  | 'harm'
  | 'holo'
>;

// The name a screen reader announces for a ship or card, since the art and
// the stat shapes carry no text of their own.
function describe({
  name,
  cost,
  attack,
  hull,
  maxHull,
  shield,
  charge,
  text,
  holo,
  ready,
  ship,
}: {
  name: string;
  cost?: number;
  attack: number;
  hull: number;
  maxHull?: number;
  shield: boolean;
  charge?: boolean;
  text: string;
  holo: boolean;
  ready?: boolean;
  ship: boolean;
}) {
  const parts = [name];
  if (cost !== undefined) parts.push(`cost ${cost}`);
  if (ship) {
    parts.push(`attack ${attack}`);
    parts.push(
      maxHull !== undefined && hull < maxHull
        ? `hull ${hull} of ${maxHull}`
        : `hull ${hull}`
    );
  }
  if (shield) parts.push('shield');
  if (charge) parts.push('charge');
  if (text) parts.push(text);
  if (ready) parts.push('ready');
  if (holo) parts.push('holographic');
  return parts.join(', ');
}

// One number beside its shape: a crystal for cost, a burst for attack, an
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

// A ship in play. It is drawn as its emblem, not as a small card: the grey
// ring around the ship is its hull, one segment for each point.
export function ShipUnit({
  ship,
  target,
  ready,
  selected,
  targetable,
  aimed,
  landing,
  onClick,
  onPointerDown,
}: {
  ship: Types.Ship;
  // The name a drop finds this ship by (see targeting.ts).
  target: string;
  // One of your ships that can attack this turn.
  ready?: boolean;
  selected?: boolean;
  targetable?: boolean;
  // A drag is over this ship and may be dropped on it.
  aimed?: boolean;
  // You saw it played, so it lands when it first appears.
  landing?: boolean;
  onClick?: () => void;
  onPointerDown?: PointerEventHandler<HTMLElement>;
}) {
  const damaged = ship.hull < ship.maxHull;
  const classes = [
    'unit',
    !ship.ready && 'idle',
    selected && 'selected',
    targetable && 'targetable',
    aimed && 'aimed',
    ready && !targetable && 'can-attack',
    landing && 'landing',
  ]
    .filter(Boolean)
    .join(' ');

  return (
    <button
      aria-label={describe({
        ...ship,
        ready: Boolean(ready) && !targetable,
        ship: true,
      })}
      aria-pressed={ready && !targetable ? Boolean(selected) : undefined}
      // Not `disabled`, so keyboard users can still reach the ship and hear
      // its stats when it cannot act.
      aria-disabled={!onClick}
      className={classes}
      // `data-slide` marks what useBoardMotion moves.
      data-slide={target}
      data-target={target}
      onClick={onClick}
      onPointerDown={onPointerDown}
      type="button"
    >
      <span className="unit-ring" />
      <span className="unit-art">
        <Emblem
          seed={ship.name}
          hull={ship.hull}
          maxHull={ship.maxHull}
          shield={ship.shield}
          holo={ship.holo}
        >
          <ShipArt name={ship.name} />
        </Emblem>
      </span>
      <span className="unit-name" title={ship.text || undefined}>
        {ship.name}
        {/* A ship with abilities is marked beside its name, which shows
            what they do on hover. */}
        {ship.text && <span aria-hidden="true" className="unit-ability" />}
      </span>
      <span className="unit-stats">
        <Stat kind="attack" value={ship.attack} />
        <Stat kind="hull" value={ship.hull} damaged={damaged} />
      </span>
    </button>
  );
}

// The name and the effect sit in boxes of a fixed size on the card. CSS
// cannot size type to its box, so each is told how many letters it holds,
// and its rule in Cards.css shrinks a long one until it fits.
const lettersOf = (text: string) =>
  ({ '--letters': text.length }) as CSSProperties;

// The face of a card, top to bottom: the cost in its tab, the emblem, the
// name, and at the foot a ship's numbers or what a spell does. A ship with
// abilities has a smaller emblem, with what they do written under it.
function CardFace({ card }: { card: CardLook }) {
  const ship = card.kind.tag === 'Ship';
  return (
    <span className={ship && card.text ? 'card has-ability' : 'card'}>
      <CardFrame weight={ship ? weightClass(card.cost) : undefined} />
      <span className="card-cost">
        <Stat kind="cost" value={card.cost} />
      </span>
      <span className="card-art">
        {ship ? (
          <Emblem
            seed={card.name}
            hull={card.hull}
            maxHull={card.hull}
            shield={card.shield}
            holo={card.holo}
          >
            <ShipArt name={card.name} />
          </Emblem>
        ) : (
          <Emblem seed={card.name} spell holo={card.holo}>
            <SpellArt name={card.name} />
          </Emblem>
        )}
      </span>
      {ship && card.text && (
        <span className="card-ability" style={lettersOf(card.text)}>
          {card.text}
        </span>
      )}
      <span className="card-name" style={lettersOf(card.name)}>
        {card.name}
      </span>
      {ship ? (
        <span className="card-foot">
          <Stat kind="attack" value={card.attack} />
          <Stat kind="hull" value={card.hull} />
          {card.shield && <span className="card-keyword">Shield</span>}
          {card.charge && <span className="card-keyword">Charge</span>}
        </span>
      ) : (
        <span className="card-foot card-text" style={lettersOf(card.text)}>
          {card.text}
        </span>
      )}
    </span>
  );
}

// The pieces a destroyed ship throws off: which way each flies, as a part
// of the wreck's width, and how far it turns.
const FRAGMENTS = [
  { x: -0.9, y: -0.5, turn: -160 },
  { x: -0.3, y: -1.0, turn: 120 },
  { x: 0.5, y: -0.9, turn: 200 },
  { x: 1.0, y: -0.2, turn: -90 },
  { x: 0.8, y: 0.7, turn: 150 },
  { x: 0.1, y: 1.0, turn: -200 },
  { x: -0.7, y: 0.8, turn: 110 },
  { x: -1.0, y: 0.1, turn: -130 },
];

// A ship that has just been destroyed, drawn where it was. Its emblem
// flares and is gone, a ring in its side's colour bursts out of it, and
// pieces of it fly off. It waits `delay` milliseconds for whatever
// destroyed it to arrive. It is not a `.unit`, so nothing can aim at it.
export function ShipWreck({
  ship,
  box,
  delay,
}: {
  ship: Types.Ship;
  box: Box;
  delay: number;
}) {
  return (
    <span
      aria-hidden="true"
      className="wreck"
      style={
        {
          left: box.left,
          top: box.top,
          width: box.width,
          '--delay': `${delay}ms`,
        } as CSSProperties
      }
    >
      <span className="wreck-ship">
        <Emblem
          seed={ship.name}
          hull={0}
          maxHull={ship.maxHull}
          holo={ship.holo}
        >
          <ShipArt name={ship.name} />
        </Emblem>
      </span>
      <span className="wreck-burst" />
      {FRAGMENTS.map(({ x, y, turn }, index) => (
        <span
          className="wreck-piece"
          key={index}
          style={
            { '--x': x, '--y': y, '--turn': `${turn}deg` } as CSSProperties
          }
        />
      ))}
    </span>
  );
}

// The back of a card: the same glass and frame as the face, around the
// emblem of your fleet.
function CardBack() {
  return (
    <span className="card card-back">
      <CardFrame back />
      <span className="card-art">
        <Emblem seed="fleet">
          <FleetMark />
        </Emblem>
      </span>
    </span>
  );
}

// Your deck, face down beside your hand. The pile is at most three cards
// high, and thins out as the deck runs down.
export function DeckPile({ count }: { count: number }) {
  return (
    <span className="deck-pile">
      {Array.from({ length: Math.min(3, count) }, (_, index) => (
        <CardBack key={index} />
      ))}
    </span>
  );
}

// The classes that set a card's look (see `.hand-card` in Cards.css). A
// spell card is tinted red if it does damage and green if not, and a ship
// card is plain glass. A rare holographic edition of either is foil.
function lookOf(card: CardLook) {
  return [
    card.kind.tag === 'Spell' && (card.harm ? 'spell harm' : 'spell'),
    card.holo && 'holo',
  ];
}

// A card in your hand. A click picks it up, and `onCast` adds the button
// that casts a picked-up spell with no target.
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
  const classes = [
    'hand-card',
    ...lookOf(card),
    armed && 'armed',
    away && 'away',
  ]
    .filter(Boolean)
    .join(' ');
  return (
    <span className="hand-slot" data-slide={`card:${card.id}`}>
      <button
        aria-label={describe({ ...card, ship: card.kind.tag === 'Ship' })}
        aria-pressed={armed}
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

// A card on its own over the page, not in the hand: the one you are
// carrying, or one that has just been played.
export const LooseCard = forwardRef<
  HTMLSpanElement,
  { card: CardLook; className: string; style?: CSSProperties }
>(function LooseCard({ card, className, style }, ref) {
  const classes = ['hand-card', className, ...lookOf(card)].filter(Boolean);
  return (
    <span className={classes.join(' ')} ref={ref} style={style}>
      <CardFace card={card} />
    </span>
  );
});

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
  return (
    <LooseCard
      card={card}
      className={drag.returning ? 'dragged-card returning' : 'dragged-card'}
      style={{
        left: drag.box.left,
        top: drag.box.top,
        translate: `${drag.dx}px ${drag.dy}px`,
      }}
    />
  );
}
