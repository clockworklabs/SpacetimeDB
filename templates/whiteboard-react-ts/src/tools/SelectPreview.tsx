import { useSession } from '../board/session.ts';
import { useStore } from '../util/store.ts';

export const SelectPreview = () => {
  const s = useSession();
  const marquee = useStore(s.draft, d => d.marquee);
  const guides = useStore(s.draft, d => d.guides);
  return (
    <>
      {marquee && <rect className="marquee" {...marquee} />}
      {guides?.map(({ axis, at, from, to }) => (
        <line
          key={`${axis}${at}`}
          className="guide"
          x1={axis === 'x' ? at : from}
          x2={axis === 'x' ? at : to}
          y1={axis === 'x' ? from : at}
          y2={axis === 'x' ? to : at}
        />
      ))}
    </>
  );
};
