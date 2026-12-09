import { useSession } from '../board/session.ts';
import { useStore } from '../util/store.ts';

export const SelectPreview = () => {
  const s = useSession();
  const marquee = useStore(s.draft, d => d.marquee);
  const guides = useStore(s.draft, d => d.guides);
  return (
    <>
      {marquee && <rect className="marquee" {...marquee} />}
      {guides?.map(g =>
        g.axis === 'x' ? (
          <line
            key={`x${g.at}`}
            className="guide"
            x1={g.at}
            x2={g.at}
            y1={g.from}
            y2={g.to}
          />
        ) : (
          <line
            key={`y${g.at}`}
            className="guide"
            x1={g.from}
            x2={g.to}
            y1={g.at}
            y2={g.at}
          />
        )
      )}
    </>
  );
};
