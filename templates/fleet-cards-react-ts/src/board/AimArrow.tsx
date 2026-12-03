import { useId } from 'react';
import './AimArrow.css';

type Point = { x: number; y: number };

function bowedCurve(from: Point, to: Point) {
  const bend = {
    x: (from.x + to.x) / 2 + (to.y - from.y) * 0.15,
    y: (from.y + to.y) / 2 - (to.x - from.x) * 0.15,
  };
  const pointAt = (t: number) => ({
    x: (1 - t) ** 2 * from.x + 2 * (1 - t) * t * bend.x + t * t * to.x,
    y: (1 - t) ** 2 * from.y + 2 * (1 - t) * t * bend.y + t * t * to.y,
  });
  const steps = 120;
  const lengths = [0];
  let previous = from;
  for (let i = 1; i <= steps; i++) {
    const point = pointAt(i / steps);
    lengths.push(
      lengths[i - 1] + Math.hypot(point.x - previous.x, point.y - previous.y)
    );
    previous = point;
  }
  const length = lengths[steps];

  const along = (distance: number) => {
    const d = Math.max(0, Math.min(length, distance));
    let i = 1;
    while (i < steps && lengths[i] < d) i++;
    const t =
      (i - 1 + (d - lengths[i - 1]) / (lengths[i] - lengths[i - 1] || 1)) /
      steps;
    const { x, y } = pointAt(t);
    const dx = 2 * (1 - t) * (bend.x - from.x) + 2 * t * (to.x - bend.x);
    const dy = 2 * (1 - t) * (bend.y - from.y) + 2 * t * (to.y - bend.y);
    const size = Math.hypot(dx, dy) || 1;
    return {
      x,
      y,
      nx: -dy / size,
      ny: dx / size,
      degrees: (Math.atan2(dy, dx) * 180) / Math.PI,
    };
  };
  return { length, along };
}

type Curve = ReturnType<typeof bowedCurve>;
const fixed = (value: number) => value.toFixed(1);

function offsetPoints(
  curve: Curve,
  start: number,
  end: number,
  offset: (u: number) => number
) {
  const count = Math.max(2, Math.ceil((end - start) / 8));
  return Array.from({ length: count + 1 }, (_, i) => {
    const u = i / count;
    const p = curve.along(start + (end - start) * u);
    return `${fixed(p.x + p.nx * offset(u))} ${fixed(p.y + p.ny * offset(u))}`;
  });
}

function band(
  curve: Curve,
  start: number,
  end: number,
  edge: (u: number) => number,
  otherEdge: (u: number) => number
) {
  const out = offsetPoints(curve, start, end, edge);
  const back = offsetPoints(curve, start, end, otherEdge).reverse();
  return `M${[...out, ...back].join('L')}Z`;
}

function arc(centre: Point, radius: number, fromDeg: number, toDeg: number) {
  const at = (deg: number) =>
    `${fixed(centre.x + radius * Math.cos((deg * Math.PI) / 180))} ${fixed(
      centre.y + radius * Math.sin((deg * Math.PI) / 180)
    )}`;
  return `M${at(fromDeg)}A${radius} ${radius} 0 0 1 ${at(toDeg)}`;
}

const HEAD = 'M0 0L-36 -19L-27 -8.5L-27 8.5L-36 19Z';

function aimEnd(target: Element | null | undefined, pointer: Point) {
  const box = target
    ?.querySelector('.unit-art, .hull-core')
    ?.getBoundingClientRect();
  if (!box || box.width === 0 || box.width > box.height * 1.5) {
    return { to: pointer };
  }
  return {
    to: { x: box.left + box.width / 2, y: box.top + box.height / 2 },
    ringRadius: box.width / 2,
  };
}

// Measured during render because a picked-up card rises out of the hand.
export function AimArrow({
  source,
  target,
  pointer,
}: {
  source: HTMLElement;
  target: Element | null | undefined;
  pointer: Point;
}) {
  const ring = source.querySelector('.unit-ring');
  const round = ring !== null;
  const from = (ring ?? source).getBoundingClientRect();
  const { to, ringRadius } = aimEnd(target, pointer);
  const mask = `aim-cover-${useId().replace(/:/g, '')}`;
  const centre = {
    x: from.left + from.width / 2,
    y: from.top + from.height / 2,
  };
  const inside = ({ x, y }: Point) =>
    round
      ? Math.hypot(x - centre.x, y - centre.y) < from.width / 2
      : Math.abs(x - centre.x) < from.width / 2 &&
        Math.abs(y - centre.y) < from.height / 2;

  const curve = bowedCurve(centre, to);
  const gap = 8;
  const end = curve.length - (ringRadius === undefined ? 0 : ringRadius + gap);
  let exit = 0;
  while (exit < end && inside(curve.along(exit))) exit += 4;
  if (end - exit < 24) return null;
  const start = Math.max(0, exit - 6);
  const headScale = Math.max(0.62, Math.min(1.3, (end - exit - 24) / 120));
  const bodyEnd = Math.max(start + 6, end - 25 * headScale);
  const halfWidth = (u: number) => 2.2 + (8.5 * headScale - 2.2) * u ** 1.25;
  const body = band(curve, start, bodyEnd, u => -halfWidth(u), halfWidth);
  const core = `M${offsetPoints(curve, start, bodyEnd, () => 0).join('L')}`;

  const tip = curve.along(end);
  const head = `translate(${fixed(tip.x)} ${fixed(tip.y)}) rotate(${fixed(
    tip.degrees
  )}) scale(${headScale.toFixed(2)})`;
  const strike = (Math.atan2(tip.y - to.y, tip.x - to.x) * 180) / Math.PI;
  const contactRadius = (ringRadius ?? 0) + gap / 2;
  const contactArc = (spread: number) =>
    arc(to, contactRadius, strike - spread, strike + spread);

  return (
    <svg
      className={target ? 'aim-arrow locked' : 'aim-arrow'}
      aria-hidden="true"
    >
      <mask id={mask} maskUnits="userSpaceOnUse">
        <rect fill="#fff" height="100%" width="100%" />
        {round ? (
          <circle cx={centre.x} cy={centre.y} fill="#000" r={from.width / 2} />
        ) : (
          <rect
            fill="#000"
            height={from.height}
            width={from.width}
            x={from.left}
            y={from.top}
          />
        )}
      </mask>
      <g mask={`url(#${mask})`}>
        <path className="aim-rail" d={body} />
        <path className="aim-rail" d={HEAD} transform={head} />
        {ringRadius !== undefined && (
          <>
            <path className="aim-contact-ink" d={contactArc(34)} />
            <path className="aim-contact" d={contactArc(33)} />
            <path className="aim-contact-lit" d={contactArc(30)} />
          </>
        )}
        <path className="aim-body" d={body} />
        <path className="aim-body" d={HEAD} transform={head} />
        <path className="aim-core" d={core} />
      </g>
    </svg>
  );
}
