import { ITEM_COLORS } from '../config.ts';
import { FrameBody } from './FrameBody.tsx';
import { escapeXml } from './svgText.ts';
import type { ItemView } from './types.ts';

const TITLE_SIZE = 18;
const PAD = 16;

export const frame: ItemView<'Frame'> = {
  Body: FrameBody,
  label: ({ kind: { value } }) =>
    `${value.column ? 'Column' : 'Frame'}, ${value.title || 'untitled'}`,
  text: item => item.kind.value.title,
  svg(item) {
    const color = ITEM_COLORS[item.color]?.value;
    const { x, y, width, height } = item;
    return (
      `<rect x="${x + 1}" y="${y + 1}" width="${width - 2}" height="${height - 2}" rx="10" fill="${color}" fill-opacity="0.06" stroke="${color}" stroke-opacity="0.55" stroke-width="2"/>` +
      `<text x="${x + PAD}" y="${y + PAD + TITLE_SIZE}" font-family="Inter, 'Segoe UI', Arial, sans-serif" font-size="${TITLE_SIZE}" font-weight="700" fill="${color}">${escapeXml(item.kind.value.title)}</text>`
    );
  },
  back: true,
};
