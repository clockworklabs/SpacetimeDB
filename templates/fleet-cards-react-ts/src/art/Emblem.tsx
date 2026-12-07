import type { ReactNode } from 'react';
import './art.css';

const CENTRE = 60;
const GLYPHS = 48;
const RING = 40.25;
const HULL_RING = 42.5;

const at = (radius: number, degrees: number) => {
  const angle = (degrees * Math.PI) / 180;
  return `${(CENTRE + radius * Math.cos(angle)).toFixed(2)} ${(
    CENTRE +
    radius * Math.sin(angle)
  ).toFixed(2)}`;
};

const sweep = (radius: number, from: number, to: number) =>
  `A${radius} ${radius} 0 ${to - from > 180 ? 1 : 0} 1 ${at(radius, to)}`;
const arc = (radius: number, from: number, to: number) =>
  `M${at(radius, from)}${sweep(radius, from, to)}`;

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
      path += `M${at(GLYPHS - 1, degrees)}L${at(GLYPHS + 1.2, degrees)}`;
    } else if (roll < 0.6) {
      path += `M${at(GLYPHS - 1.6, degrees)}L${at(GLYPHS + 2.6, degrees)}`;
    } else if (roll < 0.8) {
      const radius = GLYPHS + (roll < 0.7 ? -1.2 : 1.8);
      path += arc(radius, degrees, degrees + 3.5);
    } else if (roll < 0.92) {
      path += `M${at(GLYPHS + 2.4, degrees)}L${at(GLYPHS - 1, degrees)}`;
      path += sweep(GLYPHS - 1, degrees, degrees + 3);
    } else {
      path += `M${at(GLYPHS - 1.4, degrees)}L${at(GLYPHS + 2, degrees)}`;
      path += sweep(GLYPHS + 2, degrees, degrees + 3);
      path += `L${at(GLYPHS - 1.4, degrees + 3)}`;
    }
  }
  return path;
}

const rings = new Map<string, string>();
function glyphs(seed: string) {
  let ring = rings.get(seed);
  if (ring === undefined) {
    ring = drawGlyphs(seed);
    rings.set(seed, ring);
  }
  return ring;
}

function HullRing({ hull, maxHull }: { hull: number; maxHull: number }) {
  const gap = maxHull === 1 ? 0 : maxHull > 5 ? 4 : 5;
  const step = 360 / maxHull;
  return Array.from({ length: maxHull }, (_, index) => {
    const segment = arc(
      HULL_RING,
      -90 + step * index + gap / 2,
      // Subtract 0.01deg when maxHull === 1 so the 360deg SVG arc doesn't collapse to zero length.
      -90 + step * (index + 1) - gap / 2 - (maxHull === 1 ? 0.01 : 0)
    );
    return (
      <path
        className={index < hull ? 'emblem-hull' : 'emblem-hull lost'}
        d={segment}
        key={index}
      />
    );
  });
}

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
  seed: string;
  hull?: number;
  maxHull?: number;
  spell?: boolean;
  shield?: boolean;
  holo?: boolean;
  children: ReactNode;
}) {
  const classes = [
    'emblem',
    hull !== undefined && 'ship',
    spell && 'spell',
    holo && 'holo',
  ];
  return (
    <span className={classes.filter(Boolean).join(' ')}>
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
