import { strokeHit, strokeOutline } from '../board/geometry.ts';
import { ITEM_COLORS } from '../config.ts';
import { StrokeBody } from './StrokeBody.tsx';
import type { ItemView } from './types.ts';

export const stroke: ItemView<'Stroke'> = {
  Body: StrokeBody,
  label: () => 'Drawing',
  svg(item, points) {
    if (!points) return '';
    const sx = item.width / points.baseWidth;
    const sy = item.height / points.baseHeight;
    const d = strokeOutline(points.points, item.kind.value.thickness);
    return `<path transform="translate(${item.x} ${item.y}) scale(${sx} ${sy})" d="${d}" fill="${ITEM_COLORS[item.color]?.value}"/>`;
  },
  erases: (item, points, at, radius) =>
    !!points &&
    strokeHit(item, points, at, radius + item.kind.value.thickness / 2),
  keepRatio: true,
};
