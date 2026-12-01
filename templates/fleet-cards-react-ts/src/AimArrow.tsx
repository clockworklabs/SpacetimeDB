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
  // runs there in degrees, and the unit normal to its left.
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
const n = (value: number) => value.toFixed(1);

// The points `offset(u)` to the left of the curve from `start` to `end`,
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
    return `${n(p.x + p.nx * offset(u))} ${n(p.y + p.ny * offset(u))}`;
  });
}

// The shape between two offsets from the curve.
function band(
  curve: Curve,
  start: number,
  end: number,
  left: (u: number) => number,
  right: (u: number) => number
) {
  const one = offsetPoints(curve, start, end, left);
  const other = offsetPoints(curve, start, end, right).reverse();
  return `M${[...one, ...other].join('L')}Z`;
}

function arc(centre: Point, radius: number, fromDeg: number, toDeg: number) {
  const at = (deg: number) =>
    `${n(centre.x + radius * Math.cos((deg * Math.PI) / 180))} ${n(
      centre.y + radius * Math.sin((deg * Math.PI) / 180)
    )}`;
  return `M${at(fromDeg)}A${radius} ${radius} 0 0 1 ${at(toDeg)}`;
}

// The head, pointing right with its tip at 0,0. It has a lit upper half
// and a shaded lower half, like the ships.
const HEAD = 'M0 0L-36 -19L-27 -8.5L-27 8.5L-36 19Z';
const HEAD_LIT = 'M0 0L-36 -19L-27 -8.5L-27 0Z';
const HEAD_SHADED = 'M0 0L-27 0L-27 8.5L-36 19Z';
// The diamond the arrow leaves from.
const SOCKET = 'M-10 0L0 -10L10 0L0 10Z';
const SOCKET_PIP = 'M-4 0L0 -4L4 0L0 4Z';

// The arrow drawn from an attacking ship or a spell card while you drag.
// It covers the window and lets every pointer event through. Free, it runs
// to the pointer as a hollow lance. Locked, `to` is the centre of the
// target and `lockRadius` the radius of its ring: the lance fills, stops at
// the ring, and lights the part of the ring it strikes.
export function AimArrow({
  from,
  to,
  lockRadius,
}: {
  from: Point;
  to: Point;
  lockRadius?: number;
}) {
  const locked = lockRadius !== undefined;
  const curve = bowedCurve(from, to);
  const end = curve.length - (locked ? lockRadius + 8 : 0);
  const start = 9;
  // A short arrow gets a smaller head.
  const headScale = Math.max(0.62, Math.min(1.3, (end - 24) / 120));
  const bodyEnd = Math.max(start + 6, end - 25 * headScale);
  // The body widens toward the head.
  const halfWidth = (u: number) => 2.2 + (8.5 * headScale - 2.2) * u ** 1.25;
  const body = band(curve, start, bodyEnd, u => -halfWidth(u), halfWidth);
  const shade = band(curve, start, bodyEnd, () => 0.6, halfWidth);
  const core = `M${offsetPoints(curve, start + 4, bodyEnd, () => 0).join('L')}`;

  const place = (p: { x: number; y: number; degrees: number }) =>
    `translate(${n(p.x)} ${n(p.y)}) rotate(${n(p.degrees)})`;
  const tip = curve.along(end);
  const head = `${place(tip)} scale(${headScale.toFixed(2)})`;
  // Where the tip meets the ring, as an angle around the target.
  const strike = (Math.atan2(tip.y - to.y, tip.x - to.x) * 180) / Math.PI;
  const contact = locked
    ? arc(to, lockRadius + 4, strike - 33, strike + 33)
    : '';
  const contactLit = locked
    ? arc(to, lockRadius + 4, strike - 30, strike + 30)
    : '';

  return (
    <svg
      className={locked ? 'aim-arrow locked' : 'aim-arrow'}
      aria-hidden="true"
    >
      {/* A dark outline goes under everything, as on the ships. */}
      <path className="aim-ink" d={body} />
      <path className="aim-ink" d={HEAD} transform={head} />
      {locked && (
        <>
          <path className="aim-contact-ink" d={contact} />
          <path className="aim-contact" d={contact} />
          <path className="aim-contact-lit" d={contactLit} />
        </>
      )}
      <path className="aim-body" d={body} />
      <path className="aim-shade" d={shade} />
      <path className="aim-core" d={core} />
      <g transform={head}>
        <path className="aim-head-lit" d={HEAD_LIT} />
        <path className="aim-head-shaded" d={HEAD_SHADED} />
      </g>
      <g transform={place(curve.along(0))}>
        <path className="aim-ink" d={SOCKET} />
        <path className="aim-socket" d={SOCKET} />
        <path className="aim-socket-pip" d={SOCKET_PIP} />
      </g>
    </svg>
  );
}
