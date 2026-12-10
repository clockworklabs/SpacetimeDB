import { checkText, noPoints } from './checks';
import type { ItemHandler } from './types';

export const shape: ItemHandler<'Shape'> = {
  erasable: false,
  votable: true,
  validate: (value, points) => {
    checkText(value.text);
    noPoints(points);
  },
  withText: (value, text) => ({ ...value, text }),
};
