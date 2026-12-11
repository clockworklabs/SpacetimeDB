import type { Commands } from '../board/commands.ts';
import { useMe } from '../board/people.ts';
import { useSession } from '../board/session.ts';
import { useStore } from '../util/store.ts';
import { Icon, ICONS } from './Icon.tsx';
import { TipButton } from './Tooltip.tsx';

export const UndoRedo = ({ run }: { run: Commands }) => {
  const s = useSession();
  const me = useMe(s);
  const online = useStore(s.online);
  return (
    <div className="panel corner undo">
      <TipButton
        tip="Undo"
        keys="Ctrl Z"
        disabled={!online || !me?.canUndo}
        onClick={run.undo}
      >
        <Icon d={ICONS.undo} />
      </TipButton>
      <TipButton
        tip="Redo"
        keys="Ctrl Shift Z"
        disabled={!online || !me?.canRedo}
        onClick={run.redo}
      >
        <Icon d={ICONS.redo} />
      </TipButton>
    </div>
  );
};

export const Zoom = ({ run }: { run: Commands }) => {
  const s = useSession();
  const zoom = useStore(s.camera, c => Math.round(c.zoom * 100));
  return (
    <div className="panel corner zoom">
      <TipButton tip="Zoom out" keys="-" onClick={run.zoomOut}>
        <Icon d={ICONS.zoomOut} size={20} />
      </TipButton>
      <TipButton
        className="icon-button percent"
        tip="Reset zoom"
        keys="Shift 0"
        onClick={run.resetZoom}
      >
        {zoom}%
      </TipButton>
      <TipButton tip="Zoom in" keys="+" onClick={run.zoomIn}>
        <Icon d={ICONS.zoomIn} size={20} />
      </TipButton>
      <TipButton tip="Fit to screen" keys="Shift 1" onClick={run.fit}>
        <Icon d={ICONS.fit} size={20} />
      </TipButton>
    </div>
  );
};
