import { checkText, noPoints } from './checks';
import type { ItemHandler } from './types';

export const note: ItemHandler<'Note'> = {
  erasable: false,
  votable: true,
  validate: (value, points) => {
    checkText(value.text);
    noPoints(points);
  },
  withText: (_value, text) => ({ text }),
};
