import type { Measure } from './types.ts';

export const escapeXml = (s: string) =>
  s.replace(/[<>&"']/g, c => `&#${c.charCodeAt(0)};`);

/** Breaks text into lines no wider than `width`, splitting long words. */
export const wrap = (
  text: string,
  width: number,
  size: number,
  measure: Measure
) => {
  const lines: string[] = [];
  for (const paragraph of text.split('\n')) {
    let line = '';
    for (const word of paragraph.split(/\s+/).filter(Boolean)) {
      const next = line ? `${line} ${word}` : word;
      if (measure(next, size) <= width) {
        line = next;
        continue;
      }
      if (line) lines.push(line);
      line = '';
      for (const ch of word) {
        if (measure(line + ch, size) > width && line) {
          lines.push(line);
          line = '';
        }
        line += ch;
      }
    }
    lines.push(line);
  }
  return lines;
};

/** SVG `<text>` for wrapped lines. `x` and `y` are the top left, or the center when `centered`. */
export const svgLines = (
  lines: string[],
  {
    x,
    y,
    size,
    color,
    centered,
  }: { x: number; y: number; size: number; color: string; centered?: boolean }
) => {
  const lineHeight = size * 1.35;
  const top = centered ? y - (lines.length * lineHeight) / 2 : y;
  const spans = lines
    .map(
      (line, i) =>
        `<tspan x="${x}" y="${top + size + i * lineHeight}">${escapeXml(line)}</tspan>`
    )
    .join('');
  const anchor = centered ? ' text-anchor="middle"' : '';
  return `<text font-family="Inter, 'Segoe UI', Arial, sans-serif" font-size="${size}" font-weight="600" fill="${color}"${anchor}>${spans}</text>`;
};
