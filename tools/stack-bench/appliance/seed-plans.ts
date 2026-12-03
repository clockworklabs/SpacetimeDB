import { copyFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';

import type { CampaignDefinition } from '../src/campaigns/campaign-compiler.js';
import { STACK_BENCH_ROOT } from '../src/package-root.js';

const PLANS = join(STACK_BENCH_ROOT, 'appliance', 'plans');
const GUIDANCE_PROFILES = ['neutral', 'neutral-no-sdk', 'neutral-dev', 'neutral-dev-no-sdk'];
// Drafts bind no images, so setup refreshes them.
const DRAFT_PLANS = ['demo.json', 'reference-check.json', 'ecommerce-progression.json'];
const PRESETS = [
  { id: 'ecommerce-progressive-l3', plan: 'reference-check.json', title: 'Ecommerce: levels 1 to 3' },
  { id: 'ecommerce-progressive', plan: 'ecommerce-progression.json', title: 'Ecommerce: every level' },
  { id: 'ecommerce-single-build', plan: 'reference-check.json', title: 'Ecommerce: single build' },
];

const readPlan = (name: string): CampaignDefinition =>
  JSON.parse(readFileSync(join(PLANS, name), 'utf8')) as CampaignDefinition;

/** Installs the starter plans and presets. A plan or preset bound to images is never replaced. */
export function seedPlans(root: string, controllerImage: string, buildImage: string): void {
  for (const name of ['work', 'results/plans', 'results/run-presets', 'secrets', 'controller-home']) {
    mkdirSync(join(root, name), { recursive: true, mode: 0o700 });
  }
  for (const name of DRAFT_PLANS) copyFileSync(join(PLANS, name), join(root, 'results/plans', name));

  const install = (path: string, plan: CampaignDefinition): void => {
    if (existsSync(path)) return;
    const frozen = { ...plan, state: 'frozen',
      runtime: { ...plan.runtime, controllerImage, buildImage } };
    writeFileSync(path, `${JSON.stringify(frozen, null, 2)}\n`, { flag: 'wx', mode: 0o600 });
  };
  const paid = readPlan('paid-l1.json');
  install(join(root, 'results/plans/paid-l1.json'), paid);
  // The leaderboard's own settings and models, which the New batch form starts from.
  install(join(root, 'results/run-presets/stackbench-1-2.json'), readPlan('stackbench-1.2.json'));
  for (const { id, plan, title } of PRESETS) {
    const preset = readPlan(plan);
    install(join(root, 'results/run-presets', `${id}.json`), {
      ...preset,
      id,
      title,
      mode: { id: 'dependency', retainPriorContracts: true, unchangedFailureLimit: 7,
        workSelection: id === 'ecommerce-single-build' ? 'all-at-once' : 'progressive' },
      agents: paid.agents,
      pricing: paid.pricing,
      repair: { ...preset.repair, budget: { total: 0 } },
      parallelism: preset.stacks.length,
      budgets: { attemptTimeoutMinutes: 240, maxCostUsdPerAttempt: 50 },
      conditions: GUIDANCE_PROFILES.map(profile =>
        ({ ...preset.conditions[0]!, id: profile, guidanceProfile: profile })),
    });
  }
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  const [root, controllerImage, buildImage] = process.argv.slice(2);
  if (!root || !controllerImage || !buildImage) {
    throw new Error('usage: node dist/appliance/seed-plans.js <state-root> <controller-image> <build-image>');
  }
  seedPlans(root, controllerImage, buildImage);
}
