import { SenderError } from 'spacetimedb/server';
import { STICKERS } from '../limits';
import { noPoints } from './checks';
import type { ItemHandler } from './types';

export const sticker: ItemHandler<'Sticker'> = {
  validate: (value, points) => {
    if (value.emoji >= STICKERS) throw new SenderError('Unknown sticker');
    noPoints(points);
  },
};
