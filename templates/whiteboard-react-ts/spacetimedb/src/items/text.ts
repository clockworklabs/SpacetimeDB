import { SenderError } from 'spacetimedb/server';
import { TEXT_LENGTH } from '../limits';
import type { PointsData } from '../schema';

export const checkText = (text: string) => {
  if (text.length > TEXT_LENGTH) throw new SenderError('Text is too long');
};

export const noPoints = (points: PointsData | undefined) => {
  if (points) throw new SenderError('Only strokes have points');
};
