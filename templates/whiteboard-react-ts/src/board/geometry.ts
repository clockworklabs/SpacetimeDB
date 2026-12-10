import {
  COORD_LIMIT,
  MAX_SIZE,
  MIN_SIZE,
} from '../../spacetimedb/src/limits.ts';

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

export const clamp = (v: number, lo: number, hi: number) =>
  Math.min(hi, Math.max(lo, v));

export const center = (b: Box): Point => ({
  x: b.x + b.width / 2,
  y: b.y + b.height / 2,
});

export const boxAt = (c: Point, size: { width: number; height: number }) =>
  legalBox({ x: c.x - size.width / 2, y: c.y - size.height / 2, ...size });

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

export const grow = (b: Box, pad: number): Box => ({
  x: b.x - pad,
  y: b.y - pad,
  width: b.width + pad * 2,
  height: b.height + pad * 2,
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

const sideToward = (b: Box, target: Point) => {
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
