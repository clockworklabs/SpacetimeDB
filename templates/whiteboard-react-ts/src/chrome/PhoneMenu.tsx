import type { Commands } from '../board/commands.ts';
import { useSession } from '../board/session.ts';
import { useStore } from '../util/store.ts';
import { Icon, ICONS } from './Icon.tsx';
import { PeopleList, SpotlightButton } from './People.tsx';
import { Swatches, Thicknesses } from './Toolbar.tsx';

/** On narrow screens, what the top bar and toolbar can't fit. */
export const PhoneMenu = ({ run }: { run: Commands }) => {
  const s = useSession();
  const open = useStore(s.ui, u => u.menuOpen);
  const online = useStore(s.online);
  const tool = useStore(s.ui, u => u.tool);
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
            <PeopleList run={run} onPick={close} />
            <div className="actions">
              <SpotlightButton run={run} onPick={close} />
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
              <Thicknesses disabled={!online || tool !== 'pen'} />
            </div>
          </div>
        </div>
      )}
    </>
  );
};
