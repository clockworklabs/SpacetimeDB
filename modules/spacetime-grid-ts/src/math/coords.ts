export type Coord = { x: number; y: number };
export type GridKind = 'square' | 'hex';
export type HexOrientation = 'flat' | 'pointy';
export type Connectivity = 4 | 8;

export function coordKey(c: Coord): string {
  return `${c.x},${c.y}`;
}
