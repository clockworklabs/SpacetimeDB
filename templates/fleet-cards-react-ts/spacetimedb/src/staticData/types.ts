import type { Ctx } from '../schema';

export type Kind = {
  clear(ctx: Ctx): void;
  load(ctx: Ctx, value: unknown): void;
  check?(ctx: Ctx): void;
};
