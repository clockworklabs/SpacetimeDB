import { expect, test } from 'vitest';
import * as limits from '../spacetimedb/src/limits.ts';
import {
  ITEM_COLORS,
  PERSON_COLORS,
  REACTIONS,
  THICKNESSES,
} from './config.ts';

test('client choices match what the server accepts', () => {
  expect(ITEM_COLORS).toHaveLength(limits.ITEM_COLORS);
  expect(PERSON_COLORS).toHaveLength(limits.PERSON_COLORS);
  expect(REACTIONS).toHaveLength(limits.REACTIONS);
  expect(THICKNESSES.map(t => t.value)).toEqual(limits.THICKNESSES);
});
