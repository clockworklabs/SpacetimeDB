import { useSession } from '../board/session.ts';
import { useStore } from '../util/store.ts';

export const FramePreview = () => {
  const s = useSession();
  const box = useStore(s.draft, d => d.frame);
  if (!box) return null;
  return <rect className="shape-draft" rx={10} {...box} />;
};
