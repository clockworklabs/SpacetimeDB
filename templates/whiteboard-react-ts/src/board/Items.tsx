import { memo, useCallback, useMemo, type CSSProperties } from 'react';
import { ME_COLOR, PERSON_COLORS } from '../config.ts';
import { viewOf } from '../items/index.ts';
import type { Item, StrokePoints } from '../module_bindings/types.ts';
import { useStore } from '../util/store.ts';
import { intersects } from './geometry.ts';
import { useMeId } from './people.ts';
import { useSession } from './session.ts';
import { useDrawnBox } from './useDrawnBox.ts';

type NodeProps = {
  item: Item;
  points: StrokePoints | undefined;
  editing: boolean;
  /** The outline color of whoever holds the item. */
  held: string | undefined;
  erasing: boolean;
};

const ItemNode = memo(({ item, points, editing, held, erasing }: NodeProps) => {
  const s = useSession();
  const view = viewOf(item);
  const register = useCallback(
    (el: HTMLDivElement | null) => s.motion.registerItem(item.id, el),
    [s, item.id]
  );
  const style = {
    left: item.x,
    top: item.y,
    width: item.width,
    height: item.height,
    '--held': held,
  } as CSSProperties;
  return (
    <div
      ref={register}
      className="item"
      data-item={item.id.toString()}
      data-held={held ? '' : undefined}
      data-erasing={erasing ? '' : undefined}
      role="img"
      aria-label={view.label(item)}
      style={style}
    >
      <view.Body item={item} points={points} editing={editing} />
    </div>
  );
});

export const Items = () => {
  const s = useSession();
  const items = useStore(s.data, d => d.items);
  const points = useStore(s.data, d => d.points);
  const selection = useStore(s.data, d => d.selection);
  const people = useStore(s.data, d => d.people);
  const asked = useStore(s.ui, u => u.selecting);
  const editing = useStore(s.ui, u => u.editing);
  const removing = useStore(s.draft, d => d.removing);
  const drawn = useDrawnBox();

  const sorted = useMemo(
    () => [...items.values()].sort((a, b) => a.z - b.z),
    [items]
  );
  const meId = useMeId(s);
  const mine = useMemo(() => new Set(asked ?? []), [asked]);

  const colorOf = (presenceId: bigint) =>
    PERSON_COLORS[people.get(presenceId)?.color ?? 0];
  // While a selection is in flight, show what was asked for.
  const heldColor = (id: bigint) => {
    const holder = selection.get(id)?.presenceId;
    if (asked && mine.has(id)) return ME_COLOR;
    if (holder === undefined || (asked && holder === meId)) return undefined;
    return holder === meId ? ME_COLOR : colorOf(holder);
  };

  return (
    <div className="items">
      {sorted
        .filter(item => item.id === editing || intersects(item, drawn))
        .map(item => (
          <ItemNode
            key={item.id.toString()}
            item={item}
            points={points.get(item.id)}
            editing={item.id === editing}
            held={heldColor(item.id)}
            erasing={removing?.has(item.id) ?? false}
          />
        ))}
    </div>
  );
};
