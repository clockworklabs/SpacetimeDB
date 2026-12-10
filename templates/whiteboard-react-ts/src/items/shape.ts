import { ITEM_COLORS } from '../config.ts';
import { ShapeBody } from './ShapeBody.tsx';
import { svgLines, wrap } from './svgText.ts';
import type { ItemView } from './types.ts';

const SIZE = 17;
const BORDER = 2;
const TEXT = '#f4f6fc';

export const shape: ItemView<'Shape'> = {
  Body: ShapeBody,
  label: item =>
    `${item.kind.value.shape.tag === 'Ellipse' ? 'Ellipse' : 'Rectangle'}, ${item.kind.value.text || 'empty'}`,
  text: item => item.kind.value.text,
  svg(item, _points, measure) {
    const color = ITEM_COLORS[item.color]?.value;
    const { x, y, width, height } = item;
    const paint = `fill="${color}" fill-opacity="0.1" stroke="${color}" stroke-width="${BORDER}"`;
    const outline =
      item.kind.value.shape.tag === 'Ellipse'
        ? `<ellipse cx="${x + width / 2}" cy="${y + height / 2}" rx="${(width - BORDER) / 2}" ry="${(height - BORDER) / 2}" ${paint}/>`
        : `<rect x="${x + BORDER / 2}" y="${y + BORDER / 2}" width="${width - BORDER}" height="${height - BORDER}" ${paint}/>`;
    const lines = wrap(item.kind.value.text, width * 0.8, SIZE, measure);
    return (
      outline +
      svgLines(lines, {
        x: x + width / 2,
        y: y + height / 2,
        size: SIZE,
        color: TEXT,
        centered: true,
      })
    );
  },
  keepRatio: false,
  votable: true,
};
