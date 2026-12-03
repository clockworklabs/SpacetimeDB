import assert from 'node:assert/strict';
import fs from 'node:fs';
import { syncBuiltinESMExports } from 'node:module';
import { tmpdir } from 'node:os';
import { join, sep } from 'node:path';
import type { AddressInfo } from 'node:net';
import test from 'node:test';
import { overviewPage } from '../../dashboard/dashboard-overview.js';
import { createDashboardServer } from '../../dashboard/dashboard-server.js';
import { campaignsPage } from '../../dashboard/public/views/campaigns.js';
import { compileCampaignFile } from '../../src/campaigns/campaign-compiler.js';
import { createCampaignState, claimNextAttempt, finishCampaignExecution } from '../../src/campaigns/campaign-scheduler.js';
import { EXAMPLE_CAMPAIGN, writeCampaign } from '../fixtures/dashboard-fixture.js';

test('study paging lists every study but reads only the evidence on the visible page; reads do not block HTTP', async t => {
  const root = fs.mkdtempSync(join(tmpdir(), 'dashboard-paging-'));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const plan = compileCampaignFile(EXAMPLE_CAMPAIGN);
  const { state } = claimNextAttempt(createCampaignState(plan), { admissionId: 'test' });
  const execution = state.attempts[0]!.executions[0]!;
  for (let i = 0; i < 21; i++) {
    const directory = join(root, 'campaigns', `sample-${String(i).padStart(2, '0')}`);
    writeCampaign(directory, plan, state);
    fs.mkdirSync(join(directory, execution.output), { recursive: true });
    fs.writeFileSync(join(directory, execution.output, 'run.json'), '{}');
  }
  writeCampaign(join(root, 'campaigns', 'ready'), plan, createCampaignState(plan));
  writeCampaign(join(root, 'campaigns', 'broken'), plan, createCampaignState(plan));
  fs.writeFileSync(join(root, 'campaigns', 'broken', 'plan.json'), '{}');
  const reads: string[] = [];
  const originalRead = fs.readFileSync;
  t.mock.method(fs, 'readFileSync', (...args: Parameters<typeof fs.readFileSync>) => {
    if (String(args[0]).endsWith('run.json')) reads.push(String(args[0]));
    return originalRead(...args);
  });
  syncBuiltinESMExports();
  t.after(() => { t.mock.restoreAll(); syncBuiltinESMExports(); });
  const options = { controllerActive: () => true };
  const first = overviewPage(root, 1, options);
  assert.equal(first.campaigns.length, 20);
  assert.equal(first.total, 23);
  assert.equal(first.pages, 2);
  const pageOne = first.campaigns.map(item => `campaigns${sep}${item.key}${sep}`);
  assert.ok(reads.length > 0 && reads.every(path => pageOne.some(prefix => path.includes(prefix))),
    'only the visible studies are read');
  const second = overviewPage(root, 2, options);
  assert.equal(second.campaigns.length, 3);
  assert.equal(new Set([...first.campaigns, ...second.campaigns].map(item => item.key)).size, 23);
  assert.equal(second.campaigns.at(-1)!.status, 'unreadable');
  assert.equal(overviewPage(root, 99, options).page, 2);
  const html = campaignsPage({ campaigns: first.campaigns, pagination: first });
  assert.match(html, /Page 1 of 2 · 23 studies/);
  assert.match(html, /href="\/\?page=2">Next/);
  const completed = finishCampaignExecution(state, execution.id, { exitCode: 0, run: { outcome: { kind: 'passed' } } });
  writeCampaign(join(root, 'campaigns', 'sample-00'), plan, completed);
  const invalid = overviewPage(root, 1, options).campaigns.find(item => item.key === 'sample-00');
  assert.ok(invalid && 'best' in invalid);
  assert.equal(invalid.best, null); // A run without valid evidence has no score.
  const outside = second.campaigns.find(item => item.status !== 'unreadable')!;
  fs.writeFileSync(join(root, 'campaigns', outside.key, execution.output, 'run.json'), '{"changed":true}');
  reads.length = 0;
  overviewPage(root, 1, options);
  assert.equal(reads.length, 0); // Unchanged studies are cached, and changed evidence on another page is not read.
  t.mock.restoreAll(); syncBuiltinESMExports();

  const { server } = createDashboardServer({ resultsRoot: root, plansRoot: join(root, 'plans') });
  await new Promise<void>(resolve => server.listen(0, '127.0.0.1', resolve));
  t.after(() => new Promise<void>(resolve => server.close(() => resolve())));
  const origin = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
  // The cold worker is still reading when the main HTTP thread answers health.
  let finished = false;
  const overview = fetch(`${origin}/api/overview`).then(async response => {
    const value = await response.json(); finished = true; return value;
  });
  assert.equal((await fetch(`${origin}/api/health`)).status, 200);
  assert.equal(finished, false);
  assert.equal((await overview).campaigns.length, 20);
  assert.equal((await fetch(`${origin}/api/overview?page=0`)).status, 400);
});

test('a campaign with an unknown mode is listed as unreadable', t => {
  const root = fs.mkdtempSync(join(tmpdir(), 'dashboard-unknown-mode-'));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const plan = compileCampaignFile(EXAMPLE_CAMPAIGN);
  writeCampaign(join(root, 'campaigns', 'unknown-mode'), { ...plan,
    definition: { ...plan.definition, mode: { id: 'other' } } }, createCampaignState(plan));
  const [campaign] = overviewPage(root, 1, { controllerActive: () => true }).campaigns;
  assert.equal(campaign?.status, 'unreadable');
  assert.match(campaign && 'error' in campaign ? campaign.error : '', /selects unknown other/);
  assert.match(campaignsPage({ campaigns: [campaign!] }), /unreadable/i);
});
