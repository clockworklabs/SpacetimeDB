import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { compileCampaignFile, validateCompiledCampaignPlan }
  from '../src/campaigns/campaign-compiler.js';
import { createCampaignState } from '../src/campaigns/campaign-scheduler.js';
import { STACK_BENCH_ROOT } from '../src/package-root.js';
import { loadTrack } from '../src/composition/tracks.js';
import { resolveFeatureCatalog } from '../src/progression/feature-catalog-selection.js';
import { compileFeatureCatalogInput } from '../src/progression/progression-definition.js';

test('feature catalogs resolve from a track-relative definition', () => {
  const catalog = resolveFeatureCatalog('progression/ecommerce.json', loadTrack('ecommerce'));
  assert.equal(catalog.definition.id, 'ecommerce.questlines');
  assert(catalog.definition.nodes.length > 0);
  assert.match(catalog.identity.contentSha256, /^[a-f0-9]{64}$/);
  assert.throws(() => resolveFeatureCatalog('../outside.json', loadTrack('ecommerce')),
    /escapes the track/);
});

test('feature catalog identity excludes its display title only', () => {
  const catalog = resolveFeatureCatalog('progression/ecommerce.json', loadTrack('ecommerce'));
  const governance = compileFeatureCatalogInput({
    ...catalog.definition,
    title: `${catalog.definition.title} renamed`,
  });
  assert.equal(governance.identity.contentSha256, catalog.identity.contentSha256);

  const nodeTitle = structuredClone(catalog.definition);
  nodeTitle.nodes[0]!.title += ' renamed';
  assert.notEqual(compileFeatureCatalogInput(nodeTitle).identity.contentSha256,
    catalog.identity.contentSha256);

  const questlineTitle = structuredClone(catalog.definition);
  questlineTitle.questlines[0]!.title += ' renamed';
  assert.notEqual(compileFeatureCatalogInput(questlineTitle).identity.contentSha256,
    catalog.identity.contentSha256);

  const behavior = structuredClone(catalog.definition);
  behavior.nodes[0]!.gradingChecks[0]!.points += 1;
  assert.notEqual(compileFeatureCatalogInput(behavior).identity.contentSha256,
    catalog.identity.contentSha256);
});

function compile(value: unknown) {
  const directory = mkdtempSync(join(tmpdir(), 'stack-bench-catalog-'));
  const path = join(directory, 'campaign.json');
  writeFileSync(path, JSON.stringify(value));
  try { return compileCampaignFile(path); }
  finally { rmSync(directory, { recursive: true, force: true }); }
}

function referenceManifest(levels: number[]): Record<string, unknown> {
  const value = JSON.parse(readFileSync(join(STACK_BENCH_ROOT, 'appliance', 'plans',
    'reference-check.json'), 'utf8')) as Record<string, unknown>;
  const selection = value.selection as { levels: Array<{ level: number }> };
  return { ...value, levels,
    stacks: (value.stacks as Array<{ id: string }>).filter(stack => stack.id === 'postgres'),
    selection: { levels: selection.levels.filter(entry => levels.includes(entry.level)) } };
}

test('a campaign starts at any depth its calibration covers', () => {
  for (const levels of [[1], [1, 2], [1, 2, 3]]) {
    const plan = compile(referenceManifest(levels));
    assert(plan.bindings.every(binding => binding.calibration?.id === 'ecommerce.dependency-l3-calibration'));
    assert.deepEqual(plan.featureCatalog?.definition.nodes.map(node => node.level)
      .filter(level => !levels.includes(level)), []);
    assert.equal(createCampaignState(plan).campaignSha256, plan.contentSha256);
  }
});

test('a calibration refuses a feature catalog it does not qualify', () => {
  const plan = compile(referenceManifest([1, 2, 3]));
  const catalog = plan.featureCatalog!.definition;
  const changed = (level: number) => {
    const definition = structuredClone(catalog);
    definition.nodes.find(node => node.level === level)!.title += ' changed';
    return definition;
  };
  for (const [levels, featureCatalog] of [
    [[1], changed(1)], [[1, 2], changed(2)], [[1, 2, 3], changed(3)],
    [[1], { ...catalog, id: 'other.catalog' }],
  ] as const) {
    assert.throws(() => compile({ ...referenceManifest([...levels]), featureCatalog }),
      /calibration qualifies ecommerce\.questlines/);
  }
  // A stored plan is checked against the catalog it stores.
  assert.throws(() => validateCompiledCampaignPlan({ ...plan,
    featureCatalog: { ...plan.featureCatalog!, definition: changed(3) } }),
  /feature catalog identity does not match/);
  assert.throws(() => validateCompiledCampaignPlan({ ...plan,
    featureCatalog: compileFeatureCatalogInput(changed(3)) }),
  /calibration qualifies ecommerce\.questlines|dependency policy/);
});
