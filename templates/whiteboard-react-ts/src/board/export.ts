import { drawOrder, viewOf } from '../items/index.ts';
import type { Measure } from '../items/types.ts';
import type {
  Image as ImageRow,
  Item,
  Link,
  StrokePoints,
} from '../module_bindings/types.ts';
import { arrowPath, bounds } from './geometry.ts';

const PAD = 48;
const BACKGROUND = '#060606';
const ARROW = '#b6c0cf';
/** Browsers refuse canvases much larger than this. */
const MAX_PIXELS = 8192;

/** The whole board as an SVG document, or undefined when it is empty. */
export const boardSvg = (
  items: Iterable<Item>,
  points: ReadonlyMap<bigint, StrokePoints>,
  links: Iterable<Link>,
  measure: Measure,
  images: ReadonlyMap<bigint, ImageRow> = new Map()
) => {
  const rows = [...items].sort(drawOrder);
  const box = bounds(rows);
  if (!box) return undefined;
  const byId = new Map(rows.map(r => [r.id, r]));
  const x = box.x - PAD;
  const y = box.y - PAD;
  const width = box.width + PAD * 2;
  const height = box.height + PAD * 2;
  const arrows = [...links]
    .map(l => {
      const from = byId.get(l.fromItemId);
      const to = byId.get(l.toItemId);
      return from && to
        ? `<path d="${arrowPath(from, to)}" fill="none" stroke="${ARROW}" stroke-width="2" marker-end="url(#head)"/>`
        : '';
    })
    .join('');
  return {
    width,
    height,
    svg:
      `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="${x} ${y} ${width} ${height}">` +
      `<defs><marker id="head" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto"><path d="M0 0L10 5L0 10z" fill="${ARROW}"/></marker></defs>` +
      `<rect x="${x}" y="${y}" width="${width}" height="${height}" fill="${BACKGROUND}"/>` +
      rows
        .map(item =>
          viewOf(item).svg(item, points.get(item.id), measure, images)
        )
        .join('') +
      arrows +
      `</svg>`,
  };
};

export const canvasMeasure = (): Measure => {
  const ctx = document.createElement('canvas').getContext('2d')!;
  return (text, size) => {
    ctx.font = `600 ${size}px Inter, 'Segoe UI', Arial, sans-serif`;
    return ctx.measureText(text).width;
  };
};

/** Downloads the board as a PNG, drawn at twice its size where it fits. */
export const downloadPng = async (
  doc: { svg: string; width: number; height: number },
  name: string
) => {
  const scale = Math.min(2, MAX_PIXELS / doc.width, MAX_PIXELS / doc.height);
  const url = URL.createObjectURL(
    new Blob([doc.svg], { type: 'image/svg+xml' })
  );
  try {
    const image = new Image();
    image.src = url;
    await image.decode();
    const canvas = document.createElement('canvas');
    canvas.width = Math.round(doc.width * scale);
    canvas.height = Math.round(doc.height * scale);
    canvas
      .getContext('2d')!
      .drawImage(image, 0, 0, canvas.width, canvas.height);
    const png = await new Promise<Blob | null>(resolve =>
      canvas.toBlob(resolve, 'image/png')
    );
    if (!png) throw new Error('The board is too large to export');
    const link = document.createElement('a');
    link.href = URL.createObjectURL(png);
    link.download = `${name}.png`;
    link.click();
    URL.revokeObjectURL(link.href);
  } finally {
    URL.revokeObjectURL(url);
  }
};
