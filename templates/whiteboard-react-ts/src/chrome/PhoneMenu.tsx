import type { CSSProperties } from 'react';
import type { Commands } from '../board/commands.ts';
import { useMe, usePeople, useSpotlight } from '../board/people.ts';
import { useSession } from '../board/session.ts';
import { useStore } from '../util/store.ts';
import { Icon, ICONS } from './Icon.tsx';
import { Swatches, Widths } from './Toolbar.tsx';

/** On narrow screens, what the top bar and toolbar can't fit. */
export const PhoneMenu = ({ run }: { run: Commands }) => {
  const s = useSession();
  const open = useStore(s.ui, u => u.menuOpen);
  const online = useStore(s.online);
  const tool = useStore(s.ui, u => u.tool);
  const following = useStore(s.ui, u => u.following);
  const people = usePeople(s);
  const me = useMe(s);
  const spotlight = useSpotlight(s);
  const mine = spotlight !== undefined && spotlight === me?.id;
  const close = () => s.ui.patch({ menuOpen: false });
  const then = (action: () => void) => () => {
    close();
    action();
  };

  return (
    <>
      <button
        className="icon-button menu-button"
        aria-label="Menu"
        aria-expanded={open}
        onClick={() => s.ui.patch({ menuOpen: !open, tray: undefined })}
      >
        <Icon d={ICONS.menu} />
      </button>
      {open && (
        <div className="sheet-backdrop" onClick={close}>
          <div
            className="panel sheet"
            role="dialog"
            aria-label="Menu"
            onClick={e => e.stopPropagation()}
          >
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
                      onClick={then(() =>
                        s.ui.patch({
                          following: p.id === following ? undefined : p.id,
                        })
                      )}
                    >
                      {p.id === following ? 'Following' : 'Follow'}
                    </button>
                  )}
                </li>
              ))}
            </ul>
            <div className="actions">
              <button
                className="text-button"
                aria-pressed={mine}
                disabled={!online || (people.length < 2 && !mine)}
                onClick={then(() => run.setSpotlight(!mine))}
              >
                <Icon d={ICONS.spotlight} size={18} />
                Spotlight
              </button>
              <button
                className="text-button"
                disabled={!online}
                onClick={then(() => s.ui.patch({ tray: 'timer' }))}
              >
                <Icon d={ICONS.timer} size={18} />
                Timer
              </button>
              <button
                className="text-button"
                disabled={!online}
                onClick={then(() => s.ui.patch({ tray: 'vote' }))}
              >
                <Icon d={ICONS.vote} size={18} />
                Vote
              </button>
              <button
                className="text-button"
                disabled={!online}
                onClick={then(() => run.pickImages())}
              >
                <Icon d={ICONS.image} size={18} />
                Image
              </button>
              <button
                className="text-button"
                disabled={!online}
                onClick={then(() => s.ui.patch({ tray: 'reactions' }))}
              >
                <Icon d={ICONS.react} size={18} />
                React
              </button>
              <button
                className="text-button"
                disabled={!online}
                onClick={then(() => s.ui.patch({ chatting: true }))}
              >
                <Icon d={ICONS.chat} size={18} />
                Chat
              </button>
              <button className="text-button" onClick={then(run.fit)}>
                <Icon d={ICONS.fit} size={18} />
                Fit
              </button>
              <button className="text-button" onClick={then(run.exportPng)}>
                <Icon d={ICONS.export} size={18} />
                Export
              </button>
            </div>
            <div className="sheet-row">
              <span className="label">Color</span>
              <Swatches run={run} disabled={!online} />
            </div>
            <div className="sheet-row">
              <span className="label">Line</span>
              <Widths disabled={!online || tool !== 'pen'} />
            </div>
          </div>
        </div>
      )}
    </>
  );
};
