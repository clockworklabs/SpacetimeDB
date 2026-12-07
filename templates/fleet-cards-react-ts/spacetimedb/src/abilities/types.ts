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
  // Omit when the action takes no target (e.g. Draw).
  side?: Side;
  shipsOnly?: true;
  text(amount: number, target: string | undefined): string;
  run(use: AbilityUse, amount: number, picked: Picked): ShipRow[];
  // Return null to hold the card, or { target: undefined } to target a mothership.
  botTarget?(use: AbilityUse, amount: number): { target?: bigint } | null;
};

export type Target = {
  side?: Side;
  text?: string;
  chosen?: true;
  self?: true;
  shipsOnly?: true;
  pick(use: AbilityUse, side: Side): Picked;
};
