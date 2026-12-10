import { SenderError } from 'spacetimedb/server';
import { TITLE_LENGTH } from '../limits';
import { noPoints } from './checks';
import type { ItemHandler } from './types';

export const frame: ItemHandler<'Frame'> = {
  erasable: false,
  votable: false,
  validate: (value, points) => {
    if (value.title.length > TITLE_LENGTH)
      throw new SenderError('Title is too long');
    noPoints(points);
  },
  withText: (_value, title) => ({ title }),
};
