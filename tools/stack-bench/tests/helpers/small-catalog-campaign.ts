import { cpSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { basename, join } from 'node:path';

import { STACK_BENCH_ROOT } from '../../src/package-root.js';
import { TRACKS_DIR } from '../../src/composition/tracks.js';

// A command-line campaign resolves its calibration from its track. A copy of the
// ecommerce track without calibrations can therefore run a catalog small enough
// for the deterministic agent and the stub stack.
export function writeSmallCatalogCampaign(directory: string): { path: string; remove(): void } {
  const name = `small-catalog-${process.pid}`;
  const root = join(TRACKS_DIR, name);
  const walk = join(STACK_BENCH_ROOT, 'dist', 'tracks', name);
  const remove = (): void => {
    for (const path of [root, walk]) rmSync(path, { recursive: true, force: true });
  };
  // A killed earlier run can leave its copy behind; every other track iterator would see it.
  for (const stale of readdirSync(TRACKS_DIR).filter(entry => entry.startsWith('small-catalog-'))) {
    rmSync(join(TRACKS_DIR, stale), { recursive: true, force: true });
    rmSync(join(STACK_BENCH_ROOT, 'dist', 'tracks', stale), { recursive: true, force: true });
  }
  try {
    mkdirSync(root);
    for (const part of ['track.json', 'composition', 'contracts', 'prompts', 'scenarios']) {
      cpSync(join(TRACKS_DIR, 'ecommerce', part), join(root, part), { recursive: true,
        filter: source => basename(source) !== 'calibrations' });
    }
    cpSync(join(STACK_BENCH_ROOT, 'dist', 'tracks', 'ecommerce'), walk, { recursive: true });
    const edit = (path: string, change: (value: Record<string, unknown>) => void): void => {
      const value = JSON.parse(readFileSync(path, 'utf8')) as Record<string, unknown>;
      change(value);
      writeFileSync(path, JSON.stringify(value));
    };
    edit(join(root, 'track.json'), track => { track.internal = true; });
    edit(join(root, 'composition', 'recipes', 'progression-catalog.json'),
      recipe => { recipe.track = name; });
    const path = join(directory, 'small-catalog.json');
    cpSync(join(STACK_BENCH_ROOT, 'tests', 'fixtures', 'dependency-model-free-campaign.json'), path);
    const node = (id: string, feature: string, check: string) => ({ id, title: id, questline: id,
      dependencies: [], featureRefs: [feature], promptModules: [],
      gradingChecks: [{ id: check, points: 1, role: 'feature' }] });
    edit(path, campaign => {
      campaign.track = name;
      delete campaign.levels;
      campaign.featureCatalog = { schemaVersion: 1, kind: 'feature-catalog', id: 'small-catalog',
        title: 'Small catalog',
        nodes: [
          node('accounts', 'ecommerce.feature.accounts', 'ecommerce.feature.accounts.accounts.1a'),
          node('catalog', 'ecommerce.feature.catalog-items', 'ecommerce.feature.catalog.catalog-values.2a'),
        ],
        questlines: ['accounts', 'catalog'].map(id => ({ id, title: id, nodes: [id] })) };
    });
    return { path, remove };
  } catch (error) {
    remove();
    throw error;
  }
}
