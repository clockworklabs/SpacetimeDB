import type { Commands } from '../board/commands.ts';
import { useMe } from '../board/people.ts';
import { useSession } from '../board/session.ts';
import { useStore } from '../util/store.ts';
import { Icon, ICONS } from './Icon.tsx';

export const UndoRedo = ({ run }: { run: Commands }) => {
  const s = useSession();
  const me = useMe(s);
  const online = useStore(s.online);
  return (
    <div className="panel corner undo">
      <button
        className="icon-button"
        aria-label="Undo (Ctrl+Z)"
        data-tip="Undo"
        data-key="Ctrl Z"
        disabled={!online || !me?.canUndo}
        onClick={run.undo}
      >
        <Icon d={ICONS.undo} />
      </button>
      <button
        className="icon-button"
        aria-label="Redo (Ctrl+Shift+Z)"
        data-tip="Redo"
        data-key="Ctrl Shift Z"
        disabled={!online || !me?.canRedo}
        onClick={run.redo}
      >
        <Icon d={ICONS.redo} />
      </button>
    </div>
  );
};

export const Zoom = ({ run }: { run: Commands }) => {
  const s = useSession();
  const zoom = useStore(s.camera, c => Math.round(c.zoom * 100));
  return (
    <div className="panel corner zoom">
      <button
        className="icon-button"
        aria-label="Zoom out (-)"
        data-tip="Zoom out"
        data-key="-"
        onClick={run.zoomOut}
      >
        <Icon d={ICONS.zoomOut} size={20} />
      </button>
      <button
        className="icon-button percent"
        aria-label="Reset zoom (Shift+0)"
        data-tip="Reset zoom"
        data-key="Shift 0"
        onClick={run.resetZoom}
      >
        {zoom}%
      </button>
      <button
        className="icon-button"
        aria-label="Zoom in (+)"
        data-tip="Zoom in"
        data-key="+"
        onClick={run.zoomIn}
      >
        <Icon d={ICONS.zoomIn} size={20} />
      </button>
      <button
        className="icon-button"
        aria-label="Fit to screen (Shift+1)"
        data-tip="Fit to screen"
        data-key="Shift 1"
        onClick={run.fit}
      >
        <Icon d={ICONS.fit} size={20} />
      </button>
    </div>
  );
};
