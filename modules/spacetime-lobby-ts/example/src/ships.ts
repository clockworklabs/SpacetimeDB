import type { ShipClass } from './model';

type Fill = 'hull' | 'trim' | 'dark' | 'glass' | 'flame';

// Port-side polygons, nose up in a 100x112 box. The starboard side is mirrored.
const parts: Record<ShipClass, Array<[Fill, string]>> = {
  Interceptor: [
    ['flame', '37,90 44,90 40.5,110'],
    ['dark', '36,72 45,72 45,92 35,92'],
    ['trim', '44,46 12,80 8,96 16,92 42,76'],
    ['dark', '42,58 22,81 41,71'],
    ['dark', '45,34 30,50 43,50'],
    ['hull', '50,2 44,38 40,70 43,86 50,88'],
    ['trim', '50,2 46.5,24 50,28'],
    ['dark', '50,62 45,66 46,82 50,82'],
    ['glass', '50,32 46.5,42 47,54 50,58'],
  ],
  Bulwark: [
    ['flame', '22,90 35,90 28.5,108'],
    ['dark', '21,80 36,80 36,92 21,92'],
    ['dark', '15,22 21,22 21,52 15,52'],
    ['trim', '40,28 12,40 5,68 14,86 38,84'],
    ['hull', '36,38 18,46 13,66 20,76 35,72'],
    ['dark', '33,46 22,51 19,64 32,64'],
    ['hull', '50,8 38,16 33,48 36,90 50,94'],
    ['trim', '50,8 38,16 37,24 50,18'],
    ['dark', '50,64 41,66 42,84 50,86'],
    ['glass', '50,28 42,33 42,44 50,50'],
  ],
  Phantom: [
    ['flame', '34,72 44,76 38,94'],
    ['dark', '50,16 32,34 2,82 22,74 28,90 40,76 50,84'],
    ['trim', '50,16 32,34 2,82 12,64 34,42 50,30'],
    ['hull', '50,8 43,30 38,64 50,78'],
    ['trim', '36,52 20,70 27,68 35,62'],
    ['dark', '50,60 44,62 45,70 50,74'],
    ['glass', '50,24 45.5,36 47,48 50,52'],
  ],
  Artillery: [
    ['flame', '33,90 44,90 38.5,109'],
    ['dark', '32,82 45,82 45,92 32,92'],
    ['dark', '17,38 22,34 27,38 27,60 17,60'],
    ['trim', '34,48 15,56 9,82 20,92 35,86'],
    ['dark', '31,58 20,63 17,78 30,78'],
    ['dark', '50,0 46,0 46,48 50,48'],
    ['trim', '50,4 43.5,4 43.5,12 50,12'],
    ['hull', '50,34 38,42 31,68 36,88 50,92'],
    ['dark', '50,30 43,30 42,46 50,46'],
    ['glass', '50,54 44,59 44,69 50,74'],
  ],
};

export function shipSvg(ship: ShipClass): string {
  const side = parts[ship]
    .map(([fill, points]) => `<polygon class="${fill}" points="${points}"/>`)
    .join('');
  return `<svg class="ship" viewBox="0 0 100 112" aria-hidden="true">${side}<g class="starboard" transform="matrix(-1 0 0 1 100 0)">${side}</g></svg>`;
}
