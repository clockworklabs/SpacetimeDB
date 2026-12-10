import type { ShapeType } from '../module_bindings/types.ts';
import type { ToolId } from '../tools/index.ts';
import { createStore } from '../util/store.ts';

export type Tray = 'reactions' | 'timer' | 'vote' | 'people';

type Ui = {
  tool: ToolId;
  /** Index into ITEM_COLORS for the next item. */
  color: number;
  /** Index into THICKNESSES. */
  thickness: number;
  shape: ShapeType['tag'];
  /** Index into STICKERS. */
  sticker: number;
  tray: Tray | undefined;
  /** The item whose text is open for typing. */
  editing: bigint | undefined;
  chatting: boolean;
  /** The presence whose view this tab follows. */
  following: bigint | undefined;
  /** The selection sent but not yet confirmed. */
  selecting: readonly bigint[] | undefined;
  /** The arrow picked for deleting. Arrows aren't held, so this stays local. */
  link: bigint | undefined;
  notice: { id: number; text: string } | undefined;
  menuOpen: boolean;
};

const NOTICE_MS = 4000;

export const createUi = () => {
  const ui = createStore<Ui>({
    tool: 'select',
    color: 0,
    thickness: 0,
    shape: 'Rect',
    sticker: 0,
    tray: undefined,
    editing: undefined,
    chatting: false,
    following: undefined,
    selecting: undefined,
    link: undefined,
    notice: undefined,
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
