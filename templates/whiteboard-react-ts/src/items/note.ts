import { ITEM_COLORS } from '../config.ts';
import { NoteBody } from './NoteBody.tsx';
import { svgLines, wrap } from './svgText.ts';
import type { ItemView } from './types.ts';

const PAD = 14;
const SIZE = 15;
const INK = '#141416';

export const note: ItemView<'Note'> = {
  Body: NoteBody,
  label: item => `Note, ${item.kind.value.text || 'empty'}`,
  text: item => item.kind.value.text,
  svg(item, _points, measure) {
    const fill = ITEM_COLORS[item.color]?.value;
    const lines = wrap(
      item.kind.value.text,
      item.width - PAD * 2,
      SIZE,
      measure
    );
    return (
      `<rect x="${item.x}" y="${item.y}" width="${item.width}" height="${item.height}" fill="${fill}"/>` +
      svgLines(lines, {
        x: item.x + PAD,
        y: item.y + PAD,
        size: SIZE,
        color: INK,
        centered: false,
      })
    );
  },
  keepRatio: false,
  votable: true,
};
