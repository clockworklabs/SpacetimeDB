/* global document */

const COLORS = {
  hull: '#c9d2dc',
  dark: '#3b4854',
  glass: '#2f7ea3',
};

// Left-side polygons, facing the viewer in a 100x100 box. The right side is mirrored.
const PARTS = {
  marine: [
    ['dark', '50,68 35,66 32,96 46,96 50,82'],
    ['dark', '20,54 31,54 32,76 22,76'],
    ['team', '50,38 31,42 33,64 50,74'],
    ['hull', '50,48 39,48 40,60 50,64'],
    ['hull', '36,34 18,40 16,56 32,58'],
    ['team', '34,37 21,42 20,47 33,45'],
    ['hull', '50,4 37,9 33,28 40,40 50,42'],
    ['glass', '50,18 37,18 39,30 50,33'],
  ],
  titan: [
    ['dark', '46,64 27,64 24,84 42,84'],
    ['hull', '42,82 22,82 16,96 44,96'],
    ['dark', '4,44 20,46 20,76 6,76'],
    ['hull', '4,72 22,72 20,84 6,84'],
    ['hull', '50,22 28,24 22,50 32,68 50,72'],
    ['team', '50,38 34,36 31,52 50,62'],
    ['team', '30,14 6,20 1,44 23,50'],
    ['dark', '24,24 11,27 8,38 22,40'],
    ['dark', '50,6 40,10 38,26 50,30'],
    ['glass', '50,14 42,15 42,21 50,22'],
  ],
  drone: [
    ['dark', '46,40 24,22 18,30 44,56'],
    ['dark', '46,60 24,78 18,70 44,44'],
    ['team', '20,6 32,10 37,22 32,34 20,38 8,34 3,22 8,10'],
    ['dark', '20,13 27,16 30,22 27,28 20,31 13,28 10,22 13,16'],
    ['team', '20,62 32,66 37,78 32,90 20,94 8,90 3,78 8,66'],
    ['dark', '20,69 27,72 30,78 27,84 20,87 13,84 10,78 13,72'],
    ['hull', '50,24 38,34 35,60 42,72 50,78'],
    ['glass', '50,38 42,42 42,54 50,58'],
  ],
};

export function unitSvg(typeId, team) {
  const side = PARTS[typeId]
    .map(
      ([fill, points]) =>
        `<polygon fill="${COLORS[fill] ?? team}" points="${points}"/>`
    )
    .join('');
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100" width="100" height="100" aria-hidden="true">${side}<g transform="matrix(-1 0 0 1 100 0)" style="filter:brightness(.72)">${side}</g></svg>`;
}

const images = new Map();
export function unitImage(typeId, team, onLoad) {
  const key = `${typeId}:${team}`;
  let image = images.get(key);
  if (!image) {
    image = document.createElement('img');
    image.onload = onLoad;
    image.src = `data:image/svg+xml,${encodeURIComponent(unitSvg(typeId, team))}`;
    images.set(key, image);
  }
  return image;
}
