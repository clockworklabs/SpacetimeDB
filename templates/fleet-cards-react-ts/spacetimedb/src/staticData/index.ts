import { cards } from './cards';
import { decks } from './decks';
import { rules } from './rules';
import type { Kind } from './types';

// Load order: a kind can refer to the kinds before it.
export const KINDS: Record<string, Kind> = { cards, decks, rules };
