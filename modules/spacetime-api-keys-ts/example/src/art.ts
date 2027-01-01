import { variantIndex } from './model';

type Shape = [fill: string, points: string];

function svg(content: string): string {
  return `<svg viewBox="0 0 100 100" aria-hidden="true">${content}</svg>`;
}
function draw(shapes: Shape[]): string {
  return shapes
    .map(([fill, points]) => `<polygon fill="${fill}" points="${points}"/>`)
    .join('');
}
function shadow(cx: number, cy: number, rx: number): string {
  return `<ellipse cx="${cx}" cy="${cy}" rx="${rx}" ry="${rx * 0.28}" fill="#0004"/>`;
}

const DOME = svg(
  shadow(50, 86, 47) +
    draw([
      ['#8b98a5', '4,74 96,74 90,87 74,93 26,93 10,87'],
      ['#c9d2dc', '4,74 14,65 86,65 96,74 84,82 16,82'],
      ['#3f7f3a', '24,76 36,54 48,76'],
      ['#5ba84d', '24,76 36,54 36,76'],
      ['#3f7f3a', '54,76 66,50 78,76'],
      ['#5ba84d', '54,76 66,50 66,76'],
    ]) +
    `<g opacity=".78">${draw([
      ['#c5eefa', '10,75 15,46 34,50 30,78'],
      ['#e2f7fd', '15,46 32,24 34,50'],
      ['#a5dff0', '32,24 50,17 50,42 34,50'],
      ['#7cc6de', '50,17 68,24 66,50 50,42'],
      ['#4f9fbe', '68,24 85,46 66,50'],
      ['#3a86a6', '85,46 90,75 70,78 66,50'],
    ])}</g>` +
    `<g opacity=".4">${draw([
      ['#c5eefa', '30,78 34,50 50,42 50,80'],
      ['#4f9fbe', '70,78 66,50 50,42 50,80'],
    ])}</g>`
);

const POD = svg(
  shadow(50, 88, 36) +
    draw([
      ['#56636f', '24,78 32,78 26,94 16,94'],
      ['#3b4854', '68,78 76,78 84,94 74,94'],
      ['#56636f', '48.5,6 51.5,6 51.5,24 48.5,24'],
      ['#4cf490', '46,2 54,2 54,8 46,8'],
      ['#c9d2dc', '50,18 34,26 24,46 24,84 50,88'],
      ['#8b98a5', '50,18 66,26 76,46 76,84 50,88'],
      ['#4cf490', '24,60 50,62 50,69 24,67'],
      ['#35ab65', '76,60 50,62 50,69 76,67'],
      ['#3b4854', '50,30 38,36 38,49 50,55'],
      ['#2a353e', '50,30 62,36 62,49 50,55'],
      ['#8fdcff', '50,34 42,38 42,47 50,51'],
      ['#2f7ea3', '50,34 58,38 58,47 50,51'],
      ['#3b4854', '50,70 42,73 42,87 50,88'],
      ['#2a353e', '50,70 58,73 58,87 50,88'],
    ])
);

const SOLAR = svg(
  shadow(54, 88, 34) +
    draw([
      ['#56636f', '48,56 54,56 54,88 48,88'],
      ['#3b4854', '54,56 59,56 59,86 54,88'],
      ['#8b98a5', '6,47 78,22 97,58 25,86'],
      ['#c9d2dc', '6,43 78,18 97,54 25,82'],
      ['#2b5cae', '11,44 42,33 60,64 28,76'],
      ['#1d4180', '45,32 75,21 91,53 63,63'],
      ['#4a83dc', '11,44 42,33 33,61 28,76'],
      ['#2b5cae', '45,32 75,21 67,49 63,63'],
    ]) +
    '<path d="M17 55l31-11M23 66l31-12M26 39l18 31M51 43l30-11M57 53l30-11M60 27l17 31" stroke="#0d2450" stroke-width="1.6"/>'
);

function pine(x: number, y: number, scale: number): string {
  return `<g transform="translate(${x} ${y}) scale(${scale})">${draw([
    ['#7a5131', '-5,-14 0,-14 0,2 -5,0'],
    ['#523521', '0,-14 5,-14 5,0 0,2'],
    ['#4f9a48', '0,-46 -26,-12 0,-6'],
    ['#2f6b34', '0,-46 26,-12 0,-6'],
    ['#5fae53', '0,-64 -21,-32 0,-26'],
    ['#38793b', '0,-64 21,-32 0,-26'],
    ['#76c264', '0,-82 -15,-52 0,-47'],
    ['#438a43', '0,-82 15,-52 0,-47'],
  ])}</g>`;
}
function leafy(x: number, y: number, scale: number): string {
  return `<g transform="translate(${x} ${y}) scale(${scale})">${draw([
    ['#7a5131', '-5,-28 0,-28 0,2 -6,0'],
    ['#523521', '0,-28 5,-28 6,0 0,2'],
    ['#5fae53', '0,-80 -20,-73 -31,-52 -24,-31 0,-23'],
    ['#38793b', '0,-80 20,-73 31,-52 24,-31 0,-23'],
    ['#86d070', '0,-80 -20,-73 -31,-52 -10,-55'],
    ['#4f9a48', '0,-80 20,-73 14,-54 -10,-55'],
  ])}</g>`;
}
// Picked by tile position so every viewer sees the same one.
const TREES = [
  svg(shadow(50, 90, 27) + leafy(50, 90, 1)),
  svg(shadow(50, 90, 25) + pine(50, 90, 1)),
  svg(
    shadow(36, 80, 18) +
      shadow(66, 92, 20) +
      pine(36, 80, 0.8) +
      leafy(66, 92, 0.72)
  ),
];

function rock(x: number, y: number, scale: number): string {
  return `<g transform="translate(${x} ${y}) scale(${scale})">${draw([
    ['#7d868f', '-36,0 -30,-26 -6,-14 -8,8 -26,8'],
    ['#b9c1c9', '-30,-26 -10,-42 16,-38 -6,-14'],
    ['#98a1aa', '16,-38 34,-20 20,-8 -6,-14'],
    ['#59626b', '34,-20 38,0 24,9 -8,8 -6,-14 20,-8'],
  ])}</g>`;
}
const BOULDERS = [
  svg(shadow(50, 80, 38) + rock(50, 74, 0.95)),
  svg(
    shadow(40, 74, 30) +
      rock(40, 66, 0.72) +
      shadow(72, 88, 20) +
      rock(72, 84, 0.45)
  ),
  svg(shadow(54, 82, 34) + rock(58, 74, 0.8) + rock(24, 82, 0.36)),
];

const ROAD_ENDS: Record<string, string> = {
  n: '50 0',
  e: '100 50',
  s: '50 100',
  w: '0 50',
};
function road(links: string): string {
  const ends = [...'nesw']
    .filter(d => links.includes(d))
    .map(d => ROAD_ENDS[d]);
  const path =
    ends.length === 2
      ? `M${ends[0]}Q50 50 ${ends[1]}`
      : `M50 50h.01${ends.map(end => `M50 50L${end}`).join('')}`;
  const line = (color: string, width: number, extra = '') =>
    `<path d="${path}" fill="none" stroke="${color}" stroke-width="${width}" ${extra}/>`;
  return svg(
    line('#2c3238', 50, 'stroke-linecap="round"') +
      line('#565f68', 42, 'stroke-linecap="round"') +
      (ends.length ? line('#f0dcb4', 3, 'stroke-dasharray="9 9"') : '')
  );
}

export function entityArt(kind: string, x = 0, y = 0, links = 'ns'): string {
  if (kind === 'dome') return DOME;
  if (kind === 'pod') return POD;
  if (kind === 'solar') return SOLAR;
  if (kind === 'road') return road(links);
  if (kind === 'boulder') return BOULDERS[variantIndex(x, y, BOULDERS.length)];
  return TREES[variantIndex(x, y, TREES.length)];
}
