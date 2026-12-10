import { SenderError } from 'spacetimedb/server';
import { noPoints } from './checks';
import type { ItemHandler } from './types';

export const image: ItemHandler<'Image'> = {
  erasable: false,
  votable: true,
  validate: (value, points, { ctx, boardId }) => {
    // Pasting from another board can't borrow its pictures.
    if (ctx.db.image.id.find(value.imageId)?.boardId !== boardId)
      throw new SenderError('That image is not on this board');
    noPoints(points);
  },
};
