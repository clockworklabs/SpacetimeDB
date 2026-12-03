import type { Ctx, Effect, ShipRow } from '../schema';

export type Use = {
  ctx: Ctx;
  gameId: bigint;
  seatIndex: number;
  self?: bigint;
  chosen?: bigint;
  effects: Effect[];
};

export type Side = 'Enemy' | 'Friendly';

export type Picked = { ships: bigint[]; motherships: number[] };

export type Action = {
  // The side a target is picked from. No side: the action takes no target.
  side?: Side;
  shipsOnly?: true;
  sentence(amount: number, whom: string | undefined): string;
  // Returns the ships it destroyed.
  run(use: Use, amount: number, picked: Picked): ShipRow[];
  // null: the computer keeps the card. No target: a mothership.
  botTarget?(use: Use, amount: number): { target?: bigint } | null;
};

export type Target = {
  whom?: string;
  chosen?: true;
  self?: true;
  // Picks only ships.
  ships?: true;
  // Hits every ship on a side.
  sweep?: true;
  pick(use: Use, side: Side): Picked;
};
