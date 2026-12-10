import { useMemo, type CSSProperties } from 'react';
import type { Commands } from '../board/commands.ts';
import { useSelection } from '../board/selection.ts';
import { useSession } from '../board/session.ts';
import { ITEM_COLORS, REACTIONS, STICKERS, THICKNESSES } from '../config.ts';
import { TOOLS, type ToolId } from '../tools/index.ts';
import { useStore } from '../util/store.ts';
import { Icon, ICONS } from './Icon.tsx';
import { TipButton } from './Tooltip.tsx';
import { TrayButton } from './Tray.tsx';

export const Swatches = ({
  run,
  disabled,
}: {
  run: Commands;
  disabled: boolean;
}) => {
  const s = useSession();
  const ids = useSelection(s);
  const items = useStore(s.data, d => d.items);
  const next = useStore(s.ui, u => u.color);
  // The selection's color, none when mixed, else the color for new items.
  const shown = useMemo(() => {
    const colors = new Set(ids.flatMap(id => items.get(id)?.color ?? []));
    if (colors.size === 0) return next;
    return colors.size === 1 ? [...colors][0] : undefined;
  }, [ids, items, next]);
  return (
    <>
      {ITEM_COLORS.map(({ name, value }, i) => (
        <TipButton
          key={name}
          className="icon-button swatch"
          tip={name}
          aria-pressed={shown === i}
          disabled={disabled}
          onClick={() => run.recolor(i)}
        >
          <span style={{ '--swatch': value } as CSSProperties} />
        </TipButton>
      ))}
    </>
  );
};

export const Thicknesses = ({
  run,
  disabled,
}: {
  run: Commands;
  disabled: boolean;
}) => {
  const s = useSession();
  const ids = useSelection(s);
  const items = useStore(s.data, d => d.items);
  const next = useStore(s.ui, u => u.thickness);
  // Like Swatches, for the selected strokes.
  const shown = useMemo(() => {
    const widths = new Set(
      ids.flatMap(id => {
        const kind = items.get(id)?.kind;
        return kind?.tag === 'Stroke' ? kind.value.thickness : [];
      })
    );
    if (widths.size === 0) return next;
    if (widths.size > 1) return undefined;
    const [width] = widths;
    return THICKNESSES.findIndex(t => t.value === width);
  }, [ids, items, next]);
  return (
    <>
      {THICKNESSES.map(({ name, icon }, i) => (
        <TipButton
          key={name}
          className="icon-button thickness"
          tip={name}
          aria-pressed={shown === i}
          disabled={disabled}
          onClick={() => run.setThickness(i)}
        >
          <Icon d={ICONS.line} width={icon} />
        </TipButton>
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
    <div className="panel" role="group" aria-label="Shape">
      {options.map(o => (
        <TipButton
          key={o.tag}
          className={shape === o.tag ? 'icon-button on' : 'icon-button'}
          tip={o.name}
          aria-pressed={shape === o.tag}
          onClick={() => s.ui.patch({ shape: o.tag })}
        >
          <Icon d={o.icon} />
        </TipButton>
      ))}
    </div>
  );
};

const StickerPicker = () => {
  const s = useSession();
  const sticker = useStore(s.ui, u => u.sticker);
  return (
    <div className="panel" role="group" aria-label="Sticker">
      {STICKERS.map(({ emoji, name }, i) => (
        <TipButton
          key={name}
          className={
            sticker === i ? 'icon-button emoji on' : 'icon-button emoji'
          }
          tip={name}
          aria-pressed={sticker === i}
          onClick={() => s.ui.patch({ sticker: i })}
        >
          {emoji}
        </TipButton>
      ))}
    </div>
  );
};

const ReactionTray = ({ run }: { run: Commands }) => {
  const s = useSession();
  return (
    <div className="panel" role="menu" aria-label="Reactions">
      {REACTIONS.map(({ emoji, name }, i) => (
        <TipButton
          key={name}
          className="icon-button emoji"
          role="menuitem"
          tip={name}
          // Shown in the tip only; the label stays the name.
          data-key={String(i + 1)}
          onClick={() => {
            run.react(i);
            s.ui.patch({ tray: undefined });
          }}
        >
          {emoji}
        </TipButton>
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
          <TipButton
            key={id}
            className={tool === id ? 'icon-button on' : 'icon-button'}
            tip={TOOLS[id].label}
            keys={TOOLS[id].key}
            aria-pressed={tool === id}
            disabled={offline}
            onClick={() => s.ui.patch({ tool: id, tray: undefined })}
          >
            <Icon d={TOOLS[id].icon} />
          </TipButton>
        ))}
        <span className="divider" />
        <Swatches run={run} disabled={offline} />
        <span className="divider" />
        <Thicknesses run={run} disabled={offline} />
        <span className="divider" />
        <TipButton
          tip="Add image"
          disabled={offline}
          onClick={() => run.pickImages()}
        >
          <Icon d={ICONS.image} />
        </TipButton>
        <TrayButton tray="reactions" label="React" shortcut="R">
          <Icon d={ICONS.react} />
        </TrayButton>
        <TipButton
          tip="Cursor chat"
          keys="/"
          disabled={offline}
          onClick={() => s.ui.patch({ chatting: true, tray: undefined })}
        >
          <Icon d={ICONS.chat} />
        </TipButton>
      </div>
    </div>
  );
};
