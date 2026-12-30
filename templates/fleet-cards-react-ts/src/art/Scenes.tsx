import type { CSSProperties, ReactNode } from 'react';
import { CardCode } from '../../spacetimedb/src/codes';
import { PaintedShip } from './Painted';
import './scenes.css';
import { SpellArt } from './Spells';

type Scene = {
  // The colour of the card's text panel. A spell uses its own tint.
  accent?: string;
  sky: string;
  // Drawn on the whole picture, 150 wide.
  back: ReactNode;
  // The ship's centre, size and heading.
  pose?: { x: number; y: number; size: number; turn: number };
  // Drawn on the ship's own 120 by 120 grid, so they turn with it.
  under?: ReactNode;
  over?: ReactNode;
};

type Numbers<Key extends string> = Record<Key, number>;

function Stars() {
  return (
    <path
      className="stars"
      d="M66 14h.01M88 34h.01M22 52h.01M134 46h.01M118 70h.01M14 92h.01M46 78h.01M100 12h.01M54 40h.01M140 84h.01M78 6h.01M126 22h.01"
    />
  );
}

function Planet({
  x,
  y,
  r,
  fill,
}: Numbers<'x' | 'y' | 'r'> & { fill: string }) {
  return (
    <g className="planet">
      <circle cx={x} cy={y} r={r + 4} opacity="0.18" />
      <circle cx={x} cy={y} r={r} style={{ fill }} />
    </g>
  );
}

const BURST =
  '0,-10 1.6,-4 5,-8.7 4,-3 10,-4 4.6,-.6 9,3 4,2.6 5.6,8 1.8,4.4 0,10 -1.8,4.4 -6,7.4 -4,2.4 -9.6,2 -4.6,-.8 -8,-5.6 -3.4,-3.4 -3.6,-9 -1.4,-4.4';

function Blast({ x, y, r }: Numbers<'x' | 'y' | 'r'>) {
  return (
    <g className="burst" transform={`translate(${x} ${y}) scale(${r / 10})`}>
      <polygon points={BURST} />
      <polygon points={BURST} transform="rotate(12) scale(.68)" />
      <polygon points={BURST} transform="rotate(24) scale(.38)" />
    </g>
  );
}

function Rock({ x, y, size, turn }: Numbers<'x' | 'y' | 'size' | 'turn'>) {
  return (
    <g
      className="rock"
      transform={`translate(${x} ${y}) rotate(${turn}) scale(${size / 10})`}
    >
      <path d="M-10 -4L-4 -10L5 -8L10 -1L7 7L-2 10L-8 6Z" />
      <path className="lit" d="M-10 -4L-4 -10L5 -8L0 -3L-5 2Z" />
    </g>
  );
}

// For a card with no scene of its own.
const SPACE: Scene = {
  sky: 'linear-gradient(#05070a, color-mix(in srgb, var(--tint) 40%, #0a0d12))',
  back: (
    <>
      <Stars />
      <Planet x={112} y={176} r={88} fill="#10151d" />
    </>
  ),
};

const SCENES: Partial<Record<CardCode, Scene>> = {
  // Lifting a live core out of a dead station.
  [CardCode.ScrapDrone]: {
    accent: '#ffad42',
    sky: 'radial-gradient(circle at 55% 58%, #b9f2e6 0 14%, #2f7f86 45%, #0c2833 85%)',
    back: (
      <>
        <g className="station">
          <path d="M150 34A62 62 0 0 0 64 118" strokeWidth="11" />
          <path
            d="M150 52A46 46 0 0 0 82 122M123 36L128 56M101 45L110 62M82 62L96 73M71 84L88 88"
            strokeWidth="3.4"
          />
        </g>
        <Rock x={24} y={84} size={8} turn={20} />
        <Rock x={14} y={60} size={5} turn={80} />
        <Rock x={130} y={100} size={7} turn={-30} />
        <path d="M0 106L14 101L24 112L40 119V126H0Z" fill="#030a0f" />
      </>
    ),
    pose: { x: 74, y: 74, size: 104, turn: -12 },
    over: (
      <g className="core">
        <path d="M46 20L54 11L68 13L74 24L66 33L51 32Z" fill="#59657d" />
        <path d="M46 20L54 11L68 13L60 22Z" fill="#b4c0d6" />
        <path className="hot" d="M55 24L63 17L69 24L60 29Z" />
        <path className="sparks" d="M80 10L86 5M82 20H89M40 10L34 5M58 3V-5" />
      </g>
    ),
  },
  // Too fast for the stars, firing as it goes.
  [CardCode.LaserScout]: {
    accent: '#58c9ff',
    sky: 'linear-gradient(200deg, #0b0a2a 15%, #4a1f78 60%, #d5588f)',
    back: (
      <path
        className="streaks"
        d="M-10 70L80 0M-10 100L120 -2M-10 130L150 4M20 130L160 20M60 130L160 52M100 130L160 83"
      />
    ),
    pose: { x: 64, y: 70, size: 112, turn: 52 },
    under: <path className="beam" d="M60 2V-70" />,
  },
  // Shooting its way through the rocks.
  [CardCode.ShotgunCorvette]: {
    accent: '#f2cf4a',
    sky: 'linear-gradient(160deg, #0a1220 20%, #33506b 70%, #7fa0b0)',
    back: (
      <>
        <Stars />
        <Rock x={132} y={30} size={20} turn={10} />
        <Rock x={60} y={14} size={10} turn={60} />
        <Rock x={18} y={96} size={17} turn={100} />
        <Rock x={136} y={104} size={11} turn={-40} />
        <Blast x={112} y={20} r={15} />
      </>
    ),
    pose: { x: 70, y: 76, size: 100, turn: 34 },
    under: (
      <>
        <Blast x={60} y={2} r={11} />
        <Blast x={28} y={10} r={8} />
        <Blast x={92} y={10} r={8} />
      </>
    ),
  },
  // Holding its field over a desert world at dusk.
  [CardCode.ShieldTender]: {
    accent: '#3fe0cb',
    sky: 'linear-gradient(#1b1238, #7d4560 55%, #f0b87c)',
    back: (
      <>
        <Stars />
        <circle cx="122" cy="84" r="13" fill="#ffe9c4" />
        <path
          d="M0 104L22 92L44 101L70 94L98 103L124 95L150 102V126H0Z"
          fill="#6d3a3c"
        />
        <path d="M0 114L30 106L64 115L104 108L150 116V126H0Z" fill="#38202c" />
      </>
    ),
    pose: { x: 75, y: 63, size: 90, turn: 14 },
  },
  // Broadside over a gas giant.
  [CardCode.MissileFrigate]: {
    accent: '#7fb0ff',
    sky: 'linear-gradient(170deg, #1a0c08 10%, #9a4a1c 60%, #f0b054)',
    back: (
      <>
        <Planet x={34} y={130} r={84} fill="#c8752e" />
        <path
          className="bands"
          d="M-40 78Q34 60 108 88M-44 96Q34 78 114 106M-46 114Q34 96 118 124"
        />
        <path
          className="trails"
          d="M96 70Q112 50 118 20M108 78Q132 62 142 34"
        />
        <path
          className="tips"
          d="M118 20L114 11L121 6L123 16ZM142 34L139 25L146 21L147 31Z"
        />
      </>
    ),
    pose: { x: 66, y: 66, size: 106, turn: 22 },
  },
  // Alone in front of the moon, already on target.
  [CardCode.Sniper]: {
    accent: '#d8e06a',
    sky: 'linear-gradient(#04060c, #101a2c)',
    back: (
      <>
        <Stars />
        <Planet x={60} y={80} r={50} fill="#d9dccf" />
        <g fill="#b4b8ac">
          <circle cx="34" cy="62" r="9" />
          <circle cx="84" cy="108" r="11" />
          <circle cx="30" cy="96" r="5" />
          <circle cx="88" cy="56" r="5" />
        </g>
        <g className="sight">
          <circle cx="126" cy="20" r="9" />
          <path d="M126 5V15M126 25V35M111 20H121M131 20H141" />
        </g>
      </>
    ),
    pose: { x: 66, y: 76, size: 104, turn: 47 },
    under: <path className="beam" d="M60 0V-26" />,
  },
  // Head on, taking every shot.
  [CardCode.ArmoredCruiser]: {
    accent: '#e9b95a',
    sky: 'linear-gradient(200deg, #050f24 15%, #124a80 65%, #69bfe6)',
    back: (
      <>
        <Stars />
        <Planet x={20} y={26} r={17} fill="#2c6ea6" />
        <path
          className="shots"
          d="M150 4L122 24M150 62L130 62M0 88L24 80M6 126L32 104M150 112L126 98"
        />
        <Blast x={119} y={27} r={9} />
        <Blast x={30} y={103} r={8} />
      </>
    ),
    pose: { x: 75, y: 63, size: 94, turn: 0 },
  },
  // Leaving a burning city behind.
  [CardCode.Bomber]: {
    accent: '#c98aff',
    sky: 'linear-gradient(#050918, #14264f 50%, #8a3a3a 78%, #f0803a 92%)',
    back: (
      <>
        <Stars />
        <Planet x={75} y={246} r={150} fill="#2a1114" />
        <path
          className="lights"
          d="M-37 108H150M-12 112H150M-55 115H150M-24 119H150M-70 123H150"
        />
        <Blast x={31} y={105} r={14} />
        <Blast x={9} y={113} r={8} />
        <Blast x={120} y={111} r={7} />
        <g className="bombs">
          <path d="M28 56L24 70M19 72L14 88" />
          <path d="M22 66L28 68L24 77ZM12 84L18 86L14 94Z" />
        </g>
      </>
    ),
    pose: { x: 86, y: 53, size: 116, turn: 30 },
  },
  [CardCode.MissileStrike]: {
    sky: 'radial-gradient(circle at 82% 14%, #ff7a2c, #7d1a1c 38%, #2c080c 80%)',
    back: (
      <>
        <path
          className="hulk"
          d="M92 -4L104 12L99 22L112 30L120 24L134 44L154 46V-4Z"
        />
        <path
          className="streaks"
          d="M112 32L60 84M128 40L96 112M100 22L30 50M104 16L46 22"
        />
        <Blast x={121} y={21} r={27} />
      </>
    ),
  },
  [CardCode.FlakBurst]: {
    sky: 'radial-gradient(circle, #ffb04a, #a8301c 34%, #2c070c 78%)',
    back: (
      <>
        <Blast x={24} y={62} r={12} />
        <Blast x={130} y={34} r={14} />
        <Blast x={122} y={122} r={12} />
        <Blast x={34} y={126} r={9} />
        <Blast x={78} y={18} r={8} />
        <Blast x={75} y={76} r={56} />
      </>
    ),
  },
  [CardCode.RepairDrones]: {
    sky: 'radial-gradient(circle at 50% 56%, #7ff0b4, #1a7a55 36%, #052019 80%)',
    back: (
      <>
        <Stars />
        <path d="M0 112L30 104H120L150 112V150H0Z" fill="#0a3327" />
        <path
          className="deck-lines"
          d="M0 126H150M0 139H150M40 104L26 150M110 104L124 150M75 104V150"
        />
      </>
    ),
  },
};

function Ship({ card, scene }: { card: number; scene: Scene }) {
  const { x, y, size, turn } = scene.pose ?? {
    x: 75,
    y: 63,
    size: 96,
    turn: 24,
  };
  return (
    <span
      className="card-ship"
      style={{
        left: x - size / 2,
        top: y - size / 2,
        width: size,
        rotate: `${turn}deg`,
      }}
    >
      <svg viewBox="0 0 120 120" aria-hidden="true">
        {scene.under}
      </svg>
      <PaintedShip card={card} flying />
      <svg viewBox="0 0 120 120" aria-hidden="true">
        {scene.over}
      </svg>
    </span>
  );
}

// A card's picture and colours, with its text and numbers as children.
export function SceneCard({
  card,
  spell,
  shield,
  children,
}: {
  card: number;
  spell: boolean;
  shield: boolean;
  children: ReactNode;
}) {
  const scene = SCENES[card as CardCode] ?? SPACE;
  return (
    <span
      className="card"
      style={{ '--accent': scene.accent } as CSSProperties}
    >
      <span className="card-scene" style={{ background: scene.sky }}>
        <svg viewBox={spell ? '0 0 150 150' : '0 0 150 126'} aria-hidden="true">
          {scene.back}
          {spell && <SpellArt card={card} />}
          {shield && (
            <path
              className="card-shield"
              d="M75 4L126 33.5V92.5L75 122L24 92.5V33.5Z"
            />
          )}
        </svg>
        {!spell && <Ship card={card} scene={scene} />}
      </span>
      {children}
    </span>
  );
}
