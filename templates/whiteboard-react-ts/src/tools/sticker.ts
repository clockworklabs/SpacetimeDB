import { boxAround, legalBox } from '../board/geometry.ts';
import { STICKER_SIZE } from '../config.ts';
import type { Tool } from './types.ts';

/** Each click places the picked sticker; the tool stays on for more. */
export const stickerTool: Tool = {
  label: 'Sticker',
  key: 'K',
  icon: 'M12 3l2.6 5.6 6 .6-4.5 4 1.3 6-5.4-3.1-5.4 3.1 1.3-6-4.5-4 6-.6z',
  cursor: 'copy',
  down(s, { at }) {
    void s.call('addSticker', {
      ...legalBox(boxAround(at, STICKER_SIZE)),
      emoji: s.ui.get().sticker,
    });
    return undefined;
  },
};
