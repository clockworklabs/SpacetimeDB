import type { Point } from '../board/geometry.ts';
import { ArrowPreview } from './ArrowPreview.tsx';
import type { Tool } from './types.ts';

declare module '../board/session.ts' {
  interface Draft {
    arrow?: { from: bigint; to: Point; target?: bigint };
  }
}

export const arrowTool: Tool = {
  label: 'Arrow',
  key: 'A',
  icon: 'M5 19L19 5M11 5h8v8',
  cursor: 'crosshair',
  down(s, { at, target }) {
    if (target.kind !== 'item') return undefined;
    const from = target.id;
    s.draft.set({ arrow: { from, to: at } });
    return {
      move({ at, target }) {
        const over =
          target.kind === 'item' && target.id !== from ? target.id : undefined;
        s.draft.set({ arrow: { from, to: at, target: over } });
        s.pointer.move(at.x, at.y, { tag: 'Move' });
      },
      up({ target }) {
        s.draft.set({});
        if (target.kind === 'item' && target.id !== from) {
          void s.call('addLink', { fromItemId: from, toItemId: target.id });
        }
      },
      cancel: () => s.draft.set({}),
    };
  },
  Preview: ArrowPreview,
};
