import { useMemo } from 'react';
import { ITEM_COLORS } from '../config.ts';
import type { StrokePoint } from '../module_bindings/types.ts';
import { useStore } from '../util/store.ts';
import { TOOLS } from '../tools/index.ts';
import type { Tool } from '../tools/types.ts';
import { bounds, HANDLES } from './geometry.ts';
import { strokeOutline } from './strokes.ts';
import { useMeId } from './people.ts';
import { useSelection } from './selection.ts';
import { useSession } from './session.ts';

export const InkPath = ({
  points,
  color,
  thickness,
}: {
  points: readonly StrokePoint[];
  color: number;
  thickness: number;
}) => {
  const d = useMemo(
    () => strokeOutline(points, thickness),
    [points, thickness]
  );
  return <path d={d} fill={ITEM_COLORS[color]?.value} />;
};

/** Others' strokes still being drawn. */
export const Ink = () => {
  const s = useSession();
  const rows = useStore(s.data, d => d.ink);
  const meId = useMeId(s);
  const strokes = useMemo(() => {
    const byTab = new Map<
      bigint,
      { points: StrokePoint[]; color: number; thickness: number }
    >();
    for (const row of [...rows.values()].sort((a, b) =>
      a.id < b.id ? -1 : 1
    )) {
      if (row.presenceId === meId) continue;
      const stroke = byTab.get(row.presenceId);
      if (stroke) stroke.points = [...stroke.points, ...row.points];
      else
        byTab.set(row.presenceId, {
          points: row.points,
          color: row.color,
          thickness: row.thickness,
        });
    }
    return [...byTab];
  }, [rows, meId]);
  return (
    <svg className="overlay" aria-hidden="true">
      {strokes.map(([id, stroke]) => (
        <InkPath key={id.toString()} {...stroke} />
      ))}
    </svg>
  );
};

/** What the current tool shows while pressed. */
export const ToolPreview = () => {
  const s = useSession();
  const tool = useStore(s.ui, u => u.tool);
  const { Preview } = TOOLS[tool] as Tool;
  return (
    <svg className="overlay" aria-hidden="true">
      {Preview && <Preview />}
    </svg>
  );
};

/** This tab's selection frame and resize handles. */
export const SelectionFrame = () => {
  const s = useSession();
  const ids = useSelection(s);
  const zoom = useStore(s.camera, c => c.zoom);
  const tool = useStore(s.ui, u => u.tool);
  const editing = useStore(s.ui, u => u.editing);
  useStore(s.motion.version);
  useStore(s.data, d => d.items);
  const box = bounds(ids.flatMap(id => s.motion.boxOf(id) ?? []));
  if (!box || editing !== undefined) return null;
  const pad = 6 / zoom;
  const size = 10 / zoom;
  const hit = 24 / zoom;
  const outer = {
    x: box.x - pad,
    y: box.y - pad,
    width: box.width + pad * 2,
    height: box.height + pad * 2,
  };
  return (
    <div
      className="selection"
      style={{
        left: outer.x,
        top: outer.y,
        width: outer.width,
        height: outer.height,
        borderWidth: 2 / zoom,
      }}
    >
      {tool === 'select' &&
        HANDLES.map(({ h, v }, i) => (
          <div
            key={i}
            className="handle"
            data-handle={i}
            style={{
              left: ((h + 1) / 2) * outer.width - hit / 2,
              top: ((v + 1) / 2) * outer.height - hit / 2,
              width: hit,
              height: hit,
              cursor:
                h === 0
                  ? 'ns-resize'
                  : v === 0
                    ? 'ew-resize'
                    : h === v
                      ? 'nwse-resize'
                      : 'nesw-resize',
            }}
          >
            <span
              style={{ width: size, height: size, borderWidth: 2 / zoom }}
            />
          </div>
        ))}
    </div>
  );
};
