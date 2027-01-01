import { t, type SumBuilder } from 'spacetimedb/server';

type GridKindBuilder = SumBuilder<
  Record<'Square' | 'Hex', ReturnType<typeof t.unit>>
>;
export const gridKind: GridKindBuilder = t.enum('GridKind', {
  Square: t.unit(),
  Hex: t.unit(),
});

type GridModeBuilder = SumBuilder<
  Record<'Owner' | 'Collaborative', ReturnType<typeof t.unit>>
>;
export const gridMode: GridModeBuilder = t.enum('GridMode', {
  Owner: t.unit(),
  Collaborative: t.unit(),
});
export const GridMode = {
  Owner: { tag: 'Owner' as const },
  Collaborative: { tag: 'Collaborative' as const },
};

export const gridRow = {
  id: t.u64().primaryKey().autoInc(),
  /** An identity, a user ID, or any ID the host chooses. */
  owner: t.string().index(),
  name: t.string(),
  kind: gridKind,
  width: t.i32(),
  height: t.i32(),
  defaultCost: t.i32(),
  connectivity: t.i32(), // square only: 4 | 8. Hex is always 6.
  mode: gridMode,
  createdAt: t.timestamp(),
  updatedAt: t.timestamp(),
};

// Only cells that differ from the default have a row. cost <= 0 blocks.
export const cellStateRow = {
  id: t.u64().primaryKey().autoInc(),
  gridId: t.u64().index(),
  x: t.i32(),
  y: t.i32(),
  cost: t.i32(),
  terrain: t.option(t.string()),
};

export const gridEntityRow = {
  id: t.u64().primaryKey().autoInc(),
  gridId: t.u64().index(),
  owner: t.string().index(),
  x: t.i32(),
  y: t.i32(),
  kind: t.string(), // user-defined: 'player', 'npc', 'item', ...
  blocksMovement: t.bool(),
  label: t.option(t.string()),
  createdAt: t.timestamp(),
  updatedAt: t.timestamp(),
};

export const pathCell = t.object('PathCell', { x: t.i32(), y: t.i32() });

export const pathResult = t.object('PathResult', {
  found: t.bool(),
  limitReached: t.bool(),
  cells: t.array(pathCell),
  cost: t.i32(),
  expanded: t.i32(),
});

export const reachableCell = t.object('ReachableCell', {
  x: t.i32(),
  y: t.i32(),
  cost: t.i32(),
});
