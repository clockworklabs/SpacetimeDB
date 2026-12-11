import type { CSSProperties } from 'react';
import type { Commands } from '../board/commands.ts';
import { useMeId, usePeople, useSpotlight } from '../board/people.ts';
import { useSession } from '../board/session.ts';
import { useStore } from '../util/store.ts';
import { Icon, ICONS } from './Icon.tsx';

type Props = { run: Commands; onPick?: () => void };

export const PeopleList = ({ run, onPick }: Props) => {
  const s = useSession();
  const people = usePeople(s);
  const following = useStore(s.ui, u => u.following);
  return (
    <ul className="people">
      {people.map(p => (
        <li
          key={p.id.toString()}
          style={{ '--paint': p.paint } as CSSProperties}
        >
          <span className="avatar small" aria-hidden="true">
            {p.initial}
          </span>
          <span className="person-name">
            {p.me ? `${p.name} (you)` : p.name}
          </span>
          {!p.me && (
            <button
              className="text-button"
              aria-pressed={p.id === following}
              onClick={() => {
                onPick?.();
                run.toggleFollow(p.id);
              }}
            >
              {p.id === following ? 'Following' : 'Follow'}
            </button>
          )}
        </li>
      ))}
    </ul>
  );
};

export const SpotlightButton = ({ run, onPick }: Props) => {
  const s = useSession();
  const online = useStore(s.online);
  const alone = useStore(s.data, d => d.people.size < 2);
  const meId = useMeId(s);
  const holder = useSpotlight(s);
  const mine = holder !== undefined && holder === meId;
  return (
    <button
      className="text-button"
      aria-pressed={mine}
      disabled={!online || (alone && !mine)}
      onClick={() => {
        onPick?.();
        run.setSpotlight(!mine);
      }}
    >
      <Icon d={ICONS.spotlight} size={18} />
      Spotlight
    </button>
  );
};
