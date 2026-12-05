import type { Ctx, Game } from '../schema';

export type Timer = (ctx: Ctx, gameRow: Game, turn: number) => void;
