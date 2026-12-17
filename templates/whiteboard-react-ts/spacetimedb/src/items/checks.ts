import { SenderError } from 'spacetimedb/server';
import { ITEM_COLORS, TEXT_LENGTH, THICKNESSES } from '../limits';
import type { PointsData } from '../schema';

export const knownColor = (color: number) =>
  Number.isInteger(color) && color >= 0 && color < ITEM_COLORS;

export const knownThickness = (thickness: number) =>
  THICKNESSES.includes(thickness);

export const checkText = (text: string) => {
  if (text.length > TEXT_LENGTH) throw new SenderError('Text is too long');
};

export const noPoints = (points: PointsData | undefined) => {
  if (points) throw new SenderError('Only strokes have points');
};
