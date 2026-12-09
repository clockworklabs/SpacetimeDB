import { useMemo, type CSSProperties } from 'react';
import type { Commands } from '../board/commands.ts';
import { useSelection } from '../board/selection.ts';
import { useSession } from '../board/session.ts';
import { ITEM_COLORS, REACTIONS, STICKERS, THICKNESSES } from '../config.ts';
import { TOOLS, type ToolId } from '../tools/index.ts';
import { useStore } from '../util/store.ts';
import { Icon, ICONS } from './Icon.tsx';

/** The color the swatches show: the selection's, none when mixed, else the next color. */
const useShownColor = () => {
  const s = useSession();
  const ids = useSelection(s);
  const items = useStore(s.data, d => d.items);
  const next = useStore(s.ui, u => u.color);
  return useMemo(() => {
    const colors = new Set(ids.flatMap(id => items.get(id)?.color ?? []));
    if (colors.size === 0) return next;
    return colors.size === 1 ? [...colors][0] : undefined;
  }, [ids, items, next]);
};

export const ToolButton = ({
  id,
  on,
  disabled,
}: {
  id: ToolId;
  on: boolean;
  disabled: boolean;
}) => {
  const s = useSession();
  const tool = TOOLS[id];
  return (
    <button
      className={on ? 'icon-button on' : 'icon-button'}
      aria-label={`${tool.label} (${tool.key})`}
      aria-pressed={on}
      data-tip={tool.label}
      data-key={tool.key}
      disabled={disabled}
      onClick={() => s.ui.patch({ tool: id, tray: undefined })}
    >
      <Icon d={tool.icon} />
    </button>
  );
};

export const Swatches = ({
  run,
  disabled,
}: {
  run: Commands;
  disabled: boolean;
}) => {
  const shown = useShownColor();
  return (
    <>
      {ITEM_COLORS.map(({ name, value }, i) => (
        <button
          key={name}
          className="icon-button swatch"
          aria-label={name}
          aria-pressed={shown === i}
          data-tip={name}
          disabled={disabled}
          onClick={() => run.recolor(i)}
        >
          <span style={{ '--swatch': value } as CSSProperties} />
        </button>
      ))}
    </>
  );
};

export const Widths = ({ disabled }: { disabled: boolean }) => {
  const s = useSession();
  const thickness = useStore(s.ui, u => u.thickness);
  return (
    <>
      {THICKNESSES.map(({ name, icon }, i) => (
        <button
          key={name}
          className="icon-button width"
          aria-label={name}
          aria-pressed={thickness === i}
          data-tip={name}
          disabled={disabled}
          onClick={() => s.ui.patch({ thickness: i })}
        >
          <Icon d={ICONS.line} width={icon} />
        </button>
      ))}
    </>
  );
};

const ShapePicker = () => {
  const s = useSession();
  const shape = useStore(s.ui, u => u.shape);
  const options = [
    { tag: 'Rect', name: 'Rectangle', icon: ICONS.rect },
    { tag: 'Ellipse', name: 'Ellipse', icon: ICONS.ellipse },
  ] as const;
  return (
    <div className="panel tray" role="group" aria-label="Shape">
      {options.map(o => (
        <button
          key={o.tag}
          className={shape === o.tag ? 'icon-button on' : 'icon-button'}
          aria-label={o.name}
          aria-pressed={shape === o.tag}
          data-tip={o.name}
          onClick={() => s.ui.patch({ shape: o.tag })}
        >
          <Icon d={o.icon} />
        </button>
      ))}
    </div>
  );
};

const StickerPicker = () => {
  const s = useSession();
  const sticker = useStore(s.ui, u => u.sticker);
  return (
    <div className="panel tray" role="group" aria-label="Sticker">
      {STICKERS.map(({ emoji, name }, i) => (
        <button
          key={name}
          className={
            sticker === i ? 'icon-button emoji on' : 'icon-button emoji'
          }
          aria-label={name}
          aria-pressed={sticker === i}
          data-tip={name}
          onClick={() => s.ui.patch({ sticker: i })}
        >
          {emoji}
        </button>
      ))}
    </div>
  );
};

export const ReactionTray = ({ run }: { run: Commands }) => {
  const s = useSession();
  return (
    <div className="panel tray" role="menu" aria-label="Reactions">
      {REACTIONS.map(({ emoji, name }, i) => (
        <button
          key={name}
          className="icon-button emoji"
          role="menuitem"
          aria-label={name}
          data-tip={name}
          data-key={String(i + 1)}
          onClick={() => {
            run.react(i);
            s.ui.patch({ tray: undefined });
          }}
        >
          {emoji}
        </button>
      ))}
    </div>
  );
};

export const Toolbar = ({ run }: { run: Commands }) => {
  const s = useSession();
  const tool = useStore(s.ui, u => u.tool);
  const tray = useStore(s.ui, u => u.tray);
  const online = useStore(s.online);
  const offline = !online;
  return (
    <div className="toolbar-row">
      <div className="tray-slot">
        {tray === 'reactions' && online && <ReactionTray run={run} />}
        {!tray && tool === 'shape' && online && <ShapePicker />}
        {!tray && tool === 'sticker' && online && <StickerPicker />}
      </div>
      <div className="panel toolbar" role="toolbar" aria-label="Tools">
        {(Object.keys(TOOLS) as ToolId[]).map(id => (
          <ToolButton key={id} id={id} on={tool === id} disabled={offline} />
        ))}
        <span className="divider" />
        <Swatches run={run} disabled={offline} />
        <span className="divider" />
        <Widths disabled={offline || tool !== 'pen'} />
        <span className="divider" />
        <button
          className="icon-button"
          aria-label="Add image"
          data-tip="Add image"
          disabled={offline}
          onClick={() => run.pickImages()}
        >
          <Icon d={ICONS.image} />
        </button>
        <button
          className={tray === 'reactions' ? 'icon-button on' : 'icon-button'}
          aria-label="React (R)"
          aria-expanded={tray === 'reactions'}
          data-tip="React"
          data-key="R"
          disabled={offline}
          onClick={() =>
            s.ui.patch({ tray: tray === 'reactions' ? undefined : 'reactions' })
          }
        >
          <Icon d={ICONS.react} />
        </button>
        <button
          className="icon-button"
          aria-label="Cursor chat (/)"
          data-tip="Cursor chat"
          data-key="/"
          disabled={offline}
          onClick={() => s.ui.patch({ chatting: true, tray: undefined })}
        >
          <Icon d={ICONS.chat} />
        </button>
      </div>
    </div>
  );
};
