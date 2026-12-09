import {
  COORD_LIMIT,
  MAX_SIZE,
  MIN_SIZE,
  POINTS_PER_STROKE,
} from '../../spacetimedb/src/limits.ts';
import type { PointsData, StrokePoint } from '../module_bindings/types.ts';

export type Point = { x: number; y: number };
export type Box = { x: number; y: number; width: number; height: number };
/** Which edges a resize handle moves: -1 left or top, 1 right or bottom, 0 neither. */
export type Handle = { h: -1 | 0 | 1; v: -1 | 0 | 1 };

export const HANDLES: Handle[] = [
  { h: -1, v: -1 },
  { h: 0, v: -1 },
  { h: 1, v: -1 },
  { h: 1, v: 0 },
  { h: 1, v: 1 },
  { h: 0, v: 1 },
  { h: -1, v: 1 },
  { h: -1, v: 0 },
];

const clamp = (v: number, lo: number, hi: number) =>
  Math.min(hi, Math.max(lo, v));

export const center = (b: Box): Point => ({
  x: b.x + b.width / 2,
  y: b.y + b.height / 2,
});

export const boxAround = (
  c: Point,
  size: { width: number; height: number }
): Box => ({
  x: Math.round(c.x - size.width / 2),
  y: Math.round(c.y - size.height / 2),
  ...size,
});

/** Just the box of a larger row, such as for SVG attributes. */
export const boxOf = ({ x, y, width, height }: Box): Box => ({
  x,
  y,
  width,
  height,
});

export const boxBetween = (a: Point, b: Point): Box => ({
  x: Math.min(a.x, b.x),
  y: Math.min(a.y, b.y),
  width: Math.abs(a.x - b.x),
  height: Math.abs(a.y - b.y),
});

export const bounds = (boxes: Iterable<Box>): Box | undefined => {
  let x0 = Infinity;
  let y0 = Infinity;
  let x1 = -Infinity;
  let y1 = -Infinity;
  for (const b of boxes) {
    x0 = Math.min(x0, b.x);
    y0 = Math.min(y0, b.y);
    x1 = Math.max(x1, b.x + b.width);
    y1 = Math.max(y1, b.y + b.height);
  }
  return x0 === Infinity
    ? undefined
    : { x: x0, y: y0, width: x1 - x0, height: y1 - y0 };
};

export const intersects = (a: Box, b: Box) =>
  a.x < b.x + b.width &&
  b.x < a.x + a.width &&
  a.y < b.y + b.height &&
  b.y < a.y + a.height;

export const encloses = (outer: Box, inner: Box) =>
  inner.x >= outer.x &&
  inner.y >= outer.y &&
  inner.x + inner.width <= outer.x + outer.width &&
  inner.y + inner.height <= outer.y + outer.height;

export const contains = (b: Box, p: Point) =>
  p.x >= b.x && p.x <= b.x + b.width && p.y >= b.y && p.y <= b.y + b.height;

export const moveBox = (b: Box, dx: number, dy: number): Box => ({
  ...b,
  x: b.x + dx,
  y: b.y + dy,
});

/** Rounds to whole units and keeps the box inside what the server accepts. */
export const legalBox = (b: Box): Box => {
  const width = clamp(Math.round(b.width), MIN_SIZE, MAX_SIZE);
  const height = clamp(Math.round(b.height), MIN_SIZE, MAX_SIZE);
  return {
    x: clamp(Math.round(b.x), -COORD_LIMIT, COORD_LIMIT - width),
    y: clamp(Math.round(b.y), -COORD_LIMIT, COORD_LIMIT - height),
    width,
    height,
  };
};

/** Drags one handle of `b` to `p`. */
export const resizeBox = (
  b: Box,
  { h, v }: Handle,
  p: Point,
  keepRatio: boolean
): Box => {
  let x0 = b.x;
  let y0 = b.y;
  let x1 = b.x + b.width;
  let y1 = b.y + b.height;
  if (h < 0) x0 = Math.min(p.x, x1 - MIN_SIZE);
  if (h > 0) x1 = Math.max(p.x, x0 + MIN_SIZE);
  if (v < 0) y0 = Math.min(p.y, y1 - MIN_SIZE);
  if (v > 0) y1 = Math.max(p.y, y0 + MIN_SIZE);
  if (keepRatio && h !== 0 && v !== 0) {
    const scale = Math.max((x1 - x0) / b.width, (y1 - y0) / b.height);
    const width = b.width * scale;
    const height = b.height * scale;
    if (h < 0) x0 = x1 - width;
    else x1 = x0 + width;
    if (v < 0) y0 = y1 - height;
    else y1 = y0 + height;
  }
  return { x: x0, y: y0, width: x1 - x0, height: y1 - y0 };
};

/** Where `b` lands when the box `from` is stretched to `to`. */
export const mapBox = (b: Box, from: Box, to: Box): Box => {
  const sx = to.width / from.width;
  const sy = to.height / from.height;
  return {
    x: to.x + (b.x - from.x) * sx,
    y: to.y + (b.y - from.y) * sy,
    width: b.width * sx,
    height: b.height * sy,
  };
};

const sideToward = (
  b: Box,
  target: Point
): Point & { dx: number; dy: number } => {
  const c = center(b);
  const dx = target.x - c.x;
  const dy = target.y - c.y;
  if (Math.abs(dx) * b.height >= Math.abs(dy) * b.width) {
    const s = Math.sign(dx) || 1;
    return { x: c.x + (s * b.width) / 2, y: c.y, dx: s, dy: 0 };
  }
  const s = Math.sign(dy) || 1;
  return { x: c.x, y: c.y + (s * b.height) / 2, dx: 0, dy: s };
};

/** A curve leaving `from` on the side facing `to`, ending on the side facing back. */
const arrowCurve = (from: Box, to: Box | Point): Point[] => {
  const target = 'width' in to ? center(to) : to;
  const a = sideToward(from, target);
  const b =
    'width' in to ? sideToward(to, center(from)) : { ...to, dx: 0, dy: 0 };
  const reach = Math.max(24, Math.hypot(b.x - a.x, b.y - a.y) / 3);
  const c1 = { x: a.x + a.dx * reach, y: a.y + a.dy * reach };
  const c2 = { x: b.x + b.dx * reach, y: b.y + b.dy * reach };
  return [a, c1, c2, b];
};

export const arrowPath = (from: Box, to: Box | Point) => {
  const [a, c1, c2, b] = arrowCurve(from, to);
  return `M${a.x} ${a.y}C${c1.x} ${c1.y} ${c2.x} ${c2.y} ${b.x} ${b.y}`;
};

/** Holds the whole arrow, since a curve stays inside its control points. */
export const arrowBox = (from: Box, to: Box): Box =>
  bounds(arrowCurve(from, to).map(p => ({ ...p, width: 0, height: 0 })))!;

const PRESSURE_DEFAULT = 128;

/** Points closer than this to the last kept one add nothing to a stroke. */
export const strokeGap = (thickness: number) => Math.max(1, thickness / 4);

/** Normalizes a pen gesture in board units into a stroke's box and points. */
export const strokeFrom = (
  gesture: StrokePoint[],
  thickness: number
): (Box & { points: PointsData }) | undefined => {
  if (gesture.length === 0) return undefined;
  const kept = thin(gesture, strokeGap(thickness), POINTS_PER_STROKE);
  if (kept.length === 1) kept.push({ ...kept[0] });
  const pad = Math.ceil(thickness);
  const raw = bounds(kept.map(p => ({ x: p.x, y: p.y, width: 0, height: 0 })))!;
  const box = legalBox({
    x: raw.x - pad,
    y: raw.y - pad,
    width: Math.max(MIN_SIZE, raw.width + pad * 2),
    height: Math.max(MIN_SIZE, raw.height + pad * 2),
  });
  const points = kept.map(p => ({
    x: clamp(Math.round(p.x - box.x), 0, box.width),
    y: clamp(Math.round(p.y - box.y), 0, box.height),
    pressure: p.pressure,
  }));
  return {
    ...box,
    points: { baseWidth: box.width, baseHeight: box.height, points },
  };
};

/** Drops points closer than `gap` to the last kept one, then evenly to `max`. */
const thin = (points: StrokePoint[], gap: number, max: number) => {
  const kept = [points[0]];
  for (const p of points) {
    const last = kept[kept.length - 1];
    if (Math.hypot(p.x - last.x, p.y - last.y) >= gap) kept.push(p);
  }
  const end = points[points.length - 1];
  if (kept[kept.length - 1] !== end && points.length > 1) kept.push(end);
  if (kept.length <= max) return kept;
  const step = (kept.length - 1) / (max - 1);
  return Array.from({ length: max }, (_, i) => kept[Math.round(i * step)]);
};

export const pressureOf = (e: PointerEvent) =>
  e.pointerType === 'pen' && e.pressure > 0
    ? Math.round(e.pressure * 255)
    : PRESSURE_DEFAULT;

const f = (n: number) => Math.round(n * 10) / 10;

/**
 * The filled outline of a pen stroke whose width follows pressure. Points are
 * in the stroke's own units.
 */
export const strokeOutline = (
  points: readonly StrokePoint[],
  thickness: number
) => {
  const width = (p: StrokePoint) =>
    (thickness * (0.4 + (0.6 * p.pressure) / 255)) / 2;
  const first = points[0];
  if (!first) return '';
  const moved = points.some(p => p.x !== first.x || p.y !== first.y);
  if (!moved) {
    const r = f(width(first));
    return `M${first.x - r} ${first.y}a${r} ${r} 0 1 0 ${2 * r} 0a${r} ${r} 0 1 0 ${-2 * r} 0Z`;
  }
  const left: Point[] = [];
  const right: Point[] = [];
  for (let i = 0; i < points.length; i++) {
    const prev = points[Math.max(0, i - 1)];
    const next = points[Math.min(points.length - 1, i + 1)];
    const len = Math.hypot(next.x - prev.x, next.y - prev.y) || 1;
    const nx = -(next.y - prev.y) / len;
    const ny = (next.x - prev.x) / len;
    const w = width(points[i]);
    left.push({ x: points[i].x + nx * w, y: points[i].y + ny * w });
    right.push({ x: points[i].x - nx * w, y: points[i].y - ny * w });
  }
  const side = (pts: Point[]) => {
    let d = '';
    for (let i = 1; i < pts.length - 1; i++) {
      const mid = {
        x: (pts[i].x + pts[i + 1].x) / 2,
        y: (pts[i].y + pts[i + 1].y) / 2,
      };
      d += `Q${f(pts[i].x)} ${f(pts[i].y)} ${f(mid.x)} ${f(mid.y)}`;
    }
    const end = pts[pts.length - 1];
    return d + `L${f(end.x)} ${f(end.y)}`;
  };
  const back = right.reverse();
  const endR = f(width(points[points.length - 1]));
  const startR = f(width(first));
  return (
    `M${f(left[0].x)} ${f(left[0].y)}` +
    side(left) +
    `A${endR} ${endR} 0 0 0 ${f(back[0].x)} ${f(back[0].y)}` +
    side(back) +
    `A${startR} ${startR} 0 0 0 ${f(left[0].x)} ${f(left[0].y)}Z`
  );
};

const distanceToSegment = (p: Point, a: Point, b: Point) => {
  const dx = b.x - a.x;
  const dy = b.y - a.y;
  const len = dx * dx + dy * dy;
  const t =
    len === 0 ? 0 : clamp(((p.x - a.x) * dx + (p.y - a.y) * dy) / len, 0, 1);
  return Math.hypot(p.x - (a.x + t * dx), p.y - (a.y + t * dy));
};

/** Whether a circle at `p` touches the stroke drawn in `box`. */
export const strokeHit = (
  box: Box,
  data: PointsData,
  p: Point,
  radius: number
) => {
  const grown = {
    x: box.x - radius,
    y: box.y - radius,
    width: box.width + 2 * radius,
    height: box.height + 2 * radius,
  };
  if (!contains(grown, p)) return false;
  const sx = box.width / data.baseWidth;
  const sy = box.height / data.baseHeight;
  const at = (q: StrokePoint) => ({ x: box.x + q.x * sx, y: box.y + q.y * sy });
  const pts = data.points;
  if (pts.length === 1)
    return Math.hypot(p.x - at(pts[0]).x, p.y - at(pts[0]).y) <= radius;
  for (let i = 1; i < pts.length; i++) {
    if (distanceToSegment(p, at(pts[i - 1]), at(pts[i])) <= radius) return true;
  }
  return false;
};
