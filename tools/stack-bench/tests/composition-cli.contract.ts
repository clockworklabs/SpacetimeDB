import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { diffRecipeFiles, selectRecipeRelease, validatePackFile,
  validateRecipeFile, showRecipeFile } from '../commands/composition-cli.js';
import { hashDirectory } from '../src/evidence/provenance.js';
import { loadTrack } from '../src/composition/tracks.js';
import { compiledEntrypoint } from '../src/package-root.js';

const SOURCE = loadTrack('ecommerce').dir;
const CLI = compiledEntrypoint('commands', 'composition-cli.js');

interface MutableRecipeFile {
  fixture: { path: string; id: string };
  packs: Array<{ id: string; [key: string]: unknown }>;
  [key: string]: unknown;
}

test('pack and recipe validation resolve their full source context without writing', () => {
  const before = hashDirectory(SOURCE);
  const pack = validatePackFile(join(SOURCE, 'composition', 'packs', 'feature-accounts.json'),
    { trackRoot: SOURCE });
  assert.equal(pack.id, 'ecommerce.feature.accounts');
  assert(pack.criteria > 0);
  const recipe = validateRecipeFile(join(SOURCE, 'composition', 'recipes', 'progression-catalog.json'),
    { trackRoot: SOURCE });
  assert(recipe.release.checkCatalog.length > 0);
  assert.deepEqual(hashDirectory(SOURCE), before);
});

test('the command surface runs without Docker or PATH access', () => {
  const recipe = join(SOURCE, 'composition', 'recipes', 'progression-catalog.json');
  const result = spawnSync(process.execPath,
    [CLI, 'recipe', 'validate', recipe, '--track-root', SOURCE, '--json'], {
      encoding: 'utf8', env: { ...process.env, PATH: '' },
    });
  assert.equal(result.status, 0, result.stderr);
  const output = JSON.parse(result.stdout);
  assert.equal(output.id, 'ecommerce.progression-catalog');
  assert(output.checks > 0);
});

test('recipe show gives pack/check selections their own stable scope identity', () => {
  const release = validateRecipeFile(
    join(SOURCE, 'composition', 'recipes', 'progression-catalog.json'), { trackRoot: SOURCE }).release;
  const selected = selectRecipeRelease(release, { packIds: ['ecommerce.feature.accounts'] });
  assert.equal(selected.contentSha256, release.contentSha256);
  assert.equal(selected.selection.recipe.contentSha256, release.contentSha256);
  assert.equal(selected.selection.completeness, 'subset');
  assert.deepEqual(selected.selection.taskPacks, ['ecommerce.feature.accounts']);
  assert.match(selected.selection.sha256, /^[a-f0-9]{64}$/);
  assert(selected.checkCatalog.every(check => check.packId === 'ecommerce.feature.accounts'));
  assert.equal(selectRecipeRelease(release, { packIds: ['ecommerce.feature.accounts'] })
    .selection.sha256, selected.selection.sha256);
  const firstCheck = selected.checkCatalog[0];
  assert.ok(firstCheck);
  const key = firstCheck.stableKey;
  const one = selectRecipeRelease(release, { checkKeys: [key] });
  assert.deepEqual(one.checkCatalog.map(check => check.stableKey), [key]);
  const outside = release.checkCatalog.find(check => check.packId !== 'ecommerce.feature.accounts');
  assert.ok(outside);
  assert.throws(() => selectRecipeRelease(release, {
    packIds: ['ecommerce.feature.accounts'], checkKeys: [outside.stableKey],
  }), /unrequested pack/);
  const full = selectRecipeRelease(release);
  assert.equal(full.selection.completeness, 'full');
  assert(full.checkCatalog.every(check => check.points > 0));
  assert.throws(() => selectRecipeRelease(release, { packIds: ['missing'] }), /no pack/);

  const shown = showRecipeFile(join(SOURCE, 'composition', 'recipes', 'progression-catalog.json'), {
    trackRoot: SOURCE, packIds: ['ecommerce.feature.accounts'],
  });
  assert.notEqual(shown.builderTask.sha256, shown.task.composedSha256);
  assert.match(shown.builderTask.requirementText, /Accounts/);
  assert.doesNotMatch(shown.builderTask.requirementText, /Catalog/);
  assert.match(shown.builderTask.note, /Pack selection defines the requested task/);
});

test('recipe diff separates categories and names exact calibration work invalidated', () => {
  const temporary = mkdtempSync(join(tmpdir(), 'stack-bench-authoring-'));
  const root = join(temporary, 'ecommerce');
  try {
    cpSync(SOURCE, root, { recursive: true });
    const original = join(root, 'composition', 'recipes', 'progression-catalog.json');
    const changed = join(root, 'composition', 'recipes', 'fixture-variant.json');
    const value = JSON.parse(readFileSync(original, 'utf8')) as MutableRecipeFile;
    const fixtures = join(root, 'composition', 'fixtures');
    const fixture = JSON.parse(readFileSync(join(fixtures, 'operations.json'), 'utf8')) as {
      id: string; items: Array<{ price: string }> };
    fixture.id = 'ecommerce.operations-variant';
    fixture.items[0]!.price = '1.00';
    writeFileSync(join(fixtures, 'operations-variant.json'), JSON.stringify(fixture));
    value.fixture = { path: '../fixtures/operations-variant.json', id: fixture.id };
    writeFileSync(changed, `${JSON.stringify(value, null, 2)}\n`);

    const diff = diffRecipeFiles(original, changed, { trackRoot: root });
    assert.deepEqual(diff.categories, {
      meaning: false,
      scoring: false,
      fixtures: true,
      execution: true,
      metadata: true,
    });
    assert.deepEqual(diff.calibrations.map(calibration => calibration.id),
      ['ecommerce.dependency-l3-calibration', 'ecommerce.dependency-l6-calibration']);
    for (const calibration of diff.calibrations) {
      assert.deepEqual(calibration.invalidated, [
        'recipe binding', 'fixture binding',
        'reference repetitions', 'mutation repetitions', 'null repetitions', 'selection binding',
      ]);
    }
  } finally { rmSync(temporary, { recursive: true, force: true }); }
});

test('recipe diff names changed task fragments', () => {
  const temporary = mkdtempSync(join(tmpdir(), 'stack-bench-task-diff-'));
  const root = join(temporary, 'ecommerce');
  try {
    cpSync(SOURCE, root, { recursive: true });
    const original = join(root, 'composition', 'recipes', 'progression-catalog.json');
    const changed = join(root, 'composition', 'recipes', 'renamed-framing.json');
    const value = JSON.parse(readFileSync(original, 'utf8')) as MutableRecipeFile;
    const task = value.task as { framing: { requirements: Array<{ id: string; path: string; until?: string }> } };
    task.framing.requirements[0] = { ...task.framing.requirements[0]!,
      id: 'ecommerce.progression.renamed', until: undefined, path: 'prompts/modular/accounts.md' };
    writeFileSync(changed, `${JSON.stringify(value, null, 2)}\n`);
    const diff = diffRecipeFiles(original, changed, { trackRoot: root });
    assert.deepEqual(diff.taskFragments.requirements.removed, ['ecommerce.progression.fresh']);
    assert.deepEqual(diff.taskFragments.requirements.added, ['ecommerce.progression.renamed']);
    assert.equal(diff.taskFragments.composedTaskChanged, true);
    assert.equal(diff.categories.meaning, true);
  } finally { rmSync(temporary, { recursive: true, force: true }); }
});
