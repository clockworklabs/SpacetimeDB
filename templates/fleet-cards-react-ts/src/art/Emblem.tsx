import type { ReactNode } from 'react';
import './art.css';

// Everything in the game is shown as an emblem: a ship in play, the art on
// a card, the back of a card and the core of a mothership. They all share
// this one drawing, on a 120 x 120 grid: a ring of small glyphs, a grey
// ring, and a dark disc that holds a white mark. Only the mark and the kind
// of grey ring differ.
const CENTRE = 60;
const GLYPHS = 48;
const RING = 40.25;

const at = (radius: number, degrees: number) => {
  const angle = (degrees * Math.PI) / 180;
  return `${(CENTRE + radius * Math.cos(angle)).toFixed(2)} ${(
    CENTRE +
    radius * Math.sin(angle)
  ).toFixed(2)}`;
};

// The path of an arc. `sweep` continues a path along the arc from wherever
// the path has got to; `arc` starts a new one at the arc's first point.
const sweep = (radius: number, from: number, to: number) =>
  `A${radius} ${radius} 0 ${to - from > 180 ? 1 : 0} 1 ${at(radius, to)}`;
const arc = (radius: number, from: number, to: number) =>
  `M${at(radius, from)}${sweep(radius, from, to)}`;

// The glyph ring: a mark every five degrees, picked from a few strokes by a
// random number. The same seed always gives the same ring, so a ship keeps
// its glyphs from the card to the board.
function drawGlyphs(seed: string) {
  let state = [...seed].reduce((sum, letter) => sum + letter.charCodeAt(0), 7);
  const random = () => {
    state = (Math.imul(state, 1103515245) + 12345) & 0x7fffffff;
    return state / 0x7fffffff;
  };
  let path = '';
  for (let degrees = 0; degrees < 360; degrees += 5) {
    const roll = random();
    if (roll < 0.16) continue;
    if (roll < 0.42) {
      // A short tick.
      path += `M${at(GLYPHS - 1, degrees)}L${at(GLYPHS + 1.2, degrees)}`;
    } else if (roll < 0.6) {
      // A long tick.
      path += `M${at(GLYPHS - 1.6, degrees)}L${at(GLYPHS + 2.6, degrees)}`;
    } else if (roll < 0.8) {
      // A dash along the ring, inside or outside it.
      const radius = GLYPHS + (roll < 0.7 ? -1.2 : 1.8);
      path += arc(radius, degrees, degrees + 3.5);
    } else if (roll < 0.92) {
      // A hook.
      path += `M${at(GLYPHS + 2.4, degrees)}L${at(GLYPHS - 1, degrees)}`;
      path += sweep(GLYPHS - 1, degrees, degrees + 3);
    } else {
      // A bracket.
      path += `M${at(GLYPHS - 1.4, degrees)}L${at(GLYPHS + 2, degrees)}`;
      path += sweep(GLYPHS + 2, degrees, degrees + 3);
      path += `L${at(GLYPHS - 1.4, degrees + 3)}`;
    }
  }
  return path;
}

// Every emblem is drawn again whenever the board is, which while you drag
// is on every move of the pointer. A ring is only worked out once for each
// seed, and kept.
const rings = new Map<string, string>();
function glyphs(seed: string) {
  let ring = rings.get(seed);
  if (ring === undefined) {
    ring = drawGlyphs(seed);
    rings.set(seed, ring);
  }
  return ring;
}

// A ship's grey ring is its hull: one segment for each point, clockwise
// from the top. A lost point leaves a red outline.
function HullRing({ hull, maxHull }: { hull: number; maxHull: number }) {
  // The degrees left open between two segments.
  const gap = maxHull === 1 ? 0 : maxHull > 5 ? 4 : 5;
  const step = 360 / maxHull;
  return Array.from({ length: maxHull }, (_, index) => {
    const segment = arc(
      RING,
      -90 + step * index + gap / 2,
      // A full circle cannot be drawn as one arc.
      -90 + step * (index + 1) - gap / 2 - (maxHull === 1 ? 0.01 : 0)
    );
    return index < hull ? (
      <path className="emblem-ring" d={segment} key={index} />
    ) : (
      <g key={index}>
        <path className="emblem-ring lost" d={segment} />
        <path className="emblem-ring hollow" d={segment} />
      </g>
    );
  });
}

// A spell has no hull. Its ring is two thin circles with four blocks
// between them, so a spell never reads as a ship.
function SpellRing() {
  return (
    <>
      <circle className="emblem-ring thin" cx={CENTRE} cy={CENTRE} r="43.5" />
      <circle className="emblem-ring thin" cx={CENTRE} cy={CENTRE} r="37" />
      {[0, 90, 180, 270].map(degrees => (
        <path
          className="emblem-ring block"
          d={arc(RING, degrees - 12, degrees + 12)}
          key={degrees}
        />
      ))}
    </>
  );
}

const SHIELD = [-90, -30, 30, 90, 150, 210];

export function Emblem({
  seed,
  hull,
  maxHull,
  spell,
  shield,
  holo,
  children,
}: {
  // What the glyph ring is generated from: the name of the ship or spell.
  seed: string;
  // Given both, the grey ring is cut into hull points.
  hull?: number;
  maxHull?: number;
  spell?: boolean;
  shield?: boolean;
  // A holographic edition: the mark is drawn as a hologram (see art.css).
  holo?: boolean;
  // The white mark in the middle.
  children: ReactNode;
}) {
  return (
    <span className={holo ? 'emblem holo' : 'emblem'}>
      <svg viewBox="0 0 120 120" aria-hidden="true">
        {shield && (
          <path
            className="emblem-shield"
            d={
              `M${SHIELD.map(degrees => at(59, degrees)).join('L')}Z` +
              SHIELD.map(
                degrees => `M${at(59, degrees)}L${at(53, degrees)}`
              ).join('')
            }
          />
        )}
        <path className="emblem-glyphs" d={glyphs(seed)} />
        <circle className="emblem-disc" cx={CENTRE} cy={CENTRE} r="44.5" />
        {spell ? (
          <SpellRing />
        ) : hull !== undefined && maxHull !== undefined ? (
          <HullRing hull={hull} maxHull={maxHull} />
        ) : (
          <circle className="emblem-ring" cx={CENTRE} cy={CENTRE} r={RING} />
        )}
      </svg>
      <span className="emblem-mark">{children}</span>
    </span>
  );
}
