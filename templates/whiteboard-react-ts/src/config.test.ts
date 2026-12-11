import { expect, test } from 'vitest';
import * as limits from '../spacetimedb/src/limits.ts';
import {
  ITEM_COLORS,
  PERSON_COLORS,
  REACTIONS,
  STARTERS,
  STICKERS,
  THICKNESSES,
} from './config.ts';
import { STARTERS as SERVER_STARTERS } from '../spacetimedb/src/board/starters.ts';

test('client choices match what the server accepts', () => {
  expect(ITEM_COLORS).toHaveLength(limits.ITEM_COLORS);
  expect(PERSON_COLORS).toHaveLength(limits.PERSON_COLORS);
  expect(REACTIONS).toHaveLength(limits.REACTIONS);
  expect(THICKNESSES.map(t => t.value)).toEqual(limits.THICKNESSES);
  expect(STICKERS).toHaveLength(limits.STICKERS);
  expect(STARTERS).toHaveLength(SERVER_STARTERS.length);
});
