import { InkPath } from '../board/Overlays.tsx';
import { useSession } from '../board/session.ts';
import { useStore } from '../util/store.ts';

export const PenPreview = () => {
  const s = useSession();
  const ink = useStore(s.draft, d => d.ink);
  return ink ? <InkPath {...ink} /> : null;
};
