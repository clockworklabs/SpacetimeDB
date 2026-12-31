import assert from 'node:assert/strict';
import { join } from 'node:path';
import test from 'node:test';

import { checkCompositions } from '../commands/check-composition.js';
import { compileRecipeSelectionFile } from '../src/composition/composition-compiler.js';
import { STACK_BENCH_ROOT } from '../src/package-root.js';

const ecommerce = join(STACK_BENCH_ROOT, 'tracks', 'ecommerce');

test('the current ecommerce composition and level aliases are valid', () => {
  const [report] = checkCompositions({ trackName: 'ecommerce' });
  assert.equal(report?.track, 'ecommerce');
  assert(report && report.packs > 0 && report.recipes > 0 && report.checks > 0);

  const selection = compileRecipeSelectionFile(join(ecommerce, 'composition', 'dependency.json'), {
    trackRoot: ecommerce,
  });
  assert.deepEqual(selection.entries.map(entry => [entry.alias, entry.recipe.id]),
    [1, 2, 3, 4, 5, 6].map(level => [`L${level}`, 'ecommerce.progression-catalog']));
});
