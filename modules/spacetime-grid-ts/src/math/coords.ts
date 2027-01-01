export type Coord = { x: number; y: number };
export const GridKind = {
  Square: { tag: 'Square' },
  Hex: { tag: 'Hex' },
} as const;
export type GridKind = (typeof GridKind)[keyof typeof GridKind];
export type Connectivity = 4 | 8;

export function coordKey(c: Coord): string {
  return `${c.x},${c.y}`;
}
