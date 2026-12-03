import type { Ctx } from '../schema';

export type Kind = {
  clear(ctx: Ctx): void;
  load(ctx: Ctx, key: string, value: unknown): void;
  // Runs after every kind has loaded.
  check?(ctx: Ctx): void;
};
