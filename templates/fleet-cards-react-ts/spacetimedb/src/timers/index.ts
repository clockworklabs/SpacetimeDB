import type { TimerKindTag } from '../schema';
import { botJoin } from './botJoin';
import { botTurn } from './botTurn';
import { cleanup } from './cleanup';
import { turnTimeout } from './turnTimeout';
import type { Timer } from './types';

export const TIMERS: Record<TimerKindTag, Timer> = {
  BotJoin: botJoin,
  BotTurn: botTurn,
  TurnTimeout: turnTimeout,
  Cleanup: cleanup,
};
