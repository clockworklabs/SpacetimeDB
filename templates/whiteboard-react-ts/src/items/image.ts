import { ImageBody } from './ImageBody.tsx';
import type { ItemView } from './types.ts';

const base64 = (bytes: Uint8Array) => {
  let text = '';
  for (const b of bytes) text += String.fromCharCode(b);
  return btoa(text);
};

export const image: ItemView<'Image'> = {
  Body: ImageBody,
  label: () => 'Image',
  svg({ x, y, width, height, kind }, _points, _measure, images) {
    const row = images.get(kind.value.imageId);
    if (!row) return '';
    return `<image x="${x}" y="${y}" width="${width}" height="${height}" preserveAspectRatio="none" href="data:${row.mime};base64,${base64(row.bytes)}"/>`;
  },
  keepRatio: true,
  votable: true,
};
