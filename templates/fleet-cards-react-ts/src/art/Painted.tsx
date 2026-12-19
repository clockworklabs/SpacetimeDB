import type { CSSProperties, ReactNode } from 'react';
import { CardCode } from '../../spacetimedb/src/codes';
import { MothershipArt } from './Motherships';
import './painted.css';
import { ShipArt } from './Ships';

type Livery = {
  colours: [light: string, main: string, dark: string, lamp: string];
  // Where the flames come out, on the ship's own grid.
  engines: [x: number, y: number, width: number, length: number][];
  flame?: string;
};

// For a ship with no livery of its own.
const PLAIN: Livery = {
  colours: ['#f4f6fc', '#b7c2d6', '#6f7d96', '#ffffff'],
  engines: [],
};

const LIVERIES: Partial<Record<CardCode, Livery>> = {
  [CardCode.ScrapDrone]: {
    colours: ['#f3f5fb', '#ffab3d', '#b5601f', '#8ff4ff'],
    engines: [[60, 90, 7, 30]],
  },
  [CardCode.LaserScout]: {
    colours: ['#f6f9ff', '#4cc4ff', '#1f6fae', '#fff3a8'],
    engines: [[60, 101, 6, 52]],
  },
  [CardCode.ShotgunCorvette]: {
    colours: ['#f3f1e6', '#f2cf4a', '#8d7a2c', '#ff8a3c'],
    engines: [
      [48, 99, 5, 24],
      [72, 99, 5, 24],
    ],
  },
  [CardCode.ShieldTender]: {
    colours: ['#f6f8fb', '#59d8c8', '#2b7f80', '#b6fff3'],
    engines: [[60, 98, 6, 26]],
  },
  [CardCode.MissileFrigate]: {
    colours: ['#f1f5ff', '#6f9ee8', '#34569a', '#ff6a4a'],
    engines: [
      [54, 104, 5, 26],
      [66, 104, 5, 26],
    ],
  },
  [CardCode.Sniper]: {
    colours: ['#b3bfd8', '#73829f', '#4f5d7c', '#e8f27a'],
    engines: [[60, 108, 5, 20]],
  },
  [CardCode.ArmoredCruiser]: {
    colours: ['#f4f2ec', '#d9aa4c', '#80602a', '#7fe3ff'],
    engines: [
      [50, 104, 6, 22],
      [70, 104, 6, 22],
    ],
  },
  [CardCode.Bomber]: {
    colours: ['#f4efff', '#a48be6', '#5b4699', '#ffb84d'],
    engines: [
      [60, 102, 9, 48],
      [41, 96, 5, 28],
      [79, 96, 5, 28],
    ],
    flame: '#b06cff',
  },
};

const CARRIER: Livery = {
  colours: ['#f4f6fc', '#5fd39a', '#2c7a5c', '#d8ffe8'],
  engines: [
    [120, 138, 12, 46],
    [90, 133, 6, 26],
    [150, 133, 6, 26],
  ],
};

const DREADNOUGHT: Livery = {
  colours: ['#f3e9e6', '#e0605a', '#7e2c35', '#ffc46b'],
  engines: [],
};

function Flame({ engine }: { engine: Livery['engines'][number] }) {
  const [x, y, width, length] = engine;
  const tongue = (w: number, l: number) =>
    `M${x - w} ${y}Q${x - w} ${y + l / 2} ${x} ${y + l}Q${x + w} ${y + l / 2} ${x + w} ${y}Z`;
  return (
    <>
      <path d={tongue(width, length)} opacity="0.55" />
      <path d={tongue(width * 0.8, length * 0.75)} />
      <path className="hot" d={tongue(width * 0.5, length * 0.55)} />
    </>
  );
}

function Painted({
  livery,
  flying,
  viewBox,
  children,
}: {
  livery: Livery;
  flying?: boolean;
  viewBox: string;
  children: ReactNode;
}) {
  const [light, main, dark, lamp] = livery.colours;
  return (
    <span
      className="painted"
      style={
        {
          '--light': light,
          '--main': main,
          '--dark': dark,
          '--lamp': lamp,
          '--flame': livery.flame,
        } as CSSProperties
      }
    >
      {flying && (
        <svg className="flame" viewBox={viewBox} aria-hidden="true">
          {livery.engines.map((engine, index) => (
            <Flame engine={engine} key={index} />
          ))}
        </svg>
      )}
      {children}
      <span className="painted-shade">{children}</span>
    </span>
  );
}

export function PaintedShip({
  card,
  flying,
}: {
  card: number;
  flying?: boolean;
}) {
  return (
    <Painted
      livery={LIVERIES[card as CardCode] ?? PLAIN}
      flying={flying}
      viewBox="0 0 120 120"
    >
      <ShipArt card={card} />
    </Painted>
  );
}

export function PaintedMothership({ enemy }: { enemy?: boolean }) {
  return (
    <Painted
      livery={enemy ? DREADNOUGHT : CARRIER}
      flying
      viewBox="0 0 240 150"
    >
      <MothershipArt enemy={enemy} />
    </Painted>
  );
}
