import { useSession } from '../board/session.ts';
import { useStore } from '../util/store.ts';

export const SelectPreview = () => {
  const s = useSession();
  const marquee = useStore(s.draft, d => d.marquee);
  return marquee ? <rect className="marquee" {...marquee} /> : null;
};
