import assert from 'node:assert/strict';
import test from 'node:test';
import { excludedLabel, spend } from '../../dashboard/public/format.js';
import type { CampaignSheet, SheetAttempt } from '../../dashboard/dashboard-campaign-sheet.js';
import type { CampaignProgression } from '../../dashboard/dashboard-progression.js';
import { campaignPage, replayTimeline, selectedProgression } from '../../dashboard/public/views/campaign.js';
import { attemptPage } from '../../dashboard/public/views/attempt.js';
import { topbar } from '../../dashboard/public/views/plans.js';
import { campaignsPage } from '../../dashboard/public/views/campaigns.js';

test('report links appear only for files present in the campaign', () => {
  const input = { page: 'campaign' as const, key: 'example', canStart: false, resumable: false, error: '' };
  assert.doesNotMatch(topbar(input), />report<|>export manifest</);
  const reportFiles = ['report/report.html'];
  assert.match(topbar({ ...input, reportFiles }), />report</);
  assert.doesNotMatch(topbar({ ...input, reportFiles }), />export manifest</);
  assert.match(topbar({ ...input, reportFiles: [...reportFiles, 'report/export-manifest.json'] }), />export manifest</);
});

test('invalid completion is not displayed as a low application score', () => {
  const attempt = { status: 'invalid', excluded: 'unmeasured checks',
    completion: { passed: 9, selected: 109, failed: 0, blocked: 0, unmeasured: 100, rate: 9 / 109 } };
  assert.equal(excludedLabel(attempt), 'Incomplete');
  assert.equal(excludedLabel({ ...attempt, status: 'running' }), null);
  assert.equal(excludedLabel({ ...attempt, status: 'completed' }), 'Excluded');
  assert.equal(excludedLabel({ ...attempt, status: 'completed', excluded: null }), null);
});

const SPEND = { status: 'exact' as const, costUsd: 2 };

function sheetAttempt(fields: Partial<SheetAttempt> & Pick<SheetAttempt, 'id'>): SheetAttempt {
  return { repetition: 1, status: 'completed', phase: 'done', stalling: false, excluded: null,
    logUpdatedAt: null, score: null, unaided: null, repairs: { used: 0, budget: 0 },
    timeSec: null, executionStartedAt: '2026-12-01T00:00:00.000Z', executionCompletedAt: null,
    spendPending: false, spend: SPEND, climb: [], row: 0,
    board: null, levels: null, questlines: null, ...fields };
}

function exampleSheet(stacks: CampaignSheet['stacks'], rows: CampaignSheet['rows']): CampaignSheet {
  return {
    key: 'example', id: 'example', title: 'Example', status: 'running', mode: 'dependency',
    levels: [1], repetitions: 2, provisional: true, mixedScope: false, executions: 1,
    resumable: false, createdAt: '', updatedAt: '', spend: SPEND, rows,
    facts: { mode: 'dependency', workSelection: 'progressive', repairSelection: 'feature',
      repairLimits: { perFeature: 5 }, productionQuality: false, recipes: [], timeLimitMinutes: 240, spendLimitUsd: 50,
      controllerImage: null, buildImage: null, planSha256: 'example', grading: 'pending' },
    stacks,
  };
}

const ROWS: CampaignSheet['rows'] = [
  { model: 'claude-opus-5-5', agent: 'claude-code', effort: 'high', guidance: null },
  { model: 'gpt-6.2-sol', agent: 'codex', effort: 'medium', guidance: null },
];

const cells = (page: string): string[] => [...page.split('<table class="board">')[1]!.split('</table>')[0]!
  .matchAll(/<td class="([^"]*)">([^<]*)<\/td>/g)].map(match => `${match[2]}|${match[1]}`);

// The site's rules: excluded and unfinished runs stay out of a cell, a cell with
// no valid run is a dash, cost is blank when a run's cost is unknown, and the
// best value is marked only when two or more models have one.
test('the study leaderboard follows the published leaderboard rules', () => {
  const board = (passed: number, costUsd: number | null = 2) => ({ features: { passed, total: 20 }, costUsd });
  const sheet = exampleSheet([
    { stack: 'spacetime', attempts: [
      sheetAttempt({ id: 'a1', board: board(10, 1) }),
      sheetAttempt({ id: 'a2', repetition: 2, board: board(20, 3) }),
      sheetAttempt({ id: 'b1', row: 1, board: board(16) }),
      sheetAttempt({ id: 'b2', row: 1, repetition: 2, status: 'invalid', excluded: 'harness_failure',
        spend: { status: 'exact', costUsd: 50 } }),
    ] },
    { stack: 'postgres', attempts: [
      sheetAttempt({ id: 'a3', board: board(5, null) }),
      sheetAttempt({ id: 'a4', repetition: 2, status: 'running', phase: 'Building catalog search' }),
      sheetAttempt({ id: 'b3', row: 1, status: 'pending', executionStartedAt: null }),
    ] },
  ], ROWS);
  const page = campaignPage({ sheet, progression: null, view: 'grid', step: 0 });
  // Opus: Spacetime 30/40 = 75%, Postgres 5/20 = 25% (still running), average by runs 58.3%,
  // cost blank because Postgres has an unknown cost. Sol: Spacetime 80%, Postgres no valid run.
  assert.deepEqual(cells(page), [
    '58.3%|num strong', '—|num divide', '75.0%|num', '25.0%|num live',
    '80.0%|num strong best', '$2.00|num divide', '80.0%|num best', '—|num live',
  ]);
  assert.match(page, /Claude Opus 5\.5<\/b><span>Claude Code, high/);
  assert.match(page, /Excluded: harness failure/);
  assert.match(page, /Building catalog search/);
  assert.match(page, /Provisional/);
  const single = exampleSheet([sheet.stacks[0]!], [ROWS[0]!]);
  single.stacks[0]!.attempts = single.stacks[0]!.attempts.filter(attempt => attempt.row === 0);
  const one = campaignPage({ sheet: single, progression: null, view: 'grid', step: 0 });
  assert.doesNotMatch(one, />Average</);
  assert.deepEqual(cells(one), ['$2.00|num divide', '75.0%|num strong']);
  assert.doesNotMatch(one, /aria-label="Model"/, 'one model needs no picker');
  assert.match(page, /aria-label="Model"/);
  assert.match(page, /Runs each<\/span><b>2</);
  const mixed = campaignPage({ sheet: { ...sheet, repetitions: null }, progression: null, view: 'grid', step: 0 });
  assert.match(mixed, /Runs each<\/span><b>Mixed</, 'stacks that set different run counts');
});

test('the model picker selects that model\'s runs, and same-model rows say how they differ', () => {
  const group = (score: number) => [{ id: 'catalog', title: 'Catalog', score, nodes: [] }];
  const rows = [ROWS[0]!, { ...ROWS[0]!, effort: 'max' }];
  const sheet = exampleSheet([{ stack: 'spacetime', attempts: [
    sheetAttempt({ id: 'a1', questlines: group(40) }),
    sheetAttempt({ id: 'b1', row: 1, questlines: group(70) }),
  ] }], rows);
  const first = campaignPage({ sheet, progression: null, view: 'grid', step: 0 });
  const second = campaignPage({ sheet, progression: null, view: 'grid', step: 0, model: 1 });
  assert.match(first, />40%</);
  assert.match(second, />70%</);
  assert.doesNotMatch(second, />40%</);
  assert.match(second, /Claude Opus 5\.5 \(Claude Code, max\) on Spacetime/);
  assert.match(second, /aria-current="page" href="\?model=1">Claude Opus 5\.5 \(Claude Code, max\)</);
});

test('repair columns appear only when the study used or planned repairs', () => {
  const plain = exampleSheet([{ stack: 'spacetime', attempts: [sheetAttempt({ id: 'a1' })] }], [ROWS[0]!]);
  assert.doesNotMatch(campaignPage({ sheet: plain, progression: null, view: 'grid', step: 0 }), />First build</);
  const repaired = exampleSheet([{ stack: 'spacetime', attempts: [
    sheetAttempt({ id: 'a1', repairs: { used: 1, budget: 5 } })] }], [ROWS[0]!]);
  const page = campaignPage({ sheet: repaired, progression: null, view: 'grid', step: 0 });
  assert.match(page, />First build</);
  assert.match(page, /<th class="num">Repairs<\/th>/);
});

test('run pages keep evidence tabs and controls', () => {
  const attempt = sheetAttempt({ id: 'selected', repetition: 2, status: 'running', phase: 'building',
    repairs: { used: 2, budget: 10 }, executionStartedAt: null, spendPending: true,
    spend: { status: 'unknown', costUsd: null } });
  const sheet = exampleSheet([{ stack: 'spacetime', attempts: [attempt] }], [ROWS[0]!]);
  for (const tab of ['features', 'screenshots', 'files', 'log'] as const) {
    const detail = attemptPage({ sheet, attemptId: attempt.id, tab, checks: null, evidence: null, log: '' });
    assert.match(detail, /Earlier fixes and feedback are retained/);
    assert.match(detail, /No (check results|screenshots|files|log output)/);
    assert.match(detail, /aria-current="page"/);
    assert.match(detail, /popovertarget="help-first-build"/);
  }
  attempt.checkCategories = {
    production: { selected: 2, passed: 1, failed: 1, blocked: 0, unmeasured: 0, rate: 0.5 },
    feature: { selected: 0, passed: 0, failed: 0, blocked: 0, unmeasured: 0, rate: null },
    interface: { selected: 0, passed: 0, failed: 0, blocked: 0, unmeasured: 0, rate: null },
    unknown: { selected: 0, passed: 0, failed: 0, blocked: 0, unmeasured: 0, rate: null },
  };
  const categorized = attemptPage({ sheet, attemptId: attempt.id, tab: 'features', evidence: null, log: '',
    checks: { attemptId: attempt.id, stack: 'spacetime', grades: [], checks: [{ id: 'p', key: 'p', description: 'Durable', feature: 'Orders', node: null, points: 1,
      category: 'production', outcome: 'pass', regressed: false, history: ['fail', 'not-run', 'pass'],
      observations: [
        { status: 'FAIL', summary: '<script>Two orders for one cart</script>', expected: '1 order', actual: '2 orders', context: 'Stopped at <callAction>.' },
        { status: 'INCONCLUSIVE', summary: 'Reader timed out', expected: null, actual: null },
        { status: 'PASS', summary: null, expected: null, actual: null },
      ] }] } });
  assert.match(categorized, /<td>Production<\/td>/);
  const grouped = (key: string): string => attemptPage({ sheet, attemptId: attempt.id, tab: 'features', evidence: null, log: '',
    checks: { attemptId: attempt.id, stack: 'spacetime', grades: [], checks: [{ id: 'p', key, description: 'Check', feature: 'Orders',
      node: null, points: 1, category: 'production', outcome: 'pass', regressed: false, history: [], observations: [] }] } });
  assert.match(grouped('ecommerce.spec.live-state.fulfilment-queue.1a'), /<td>Live updates<\/td>/);
  assert.match(grouped('ecommerce.l3.deferred-integrity.exactly-once.311a'), /<td>Restarts<\/td>/);
  assert.match(grouped('ecommerce.spec.transactional-integrity.server-price.104a'), /<td>Security<\/td>/);
  assert.match(categorized, /1 \/ 2/);
  assert.match(categorized, /Expected<\/div><pre>1 order/);
  assert.match(categorized, /Observed<\/div><pre>2 orders/);
  assert.match(categorized, /Grade 2 · INCONCLUSIVE/);
  assert.match(categorized, /Grade 3 · PASS/);
  assert.match(categorized, /No observation details were recorded/);
  assert.match(categorized, /&lt;script&gt;Two orders/);
  assert.match(categorized, /Stopped at &lt;callAction&gt;/);
  assert.doesNotMatch(categorized, /<script|check-evidence[^>]* open/i);
  const missing = attemptPage({ sheet, attemptId: attempt.id, tab: 'features', evidence: null, log: '',
    checks: { attemptId: attempt.id, stack: 'spacetime', checks: [],
      grades: [{ id: 'grading', level: null, round: 0, score: null, error: 'grade bundle is missing' }] } });
  assert.match(missing, /grade bundle is missing/);
  delete attempt.checkCategories;
  const grantInput = { sheet, attemptId: attempt.id, tab: 'features' as const,
    checks: null, evidence: null, log: '', canControl: true };
  const request = { campaignSha256: 'a'.repeat(64), attemptId: attempt.id,
    executionId: 'execution-1', grantId: 'extension-1', minutes: 120, requestedAt: '2026-09-07T00:00:00.000Z' };
  const budget = { originalMinutes: 240, effectiveMinutes: 240, consumedMs: 0, liveGrantSupported: true,
    extensionCount: 0, grants: [{ request, disposition: 'pending' as const }] };
  const pending = attemptPage({ ...grantInput, timeBudget: budget });
  assert.match(pending, /disabled>Awaiting controller/);
  assert.match(pending, /limit has not changed yet/);
  const accepted = attemptPage({ ...grantInput, timeBudget: { ...budget,
    effectiveMinutes: 360, extensionCount: 1,
    grants: [{ request, disposition: 'accepted', effectiveMinutes: 360 }] } });
  assert.match(accepted, /Time added. Limit: 6h 0m/);
  assert.doesNotMatch(attemptPage({ ...grantInput, canControl: false }), /data-run="grant-time"/);
  attempt.status = 'invalid';
  assert.doesNotMatch(attemptPage(grantInput), /data-run="grant-time"/);
  assert.match(attemptPage({ ...grantInput, timeBudget: { ...budget, grants: [],
    continuation: { eligible: true } } }), /Add time and resume/);
  assert.match(attemptPage({ ...grantInput, timeBudget: { ...budget, grants: [],
    continuation: { eligible: false, reason: 'Coding session was interrupted.' } } }),
  /Cannot resume: Coding session was interrupted/);
  const transcriptHtml = attemptPage({ ...grantInput, tab: 'transcript', transcript: {
    sessions: [{ id: 'one', label: 'Session 1' }], session: 'one', before: 100, skipped: 0,
    messages: [{ id: 'm1', role: 'assistant', text: '<script>alert(1)</script>', tool: false },
      { id: 'm2', role: 'Bash', text: 'echo hello', tool: true }],
  } });
  assert.match(transcriptHtml, /&lt;script&gt;/);
  assert.doesNotMatch(transcriptHtml, /<script|<details[^>]*open/i);
  assert.match(transcriptHtml, /data-transcript-before="100"/);
  attempt.status = 'running';
  const progression: CampaignProgression = {
    key: sheet.key, depths: [1], questlines: [{ id: 'catalog', title: 'Catalog', nodes: ['item'] }],
    nodes: [{ id: 'item', title: 'Item', questline: 'catalog', depth: 1, dependencies: [] }],
    stacks: [],
  };
  // The third run has not started, so the second is each stack's selected run.
  sheet.stacks = ['spacetime', 'postgres', 'mongodb', 'custom-sql', 'custom-kv'].map(stack => ({
    stack, attempts: [1, 2, 3].map(repetition => sheetAttempt({
      id: `${stack}-${repetition}`, repetition, status: 'running',
      executionStartedAt: repetition === 3 ? null : '2026-12-01T00:00:00.000Z' })),
  }));
  progression.stacks = sheet.stacks.flatMap(stack => [1, 2, 3].map(repetition => ({
    stack: stack.stack, attemptId: `${stack.stack}-${repetition}`, updatedAt: '',
    steps: [{ sequence: 1, action: repetition === 2 ? 'build' as const : 'repair' as const,
      targets: ['item'], statuses: [repetition === 2 ? 'passed' : 'failed'],
      score: repetition === 2 ? 100 : 99, repairs: repetition === 2 ? 0 : 77 }],
  })));
  const detailSheet = { ...sheet, stacks: [{ ...sheet.stacks[0]!,
    attempts: [{ ...attempt, id: 'spacetime-1' }] }] };
  const detail = attemptPage({ sheet: detailSheet, progression, attemptId: 'spacetime-1',
    tab: 'features', view: 'graph', checks: null, evidence: null, log: '' });
  assert.equal((detail.match(/class="d f"/g) ?? []).length, 1);
  assert.doesNotMatch(detail, /class="d p"/);
  assert.match(detail, /Feature dependency graph/);
  const selectedTracks = selectedProgression(progression, sheet, 0);
  const gridPage = campaignPage({ sheet, progression, view: 'grid', step: 0 });
  const comparison = gridPage.split('<table class="sheet">')[1]!.split('</table>')[0]!;
  assert.equal((comparison.split('</thead>')[0]!.match(/scope="col"/g) ?? []).length, 6);
  assert.match(comparison, /custom-sql/);
  assert.match(comparison, /custom-kv/);
  assert.equal(selectedTracks.stacks.length, 5);
  assert.ok(selectedTracks.stacks.every(track => track.attemptId.endsWith('-2')));
  assert.equal(replayTimeline(selectedTracks).length, 5);
  for (const view of ['graph', 'replay'] as const) {
    const html = campaignPage({ sheet, progression, view, step: 99 });
    assert.doesNotMatch(html, /class="d f"|99%|>77</);
    assert.equal((html.match(/class="d p"/g) ?? []).length, 5);
    if (view === 'replay') assert.match(html, /5 \/ 5/);
  }

});

test('pending cost has an accessible activity dot without changing the amount', () => {
  const unknown = { status: 'unknown' as const, costUsd: null };
  assert.equal(spend(unknown), 'Unknown');
  assert.match(spend(unknown, true), /Unknown.*aria-label="Cost still updating"/);
  assert.doesNotMatch(spend(unknown, true), /so far|partial/);
});

test('the studies list shows each study with its models, stacks, best score, cost and status', () => {
  const html = campaignsPage({ campaigns: [
    { key: 'level-1', title: 'Level 1', status: 'running', createdAt: new Date().toISOString(),
      models: 2, stacks: 3, best: 0.861, cost: { status: 'exact', costUsd: 4.5 } },
    { key: 'broken', title: 'broken', status: 'unreadable', error: 'plan.json is not a plan' },
  ] });
  assert.match(html, /<th>Study<\/th><th>Models<\/th><th>Stacks<\/th><th>Best score<\/th><th>Cost<\/th><th>Status<\/th>/);
  assert.match(html, /<td>2<\/td><td>3<\/td><td>86\.1%<\/td><td>\$4\.50 <span class="spend-pending/);
  assert.match(html, /<td>—<\/td><td>—<\/td><td>—<\/td><td>—<\/td><td><span class="state warn">/);
  assert.doesNotMatch(html, /Page 1 of 1/, 'one page needs no pager');
});

test('the run page lists each feature with its status and opens it to its checks', () => {
  const attempt = sheetAttempt({ id: 'r1', status: 'running', questlines: [{ id: 'catalog', title: 'Catalog', score: null,
    nodes: [{ id: 'items', status: 'passed' }, { id: 'search', status: 'failed' }] }] });
  const sheet = { ...exampleSheet([{ stack: 'spacetime', attempts: [attempt] }], [ROWS[0]!]), mode: 'dependency' };
  const progression: CampaignProgression = { key: sheet.key, depths: [1], stacks: [],
    questlines: [{ id: 'catalog', title: 'Catalog', nodes: ['items', 'search'] }],
    nodes: [{ id: 'items', title: 'Catalog items', questline: 'catalog', depth: 1, dependencies: [] },
      { id: 'search', title: 'Faceted search', questline: 'catalog', depth: 1, dependencies: ['items'] }] };
  const check = { id: '4a', key: 'k', description: 'filters narrow the results', feature: 'Search', node: 'search',
    points: 1, category: 'feature' as const, outcome: 'fail', regressed: false, history: ['fail'], observations: [null] };
  const page = attemptPage({ sheet, progression, attemptId: 'r1', tab: 'features', evidence: null, log: '',
    checks: { attemptId: 'r1', stack: 'spacetime', grades: [], checks: [check] } });
  assert.match(page, /Features<\/span><\/div><b class="">1 \/ 2</, 'a running run counts passed features so far');
  assert.match(page, /<b>Faceted search<\/b><small>Catalog<\/small><\/span><span class="dots"><i class="dot f"><\/i><\/span><span class="feature-state bad">Failed/);
  assert.match(page, /data-key="feature:search">[\s\S]*filters narrow the results/);
  assert.match(page, /Claude Opus 5\.5 on Spacetime <span>Run 1 · Claude Code, high/);
  const excluded = attemptPage({ sheet: { ...sheet, stacks: [{ stack: 'spacetime', attempts: [{ ...attempt, status: 'invalid', excluded: 'harness_failure' }] }] },
    progression, attemptId: 'r1', tab: 'features', evidence: null, log: '', checks: null });
  assert.match(excluded, /Features<\/span><\/div><b class="">Incomplete</, 'an excluded run does not show a low count');
  assert.match(excluded, /Excluded: harness failure/);
});
