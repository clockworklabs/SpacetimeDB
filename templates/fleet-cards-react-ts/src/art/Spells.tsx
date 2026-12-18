import type { ReactNode } from 'react';
import { CardCode } from '../../spacetimedb/src/codes';
import { Mirrored } from './Ships';

type Place = { x: number; y: number; turn: number };

function Missile({ x, y, turn, size }: Place & { size: number }) {
  return (
    <g transform={`translate(${x} ${y}) rotate(${turn}) scale(${size})`}>
      <g className="flame">
        <path d="M-8 24Q-13 60 -2 120H2Q13 60 8 24Z" opacity="0.35" />
        <path d="M-6 24Q-9 50 0 84Q9 50 6 24Z" />
        <path className="hot" d="M-4 24Q-5 42 0 60Q5 42 4 24Z" />
      </g>
      <path d="M-6 8L-15 22V27L-6 23Z" fill="#c93038" />
      <path d="M6 8L15 22V27L6 23Z" fill="#74141c" />
      <path d="M-6 -16H6V24H-6Z" fill="#eef1f8" />
      <path d="M1 -16H6V24H1Z" fill="#9aa5ba" stroke="none" />
      <path d="M0 -34Q6 -25 6 -16H-6Q-6 -25 0 -34Z" fill="#ff4b45" />
      <path d="M0 -34Q6 -25 6 -16H1Z" fill="#a3161f" stroke="none" />
      <path d="M-6 -11H6V-7H-6ZM-5 24H5L3.6 28H-3.6Z" />
      <path className="seam" d="M-2 1V14M-6 17H6" />
    </g>
  );
}

function MissileStrike() {
  return (
    <>
      <Missile x={31} y={62} turn={62} size={0.68} />
      <Missile x={109} y={98} turn={24} size={0.68} />
      <Missile x={70} y={81} turn={45} size={1.34} />
    </>
  );
}

function CaughtShip({ x, y, turn }: Place) {
  return (
    <g transform={`translate(${x} ${y}) rotate(${turn})`}>
      <path d="M0 -15L5 0L15 9L4 8L0 13L-4 8L-15 9L-5 0Z" />
      <path d="M0 -15L5 0L15 9" fill="none" stroke="#ffc24a" />
    </g>
  );
}

function FlakBurst() {
  return (
    <>
      <circle className="shock" cx="75" cy="76" r="52" />
      <CaughtShip x={34} y={34} turn={-40} />
      <CaughtShip x={122} y={78} turn={70} />
      <CaughtShip x={52} y={128} turn={200} />
    </>
  );
}

function RepairDrones() {
  return (
    <>
      <path d="M44 104H106L114 138H36Z" fill="#8fb3a6" />
      <path d="M58 108L70 116L64 126L76 138H92L86 124L96 114L88 106Z" />
      <g className="weld">
        <path d="M55 78L72 112M95 78L78 112" />
        <path
          className="hot"
          d="M75 100L78 110L88 113L78 116L75 126L72 116L62 113L72 110Z"
          stroke="none"
        />
      </g>
      <Mirrored width={150}>
        <path d="M34 44H54L63 53V69L54 78H34L25 69V53Z" fill="#f1fff8" />
        <path d="M44 44H54L63 53V61H44Z" fill="#54c98f" />
        <path d="M27 42L35 33H53L61 42Z" fill="#2c7d5b" />
        <path d="M50 76L58 72L62 80L54 84Z" fill="#2c7d5b" />
        <circle cx="44" cy="62" r="9" />
        <circle cx="44" cy="62" r="5" fill="#c9ffe4" />
      </Mirrored>
      <path d="M70 16H80V26H90V36H80V46H70V36H60V26H70Z" fill="#fff" />
    </>
  );
}

function UnknownSpell() {
  return (
    <>
      <path d="M75 26L92 75L75 124L58 75Z" fill="#fff" />
      <path d="M75 50L84 75L75 100L66 75Z" />
    </>
  );
}

const SPELLS: Partial<Record<CardCode, () => ReactNode>> = {
  [CardCode.MissileStrike]: MissileStrike,
  [CardCode.FlakBurst]: FlakBurst,
  [CardCode.RepairDrones]: RepairDrones,
};

// Drawn on the card's whole picture, 150 by 150.
export function SpellArt({ card }: { card: number }) {
  const Drawing = SPELLS[card as CardCode] ?? UnknownSpell;
  return (
    <g className="spell-art">
      <Drawing />
    </g>
  );
}
