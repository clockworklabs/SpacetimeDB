// One run: the answer first, then its features and the evidence behind tabs.
// Each tab is a link, so what is open survives a reload and a back button.

import type { TranscriptPage } from '../../dashboard-transcript.js';
import type { AttemptCheck, AttemptChecks, AttemptPackage } from '../../dashboard-attempt.js';
import type { CampaignSheet, SheetAttempt, SheetStack } from '../../dashboard-campaign-sheet.js';
import type { CampaignProgression } from '../../dashboard-progression.js';
import type { readCampaignTimeBudget } from '../../../src/campaigns/campaign-time-grant.js';
import { graph } from '../graph.js';
import { bigClimb } from '../climb.js';
import { DASH, duration, executionClock, esc, excludedLabel, metricLabel, spend, pct, phrase, ratio, score, statusWord }
  from '../format.js';
import { type QuestlineView, studyStatus, rowDetail, runName } from './campaign.js';

export type AttemptTab = 'features' | 'screenshots' | 'files' | 'log' | 'transcript';

export interface AttemptPageInput {
  sheet: CampaignSheet;
  progression?: CampaignProgression | null;
  attemptId: string;
  tab: AttemptTab;
  view?: QuestlineView;
  checks: AttemptChecks | null;
  evidence: AttemptPackage | null;
  log: string;
  transcript?: TranscriptPage | null;
  timeBudget?: ReturnType<typeof readCampaignTimeBudget> | null;
  canControl?: boolean;
  controlError?: string;
}

const GLYPH: Record<string, string> = { pass: '<span class="p">✓</span>',
  fail: '<span class="f">✕</span>', 'not-run': '<span class="x">·</span>' };

function locate(sheet: CampaignSheet, attemptId: string): {
  stack: SheetStack;
  attempt: SheetAttempt;
} | null {
  for (const stack of sheet.stacks) {
    const attempt = stack.attempts.find(item => item.id === attemptId);
    if (attempt) return { stack, attempt };
  }
  return null;
}

const CATEGORY = { feature: 'Feature', production: 'Production', interface: 'Interface', unknown: 'Unclassified' };

// Production check groups, read from the check's spec group in its key. A few checks whose key
// names their feature instead are listed by key. Unmatched production checks stay "Production".
const PRODUCTION_GROUPS: Array<[string, RegExp]> = [
  ['Live updates', /\.live-state\./],
  ['Outside changes', /\.external-data-sync\./],
  ['Security', /access-control|access-specifications|operations-access/],
  ['Concurrent use', /concurrency-safety|transactional-integrity|inventory-operations|integrity-specifications|conservation/],
  ['Restarts', /state-durability|server-time/],
];
const PRODUCTION_GROUP_OF: Record<string, string> = {
  'ecommerce.feature.accounts.accounts.1b': 'Security',
  'ecommerce.l3.deferred-access.scheduled-work-access.317a': 'Security',
  'ecommerce.spec.transactional-integrity.server-price.104a': 'Security',
  'ecommerce.returns-pricing.cancellation-and-return.3a': 'Concurrent use',
  'ecommerce.returns-pricing.refund-accounting.203a': 'Concurrent use',
  'ecommerce.l3.scheduled-restocks.scheduled-restocks.306a': 'Concurrent use',
  'ecommerce.spec.search-ordering.search-ordering.402b': 'Concurrent use',
  'ecommerce.l3.deferred-integrity.exactly-once.311a': 'Restarts',
};
const categoryOf = (check: AttemptCheck): string => check.category !== 'production' ? CATEGORY[check.category ?? 'unknown']
  : PRODUCTION_GROUP_OF[check.key] ?? PRODUCTION_GROUPS.find(([, pattern]) => pattern.test(check.key))?.[0] ?? CATEGORY.production;

function checkRow(check: AttemptCheck, grades: AttemptChecks['grades']): string {
  return `<tr><td class="k">${esc(check.id)}</td>`
    + `<td class="d"><details class="check-evidence" data-key="${esc(check.key)}">`
    + `<summary>${esc(check.description || check.id)}</summary>`
    + check.observations.map((observation, index) => {
      const grade = grades[index];
      const label = `Grade ${index + 1}${grade?.level == null ? '' : ` · L${grade.level}`}`;
      return `<section><strong>${esc(label)} · ${esc(observation?.status ?? 'NO RESULT')}</strong>`
        + (observation?.context ? `<p><strong>${esc(observation.context)}</strong></p>` : '')
        + (observation?.summary ? `<p>${esc(observation.summary)}</p>` : '')
        + (observation?.expected != null ? `<div>Expected</div><pre>${esc(observation.expected)}</pre>` : '')
        + (observation?.actual != null ? `<div>Observed</div><pre>${esc(observation.actual)}</pre>` : '')
        + (!observation ? `<p>${esc(grade?.error ?? 'This check has no recorded result in this grade.')}</p>`
          : observation.expected == null && observation.actual == null && !observation.summary
            ? '<p>No observation details were recorded.</p>' : '')
        + '</section>';
    }).join('') + '</details></td>'
    + `<td>${categoryOf(check)}</td><td class="h">`
    + `${check.history.map((outcome, index) => `<span title="Grade ${index + 1}: ${esc(check.observations[index]?.status ?? 'NO RESULT')}"`
      + ` aria-label="Grade ${index + 1}: ${esc(check.observations[index]?.status ?? 'NO RESULT')}">${GLYPH[outcome] ?? GLYPH['not-run']}</span>`).join('')}`
    + '</td></tr>';
}

const CHECK_HEAD = '<thead><tr><th>Check</th><th>Requirement</th><th>Category</th><th>Grades</th></tr></thead>';

function checkErrors(checks: AttemptChecks | null): string {
  return checks?.grades.filter(grade => grade.error).map(grade =>
    `<p class="summary-note">${esc(grade.id)}: ${esc(grade.error)}</p>`).join('') ?? '';
}

const NO_CHECKS = '<p class="summary-note">No check results are recorded yet. Check the log for current work or an execution error.</p>';

// Runs without a feature catalog: checks grouped by the grade's feature names.
function checksTable(checks: AttemptChecks | null): string {
  if (!checks?.checks.length) return checkErrors(checks) + NO_CHECKS;
  const features = new Map<string, AttemptCheck[]>();
  for (const check of checks.checks) {
    features.set(check.feature, [...features.get(check.feature) ?? [], check]);
  }
  const groups = [...features.entries()].map(([feature, items]) =>
    `<tr class="group"><td colspan="4">${esc(feature)}</td></tr>`
      + items.map(check => checkRow(check, checks.grades)).join('')).join('');
  return checkErrors(checks) + `<div class="wrap"><table class="checks">${CHECK_HEAD}<tbody>${groups}</tbody></table></div>`;
}

const DOT: Record<string, string> = { pass: 'p', fail: 'f' };
const FEATURE_TONE: Record<string, string> = { failed: 'bad', blocked: 'bad' };

// Every feature in catalog order with its status; each opens to its checks.
function featureList(progression: CampaignProgression, attempt: SheetAttempt, checks: AttemptChecks | null): string {
  const status = new Map((attempt.questlines ?? []).flatMap(questline => questline.nodes.map(node => [node.id, node.status])));
  const byNode = new Map<string, AttemptCheck[]>();
  for (const check of checks?.checks ?? []) byNode.set(check.node ?? '', [...byNode.get(check.node ?? '') ?? [], check]);
  const titles = new Map(progression.nodes.map(node => [node.id, node.title]));
  const feature = (id: string, title: string, group: string): string => {
    const state = status.get(id) ?? 'locked';
    const items = byNode.get(id) ?? [];
    return `<details class="feature" data-key="feature:${esc(id)}"><summary>`
      + `<span class="feature-name"><b>${esc(title)}</b><small>${esc(group)}</small></span>`
      + `<span class="dots">${items.map(check => `<i class="dot ${DOT[check.outcome] ?? 'o'}"></i>`).join('')}</span>`
      + `<span class="feature-state ${FEATURE_TONE[state] ?? ''}">${esc(studyStatus(state))}</span></summary>`
      + (items.length ? `<div class="wrap"><table class="checks">${CHECK_HEAD}<tbody>`
        + items.map(check => checkRow(check, checks!.grades)).join('') + '</tbody></table></div>'
        : `<p class="summary-note">${checks ? 'No checks have run for this feature.' : 'Loading checks…'}</p>`)
      + '</details>';
  };
  const unmatched = byNode.get('') ?? [];
  return checkErrors(checks) + '<div class="feature-list">'
    + progression.questlines.flatMap(questline => questline.nodes.map(id =>
      feature(id, titles.get(id) ?? id, questline.title))).join('')
    + (unmatched.length ? `<details class="feature"><summary><span class="feature-name"><b>Other checks</b></span></summary>`
      + `<div class="wrap"><table class="checks">${CHECK_HEAD}<tbody>`
      + unmatched.map(check => checkRow(check, checks!.grades)).join('') + '</tbody></table></div></details>' : '')
    + '</div>';
}

function artifacts(evidence: AttemptPackage | null, key: string, visual: boolean): string {
  const items = (evidence?.executions ?? []).flatMap(execution =>
    visual ? execution.visuals : execution.artifacts.filter(item => item.kind !== 'visual'));
  const link = (id: string): string =>
    `/api/campaigns/${encodeURIComponent(key)}/artifacts/${encodeURIComponent(id)}`;
  if (!items.length) return `<p class="summary-note">No ${visual ? 'screenshots' : 'files'} are available for this attempt.</p>`;
  if (visual) {
    return `<div class="shots">${items.map(item => {
      const source = link(item.id);
      return `<button type="button" data-shot="${source}" data-shot-name="${esc(item.name)}">`
        + `<img src="${source}" alt="${esc(item.name)}"></button>`;
    }).join('')}</div><dialog class="lightbox"><form method="dialog">`
      + '<button type="submit">Close</button></form><img alt=""></dialog>';
  }
  return `<div class="files-list">${items.map(item =>
    `<a href="${link(item.id)}">${esc(item.path)}</a>`).join('')}</div>`;
}

export function attemptPage({ sheet, attemptId, tab, view = 'grid', checks, evidence, log, transcript,
  progression, timeBudget, canControl = false, controlError = '' }: AttemptPageInput): string {
  const found = locate(sheet, attemptId);
  const crumbs = (tail: string): string => `<div class="crumbs"><a href="/">Studies</a> / `
    + `<a href="/c/${encodeURIComponent(sheet.key)}">${esc(sheet.title)}</a> / `
    + `<b>${esc(tail)}</b></div>`;
  if (!found) {
    return `<div class="page">${crumbs(attemptId)}`
      + '<div class="title"><h2>Run not found</h2></div></div>';
  }
  const { stack, attempt } = found;
  const clock = timeBudget?.observedAt
    ? executionClock(new Date(Date.parse(timeBudget.observedAt) - timeBudget.consumedMs).toISOString(),
      attempt.status === 'running' ? null : timeBudget.observedAt)
    : executionClock(attempt.executionStartedAt, attempt.executionCompletedAt);
  const latestGrant = timeBudget?.grants.slice().sort((a, b) =>
    a.request.requestedAt.localeCompare(b.request.requestedAt)).at(-1);
  const pending = timeBudget?.grants.some(grant => grant.disposition === 'pending') ?? false;
  const resumeWithTime = attempt.status !== 'running' && timeBudget?.continuation?.eligible === true;
  const timeControls = canControl && timeBudget && (resumeWithTime || (attempt.status === 'running' && timeBudget.liveGrantSupported))
    ? `<form class="time-grant secret" data-run="grant-time" data-resume="${resumeWithTime}">`
      + '<label>Add minutes <input name="minutes" type="number" min="1" step="1" value="120" required></label>'
      + `<button class="btn" type="submit"${pending ? ' disabled' : ''}>${pending ? 'Awaiting controller' : resumeWithTime ? 'Add time and resume' : 'Add time'}</button>`
      + `<output data-time-base="${timeBudget.effectiveMinutes}">Limit after request: ${duration((timeBudget.effectiveMinutes + 120) * 60)}</output>`
      + `<span class="summary-note">${resumeWithTime ? 'Continues from the verified checkpoint.' : 'Keeps the agent running.'} Cost and repair limits stay fixed.</span></form>`
    : canControl && attempt.status === 'running' && timeBudget?.liveGrantSupported === false
      ? '<p class="summary-note">This controller does not support live time extensions.</p>'
      : canControl && timeBudget?.continuation?.reason
        ? `<p class="summary-note">Cannot resume: ${esc(timeBudget.continuation.reason)}</p>` : '';
  const grantStatus = latestGrant ? `<p class="summary-note" role="status">${esc(
    latestGrant.disposition === 'pending' ? 'Time request pending. The limit has not changed yet.'
      : latestGrant.disposition === 'accepted' ? `Time added. Limit: ${duration(timeBudget!.effectiveMinutes * 60)}.`
        : `Time request rejected: ${latestGrant.reason ?? 'See the grant evidence.'}`)}</p>` : '';
  const name = runName(sheet, stack.stack, attempt);
  const row = sheet.rows[attempt.row];
  const counts: Record<AttemptTab, string> = {
    features: '',
    screenshots: evidence
      ? String(evidence.executions.reduce((total, item) => total + item.visuals.length, 0)) : '',
    files: evidence ? String(evidence.executions.reduce((total, item) =>
      total + item.artifacts.filter(entry => entry.kind !== 'visual').length, 0)) : '',
    transcript: attempt.status === 'running' ? 'live' : '',
    log: attempt.status === 'running' ? 'live' : '',
  };
  const tabs = (['features', 'transcript', 'screenshots', 'files', 'log'] as const).map(entry =>
    `<a class="${entry === tab ? 'on' : ''}"${entry === tab ? ' aria-current="page"' : ''} href="?tab=${entry}">`
    + `${entry[0]!.toUpperCase()}${entry.slice(1)}`
    + `${counts[entry] ? `<i>${esc(counts[entry])}</i>` : ''}</a>`).join('');
  const help: Record<string, string> = {
    'First build': 'First build at each level. Earlier fixes and feedback are retained.',
    Repairs: 'Completed repairs / allowance. Per-feature limits apply.',
    Time: attempt.status === 'running'
      ? 'Consumed time across executions / effective time limit. Includes coding, grading, repairs, and host sleep. Time between executions is excluded.'
        + (timeBudget ? ` Original limit: ${duration(timeBudget.originalMinutes * 60)}. Accepted extensions: ${timeBudget.extensionCount}.` : '')
      : '',
    Cost: 'Saved receipts or live usage at pinned prices. ~ estimate; ≤ upper bound.',
  };
  const figure = (label: string, text: string, tone = ''): string =>
    `<div><div class="metric-label">${metricLabel(label, help[label])}</div><b class="${tone}">${text}</b></div>`;
  const panel = tab === 'transcript' ? transcriptPanel(transcript)
    : tab === 'features' ? featuresPanel(sheet, attempt, progression ?? null, checks, view)
    : tab === 'log' ? (log ? `<pre class="log">${esc(log)}</pre>` : '<p class="summary-note">No log output is recorded yet.</p>')
      : artifacts(evidence, sheet.key, tab === 'screenshots');
  const nodes = attempt.questlines?.flatMap(questline => questline.nodes) ?? [];
  const features = attempt.board?.features
    ?? (nodes.length ? { passed: nodes.filter(node => node.status === 'passed').length, total: nodes.length } : null);
  const repairs = attempt.repairs.budget > 0 || attempt.repairs.used > 0;
  return `<div class="page">${crumbs(name)}`
    + `<div class="title"><h2>${esc(name)} <span>Run ${attempt.repetition}${row ? ` · ${esc(rowDetail(row))}` : ''}</span></h2></div>`
    + `<div class="figs">${figure('Score', attempt.board ? score(attempt.board.features.passed / attempt.board.features.total) : DASH)}`
    + figure('Features', excludedLabel(attempt) ?? (features ? ratio(features.passed, features.total) : DASH))
    + figure('Cost', spend(attempt.spend, attempt.spendPending, attempt.liveSpend))
    + figure('Time', attempt.status === 'running'
      ? `${clock} / ${duration((timeBudget?.effectiveMinutes ?? sheet.facts.timeLimitMinutes) * 60)}` : duration(attempt.timeSec))
    + figure('Status', attempt.excluded ? `Excluded: ${esc(statusWord(attempt.excluded))}` : esc(phrase(attempt)),
      attempt.stalling ? 'now warn' : 'now')
    + (repairs ? figure('First build', pct(attempt.unaided)) + figure('Repairs', ratio(attempt.repairs.used, attempt.repairs.budget)) : '')
    + `</div>${timeControls}${grantStatus}${controlError ? `<p class="err" role="alert">${esc(controlError)}</p>` : ''}`
    + `<div class="tabs">${tabs}</div>${panel}</div>`;
}

// The feature list, or the dependency graph (or a levels run's grade history) as a second view.
function featuresPanel(sheet: CampaignSheet, attempt: SheetAttempt, progression: CampaignProgression | null,
  checks: AttemptChecks | null, view: QuestlineView): string {
  const graphView = view === 'graph';
  const chip = (on: boolean, label: string, href: string): string =>
    `<a class="chip sm${on ? ' on' : ''}"${on ? ' aria-current="page"' : ''} href="${href}">${label}</a>`;
  const views = `<nav class="chips" aria-label="Feature view">${chip(!graphView, 'List', '?tab=features')}`
    + `${chip(graphView, 'Graph', '?tab=features&amp;questlines=graph')}</nav>`;
  const categories = Object.entries(attempt.checkCategories ?? {}).filter(([, value]) => value.selected > 0);
  const categorySummary = categories.some(([category]) => category !== 'unknown') ? '<div class="figs">' + categories.map(([category, value]) =>
    `<div><div class="metric-label"><span class="label">${CATEGORY[category as keyof typeof CATEGORY]} checks</span></div><b>${ratio(value.passed, value.selected)}</b></div>`).join('') + '</div>' : '';
  const track = progression?.stacks.find(entry => entry.attemptId === attempt.id);
  const content = !graphView
    ? sheet.mode === 'dependency' && progression ? featureList(progression, attempt, checks) : checksTable(checks)
    : sheet.mode !== 'dependency' ? bigClimb(attempt.climb, level => `L${level}`)
    : progression && track ? graph(progression, [{ stack: track.stack,
      statuses: track.steps.at(-1)?.statuses ?? progression.nodes.map(() => 'locked') }])
    : '<p class="chart-empty">Feature graph unavailable.</p>';
  return `<div class="section-heading">${views}</div>${graphView ? '' : categorySummary}${content}`;
}

function transcriptPanel(page?: TranscriptPage | null): string {
  if (!page) return '<div class="loading" role="status">Loading transcript…</div>';
  if (!page.sessions.length) return '<p class="summary-note">No transcript is available for this run yet.</p>';
  return '<div class="transcript-controls"><label>Session <select data-transcript-session aria-label="Transcript session">'
    + page.sessions.map(session => `<option value="${esc(session.id)}"${session.id === page.session ? ' selected' : ''}>${esc(session.label)}</option>`).join('')
    + '</select></label>'
    + (page.before === null ? '' : `<button data-transcript-before="${page.before}">Earlier</button>`)
    + '<button data-transcript-latest title="Show the newest messages. Live updates pause while you read earlier messages.">Latest</button></div>'
    + (page.skipped ? '<p class="summary-note">Some malformed transcript records could not be displayed.</p>' : '')
    + '<div class="transcript" tabindex="0" aria-label="Agent transcript">'
    + page.messages.map(message => message.tool
      ? `<details data-key="${esc(message.id)}"><summary>${esc(message.role)}</summary><pre>${esc(message.text)}</pre></details>`
      : `<article data-key="${esc(message.id)}"><strong>${esc(message.role)}</strong><pre>${esc(message.text)}</pre></article>`).join('')
    + '</div>';
}
