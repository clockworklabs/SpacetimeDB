import { STICKERS } from '../config.ts';
import type { BodyProps } from './types.ts';

export const StickerBody = ({ item }: BodyProps<'Sticker'>) => (
  <div className="sticker" style={{ fontSize: item.height * 0.8 }}>
    {STICKERS[item.kind.value.emoji]?.emoji}
  </div>
);
