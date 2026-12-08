import { useSession } from '../board/session.ts';
import { useStore } from '../util/store.ts';

export const ShapePreview = () => {
  const s = useSession();
  const box = useStore(s.draft, d => d.shape);
  const shape = useStore(s.ui, u => u.shape);
  if (!box) return null;
  if (shape === 'Rect') return <rect className="shape-draft" {...box} />;
  return (
    <ellipse
      className="shape-draft"
      cx={box.x + box.width / 2}
      cy={box.y + box.height / 2}
      rx={box.width / 2}
      ry={box.height / 2}
    />
  );
};
