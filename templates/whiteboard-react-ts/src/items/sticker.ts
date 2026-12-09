import { STICKERS } from '../config.ts';
import { StickerBody } from './StickerBody.tsx';
import type { ItemView } from './types.ts';

export const sticker: ItemView<'Sticker'> = {
  Body: StickerBody,
  label: item =>
    `Sticker, ${STICKERS[item.kind.value.emoji]?.name ?? 'unknown'}`,
  svg: ({ x, y, width, height, kind }) =>
    `<text x="${x + width / 2}" y="${y + height / 2}" font-size="${height * 0.8}" text-anchor="middle" dominant-baseline="central">${STICKERS[kind.value.emoji]?.emoji ?? ''}</text>`,
  keepRatio: true,
};
