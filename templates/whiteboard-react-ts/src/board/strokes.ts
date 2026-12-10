import { MIN_SIZE, POINTS_PER_STROKE } from '../../spacetimedb/src/limits.ts';
import type { PointsData, StrokePoint } from '../module_bindings/types.ts';
import {
  bounds,
  clamp,
  contains,
  legalBox,
  type Box,
  type Point,
} from './geometry.ts';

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
