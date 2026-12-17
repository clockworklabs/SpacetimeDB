import { memo, useCallback } from 'react';
import type { Link } from '../module_bindings/types.ts';
import { useStore } from '../util/store.ts';
import { arrowBox, arrowPath, intersects } from './geometry.ts';
import { useSession } from './session.ts';
import { useDrawnBox } from './useDrawnBox.ts';

const LinkPath = memo(
  ({ link, d, picked }: { link: Link; d: string; picked: boolean }) => {
    const s = useSession();
    const register = useCallback(
      (el: SVGPathElement | null) => s.motion.registerLink(link.id, el),
      [s, link.id]
    );
    return (
      <g
        data-link={link.id.toString()}
        className={picked ? 'link picked' : 'link'}
      >
        <path className="link-hit" d={d} />
        <path
          ref={register}
          className="link-line"
          d={d}
          markerEnd={picked ? 'url(#head-picked)' : 'url(#head)'}
        />
      </g>
    );
  }
);

export const Links = () => {
  const s = useSession();
  const links = useStore(s.data, d => d.links);
  const items = useStore(s.data, d => d.items);
  const selection = useStore(s.data, d => d.selection);
  const picked = useStore(s.ui, u => u.link);
  const drawn = useDrawnBox();
  return (
    <svg className="links" aria-hidden="true">
      <defs>
        {['head', 'head-picked'].map(id => (
          <marker
            key={id}
            id={id}
            viewBox="0 0 10 10"
            refX="9"
            refY="5"
            markerWidth="7"
            markerHeight="7"
            orient="auto"
          >
            <path
              d="M0 0L10 5L0 10z"
              className={id === 'head' ? 'head' : 'head picked'}
            />
          </marker>
        ))}
      </defs>
      {[...links.values()].map(link => {
        const from = items.get(link.fromItemId);
        const to = items.get(link.toItemId);
        const held =
          selection.has(link.fromItemId) || selection.has(link.toItemId);
        if (!from || !to || !(held || intersects(arrowBox(from, to), drawn)))
          return null;
        return (
          <LinkPath
            key={link.id.toString()}
            link={link}
            d={arrowPath(from, to)}
            picked={link.id === picked}
          />
        );
      })}
    </svg>
  );
};
