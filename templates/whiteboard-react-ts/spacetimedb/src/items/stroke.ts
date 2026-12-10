import { SenderError } from 'spacetimedb/server';
import { MIN_SIZE, POINTS_PER_STROKE } from '../limits';
import { knownThickness } from './checks';
import type { ItemHandler } from './types';

export const stroke: ItemHandler<'Stroke'> = {
  erasable: true,
  votable: false,
  validate: (value, points) => {
    if (!knownThickness(value.thickness)) {
      throw new SenderError('Unknown line width');
    }
    if (!points) throw new SenderError('A stroke needs points');
    const { baseWidth, baseHeight } = points;
    if (baseWidth < MIN_SIZE || baseHeight < MIN_SIZE) {
      throw new SenderError('Stroke is too small');
    }
    if (points.points.length < 2 || points.points.length > POINTS_PER_STROKE) {
      throw new SenderError('Stroke has too many or too few points');
    }
    for (const p of points.points) {
      if (p.x < 0 || p.y < 0 || p.x > baseWidth || p.y > baseHeight) {
        throw new SenderError('Stroke point outside its box');
      }
    }
  },
};
