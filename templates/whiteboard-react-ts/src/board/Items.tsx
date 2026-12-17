import { memo, useCallback, useMemo, type CSSProperties } from 'react';
import { VoteChip } from '../chrome/Voting.tsx';
import { useMyVotes, useVoteRound } from './votes.ts';
import { ME_COLOR } from '../config.ts';
import { drawOrder, viewOf } from '../items/index.ts';
import type { Item, StrokePoints } from '../module_bindings/types.ts';
import { useStore } from '../util/store.ts';
import { intersects } from './geometry.ts';
import { paintOf, useMeId } from './people.ts';
import { useSession } from './session.ts';
import { useDrawnBox } from './useDrawnBox.ts';

type NodeProps = {
  item: Item;
  points: StrokePoints | undefined;
  editing: boolean;
  /** The outline color of whoever holds the item. */
  held: string | undefined;
  erasing: boolean;
  /** Whether a round is open, or undefined when there is none. */
  voting: boolean | undefined;
  /** This person's votes on it while open, its count once closed. */
  votes: number | undefined;
};

const ItemNode = memo(
  ({ item, points, editing, held, erasing, voting, votes }: NodeProps) => {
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
        data-back={view.back ? '' : undefined}
        role="img"
        aria-label={view.label(item)}
        style={style}
      >
        <view.Body item={item} points={points} editing={editing} />
        {voting !== undefined && view.votable && (
          <VoteChip itemId={item.id} open={voting} votes={votes ?? 0} />
        )}
      </div>
    );
  }
);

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
  const round = useVoteRound(s);
  const myVotes = useMyVotes(s);
  const results = useStore(s.data, d => d.voteResults);

  const sorted = useMemo(() => [...items.values()].sort(drawOrder), [items]);
  const meId = useMeId(s);
  const mine = useMemo(() => new Set(asked ?? []), [asked]);

  // While a selection is in flight, show what was asked for.
  const heldColor = (id: bigint) => {
    const holder = selection.get(id)?.presenceId;
    if (asked && mine.has(id)) return ME_COLOR;
    if (holder === undefined || (asked && holder === meId)) return undefined;
    return paintOf(people.get(holder), meId);
  };

  return (
    <div className="items">
      {sorted
        // Held items may be dragged into view, so they are always drawn.
        .filter(
          item =>
            item.id === editing ||
            selection.has(item.id) ||
            intersects(item, drawn)
        )
        .map(item => (
          <ItemNode
            key={item.id.toString()}
            item={item}
            points={points.get(item.id)}
            editing={item.id === editing}
            held={heldColor(item.id)}
            erasing={removing?.has(item.id) ?? false}
            voting={round?.open}
            votes={
              round?.open ? myVotes.get(item.id) : results.get(item.id)?.count
            }
          />
        ))}
    </div>
  );
};
