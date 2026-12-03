import type { AimTag, Ctx, Effect, ShipRow } from '../schema';

export type AbilityUse = {
  ctx: Ctx;
  gameId: bigint;
  seatIndex: number;
  self?: bigint;
  chosen?: bigint;
  effects: Effect[];
};

type Side = Exclude<AimTag, 'None'>;

type Picked = { ships: bigint[]; motherships: number[] };

export type Action = {
  // The side a target is picked from. No side: the action takes no target.
  side?: Side;
  shipsOnly?: true;
  text(amount: number, target: string | undefined): string;
  // Returns the ships it destroyed.
  run(use: AbilityUse, amount: number, picked: Picked): ShipRow[];
  // null: the computer keeps the card. No target: a mothership.
  botTarget?(use: AbilityUse, amount: number): { target?: bigint } | null;
};

export type Target = {
  // No side: the action's side.
  side?: Side;
  text?: string;
  chosen?: true;
  self?: true;
  shipsOnly?: true;
  pick(use: AbilityUse, side: Side): Picked;
};
