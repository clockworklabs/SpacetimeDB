import type { ShapeType } from '../module_bindings/types.ts';
import type { ToolId } from '../tools/index.ts';
import { createStore } from '../util/store.ts';

export type Tray = 'reactions' | 'timer' | 'vote' | 'people';

type Ui = {
  tool: ToolId;
  /** Index into ITEM_COLORS. */
  color: number;
  /** Index into THICKNESSES. */
  thickness: number;
  shape: ShapeType['tag'];
  /** Whether the frame tool makes columns. */
  column: boolean;
  /** Index into STICKERS. */
  sticker: number;
  tray?: Tray;
  editing?: bigint;
  chatting: boolean;
  following?: bigint;
  /** The selection sent but not yet confirmed. */
  selecting?: readonly bigint[];
  /** The arrow picked for deleting. Arrows aren't held, so this stays local. */
  link?: bigint;
  notice?: { id: number; text: string };
  menuOpen: boolean;
};

const NOTICE_MS = 4000;

export const createUi = () => {
  const ui = createStore<Ui>({
    tool: 'select',
    color: 0,
    thickness: 0,
    shape: 'Rect',
    column: false,
    sticker: 0,
    chatting: false,
    menuOpen: false,
  });
  let noticeId = 0;
  return {
    ...ui,
    patch(change: Partial<Ui>) {
      ui.set(prev => ({ ...prev, ...change }));
    },
    notify(text: string) {
      const id = ++noticeId;
      ui.set(prev => ({ ...prev, notice: { id, text } }));
      setTimeout(() => {
        ui.set(prev =>
          prev.notice?.id === id ? { ...prev, notice: undefined } : prev
        );
      }, NOTICE_MS);
    },
  };
};
