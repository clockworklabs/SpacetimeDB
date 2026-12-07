import { cards } from './cards';
import { decks } from './decks';
import { rules } from './rules';
import type { Kind } from './types';

// Ordered by foreign-key dependency: decks reference cards, rules reference decks.
export const KINDS: Record<string, Kind> = { cards, decks, rules };
