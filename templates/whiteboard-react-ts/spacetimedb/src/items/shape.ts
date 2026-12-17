import { checkText, noPoints } from './checks';
import type { ItemHandler } from './types';

export const shape: ItemHandler<'Shape'> = {
  votable: true,
  validate: (value, points) => {
    checkText(value.text);
    noPoints(points);
  },
  withText: (value, text) => ({ ...value, text }),
};
