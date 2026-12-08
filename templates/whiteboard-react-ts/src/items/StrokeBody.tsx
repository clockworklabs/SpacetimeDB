import { useMemo } from 'react';
import { strokeOutline } from '../board/geometry.ts';
import { ITEM_COLORS } from '../config.ts';
import type { BodyProps } from './types.ts';

export const StrokeBody = ({ item, points }: BodyProps<'Stroke'>) => {
  const d = useMemo(
    () =>
      points ? strokeOutline(points.points, item.kind.value.thickness) : '',
    [points, item.kind.value.thickness]
  );
  if (!points) return null;
  return (
    <svg
      className="stroke"
      viewBox={`0 0 ${points.baseWidth} ${points.baseHeight}`}
      preserveAspectRatio="none"
    >
      <path d={d} fill={ITEM_COLORS[item.color]?.value} />
    </svg>
  );
};
