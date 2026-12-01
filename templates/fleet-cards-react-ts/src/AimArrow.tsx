import { useId } from 'react';
import './AimArrow.css';

type Point = { x: number; y: number };

// The arrow bows a little to one side of the straight path. Its shapes are
// laid along that curve by distance, so the curve is measured once into a
// table of lengths.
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

  // The point `distance` pixels along the curve, the direction the curve
  // runs there in degrees, and the unit normal across it.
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
// SVG path numbers, to a tenth of a pixel.
const fixed = (value: number) => value.toFixed(1);

// The points `offset(u)` across the curve from `start` to `end`,
// where `u` runs from 0 to 1.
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

// The shape between two offsets from the curve: out along one edge, and
// back along the other.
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

// The head, pointing right with its tip at 0,0.
const HEAD = 'M0 0L-36 -19L-27 -8.5L-27 8.5L-36 19Z';

// Where the arrow ends. Over a target framed by a square of brackets (a
// ship's drawing, or a mothership's core on a wide screen), the arrow snaps
// to the middle of that square, wherever on the target the pointer is, and
// stops at its edge. Otherwise it ends at the pointer.
function aimEnd(target: Element | null | undefined, pointer: Point) {
  const box = target
    ?.querySelector('.unit-art, .hull-core')
    ?.getBoundingClientRect();
  // A narrow screen hides your mothership's core, and stretches the
  // enemy's across its whole hull, so neither frames a square there.
  if (!box || box.width === 0 || box.width > box.height * 1.5) {
    return { to: pointer };
  }
  return {
    to: { x: box.left + box.width / 2, y: box.top + box.height / 2 },
    ringRadius: box.width / 2,
  };
}

// The arrow drawn from an attacking ship or a spell card while you drag
// `source`. It covers the window and lets every pointer event through. It
// leaves from under the card, or under the ship's ring, so the source stays
// on top. Free, it runs to `pointer` as an empty lance. Locked on `target`,
// it fills with the aim colour, stops just outside the target's ring and
// lights the part of the ring it strikes.
//
// It is measured on every render, because a card you pick up rises out of
// the hand.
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
  // The tip stops this far outside the ring, and the contact arc is drawn
  // halfway across that gap.
  const gap = 8;
  const end = curve.length - (ringRadius === undefined ? 0 : ringRadius + gap);
  // Where the arrow comes out from under its source. It tapers from there.
  let exit = 0;
  // Walked in 4px steps, which is finer than the eye can tell.
  while (exit < end && inside(curve.along(exit))) exit += 4;
  // Too little shows to draw a head on.
  if (end - exit < 24) return null;
  // The body starts a little under the edge, so its blunt end stays hidden.
  const start = Math.max(0, exit - 6);
  // A short arrow gets a smaller head. At full size the head is 36px long
  // and the body runs 25px into it.
  const headScale = Math.max(0.62, Math.min(1.3, (end - exit - 24) / 120));
  const bodyEnd = Math.max(start + 6, end - 25 * headScale);
  // The body widens toward the head.
  const halfWidth = (u: number) => 2.2 + (8.5 * headScale - 2.2) * u ** 1.25;
  const body = band(curve, start, bodyEnd, u => -halfWidth(u), halfWidth);
  const core = `M${offsetPoints(curve, start, bodyEnd, () => 0).join('L')}`;

  const tip = curve.along(end);
  const head = `translate(${fixed(tip.x)} ${fixed(tip.y)}) rotate(${fixed(
    tip.degrees
  )}) scale(${headScale.toFixed(2)})`;
  // Where the tip meets the ring, as an angle around the target.
  const strike = (Math.atan2(tip.y - to.y, tip.x - to.x) * 180) / Math.PI;
  const contactRadius = (ringRadius ?? 0) + gap / 2;
  const contactArc = (spread: number) =>
    arc(to, contactRadius, strike - spread, strike + spread);

  return (
    <svg
      className={target ? 'aim-arrow locked' : 'aim-arrow'}
      aria-hidden="true"
    >
      {/* Everything but the source, which the arrow passes under. */}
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
        {/* The light outline goes under everything. */}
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
