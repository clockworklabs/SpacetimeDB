import { arrowPath } from '../board/geometry.ts';
import { useSession } from '../board/session.ts';
import { useStore } from '../util/store.ts';

export const ArrowPreview = () => {
  const s = useSession();
  const arrow = useStore(s.draft, d => d.arrow);
  const items = useStore(s.data, d => d.items);
  const from = arrow && items.get(arrow.from);
  if (!from) return null;
  const target =
    arrow.target !== undefined ? items.get(arrow.target) : undefined;
  return (
    <>
      {target && (
        <rect
          className="arrow-target"
          x={target.x}
          y={target.y}
          width={target.width}
          height={target.height}
        />
      )}
      <path
        className="arrow-draft"
        d={arrowPath(from, target ?? arrow.to)}
        markerEnd="url(#head-picked)"
      />
    </>
  );
};
