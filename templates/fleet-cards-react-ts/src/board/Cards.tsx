import {
  forwardRef,
  type CSSProperties,
  type PointerEvent,
  type PointerEventHandler,
} from 'react';
import { CardFrame } from '../art/CardFrame';
import './Cards.css';
import { Emblem } from '../art/Emblem';
import { AttackMark, EnergyCrystal, HullPlate } from '../art/Icons';
import { FleetMark } from '../art/Motherships';
import { ShipArt } from '../art/Ships';
import { SpellArt } from '../art/Spells';
import type * as Types from '../module_bindings/types';
import { PIECES, type Box } from '../motion/animate';
import type { Drag } from './useDrag';

function weightClass(cost: number) {
  if (cost <= 2) return 1;
  if (cost <= 4) return 2;
  return 3;
}

export type CardLook = Omit<Types.HandCard, 'id' | 'gameId' | 'aim'>;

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
  target: string;
  ready?: boolean;
  selected?: boolean;
  targetable?: boolean;
  aimed?: boolean;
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
      // aria-disabled, not disabled, keeps the ship reachable by keyboard.
      aria-disabled={!onClick}
      className={classes}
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
          <ShipArt card={ship.definitionId} />
        </Emblem>
      </span>
      <span
        className="unit-name"
        style={lettersOf(ship.name)}
        title={ship.text ? `${ship.name}: ${ship.text}` : ship.name}
      >
        <span className="unit-name-text">{ship.name}</span>
        {ship.text && <span aria-hidden="true" className="unit-ability" />}
      </span>
      <span className="unit-stats">
        <Stat kind="attack" value={ship.attack} />
        <Stat kind="hull" value={ship.hull} damaged={damaged} />
      </span>
    </button>
  );
}

// CSS cannot fit text to its box, so Cards.css scales by letter count.
const lettersOf = (text: string) =>
  ({ '--letters': text.length }) as CSSProperties;

function CardFace({ card }: { card: CardLook }) {
  const ship = card.type.tag === 'Ship';
  const keywords = ship
    ? [card.shield && 'Shield', card.charge && 'Charge'].filter(word => word)
    : [];
  const written = [...keywords, card.text].filter(word => word).join('. ');
  return (
    <span className={written ? 'card has-ability' : 'card'}>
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
            <ShipArt card={card.definitionId} />
          </Emblem>
        ) : (
          <Emblem seed={card.name} spell holo={card.holo}>
            <SpellArt card={card.definitionId} />
          </Emblem>
        )}
      </span>
      {written && (
        <span className="card-ability" style={lettersOf(written)}>
          <span>
            {keywords.length > 0 && (
              <span className="card-keyword">
                {keywords.join('. ')}
                {card.text && '. '}
              </span>
            )}
            {card.text}
          </span>
        </span>
      )}
      <span className="card-name" style={lettersOf(card.name)}>
        {card.name}
      </span>
      <span className="card-foot">
        {ship ? (
          <>
            <Stat kind="attack" value={card.attack} />
            <Stat kind="hull" value={card.hull} />
          </>
        ) : (
          <span className="card-type">Spell</span>
        )}
      </span>
    </span>
  );
}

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
      className={ship.holo ? 'wreck holo' : 'wreck'}
      style={
        {
          left: box.left,
          top: box.top,
          width: box.width,
          '--delay': `${delay}ms`,
          '--power': Math.min(1, ship.maxHull / 6),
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
          <ShipArt card={ship.definitionId} />
        </Emblem>
      </span>
      <span className="wreck-glow" />
      <span className="wreck-burst" />
      <span className="wreck-shock" />
      {PIECES.map(({ x, y, turn }, index) => (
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

export function DeckPile({ count }: { count: number }) {
  return (
    <span className="deck-pile">
      {Array.from({ length: Math.min(3, count) }, (_, index) => (
        <CardBack key={index} />
      ))}
    </span>
  );
}

function lookOf(card: CardLook) {
  return [
    card.type.tag === 'Spell' && (card.harm ? 'spell harm' : 'spell'),
    card.holo && 'holo',
  ];
}

// Where the mouse is on a holo card, from 0 to 1, for its tilt and sheen.
function lean(event: PointerEvent<HTMLElement>) {
  if (event.pointerType !== 'mouse') return;
  const card = event.currentTarget;
  const box = card.getBoundingClientRect();
  const x = (event.clientX - box.left) / box.width;
  const y = (event.clientY - box.top) / box.height;
  card.style.setProperty('--lean-x', x.toFixed(3));
  card.style.setProperty('--lean-y', y.toFixed(3));
}

function straighten(event: PointerEvent<HTMLElement>) {
  event.currentTarget.style.removeProperty('--lean-x');
  event.currentTarget.style.removeProperty('--lean-y');
}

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
        aria-label={describe({ ...card, ship: card.type.tag === 'Ship' })}
        aria-pressed={armed}
        className={classes}
        disabled={!playable}
        onClick={onClick}
        onPointerDown={onPointerDown}
        onPointerMove={card.holo ? lean : undefined}
        onPointerLeave={card.holo ? straighten : undefined}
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

// Drawn over the page because the scrolling hand clips its children.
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
