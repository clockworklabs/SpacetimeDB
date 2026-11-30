import type { TranscriptPage } from '../../dashboard-transcript.js';
// One attempt: figures, feature dependencies, and the evidence behind tabs.
// Each tab is a link, so what is open survives a reload and a back button.

import type { AttemptCheck, AttemptChecks, AttemptPackage } from '../../dashboard-attempt.js';
import type { CampaignSheet, SheetAttempt, SheetStack } from '../../dashboard-campaign-sheet.js';
import type { CampaignProgression } from '../../dashboard-progression.js';
import type { readCampaignTimeBudget } from '../../../src/campaigns/campaign-time-grant.js';
import { graph } from '../graph.js';
import { bigClimb } from '../climb.js';
import { DASH, completionLabel, duration, executionClock, esc, metricLabel, spend, pct, phrase, ratio, stackLabel } from '../format.js';

export type AttemptTab = 'checks' | 'screenshots' | 'files' | 'log' | 'transcript';

export interface AttemptPageInput {
  sheet: CampaignSheet;
  progression?: CampaignProgression | null;
  attemptId: string;
  tab: AttemptTab;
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

function checksTable(checks: AttemptChecks | null): string {
  const errors = checks?.grades.filter(grade => grade.error).map(grade =>
    `<p class="summary-note">${esc(grade.id)}: ${esc(grade.error)}</p>`).join('') ?? '';
  if (!checks?.checks.length) return errors + '<p class="summary-note">No check results are recorded yet. Check the log for current work or an execution error.</p>';
  const features = new Map<string, AttemptCheck[]>();
  for (const check of checks.checks) {
    features.set(check.feature, [...features.get(check.feature) ?? [], check]);
  }
  const groups = [...features.entries()].map(([feature, items]) => {
    return `<tr class="group"><td colspan="4">${esc(feature)}</td></tr>`
      + items.map(check => `<tr><td class="k">${esc(check.id)}</td>`
        + `<td class="d"><details class="check-evidence" data-key="${esc(check.key)}">`
        + `<summary>${esc(check.description || check.id)}</summary>`
        + check.observations.map((observation, index) => {
          const grade = checks.grades[index];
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
        + `<td>${CATEGORY[check.category ?? 'unknown']}</td><td class="h">`
        + `${check.history.map((outcome, index) => `<span title="Grade ${index + 1}: ${esc(check.observations[index]?.status ?? 'NO RESULT')}"`
          + ` aria-label="Grade ${index + 1}: ${esc(check.observations[index]?.status ?? 'NO RESULT')}">${GLYPH[outcome] ?? GLYPH['not-run']}</span>`).join('')}`
        + '</td></tr>').join('');
  }).join('');
  return errors + '<div class="grade-key">Recorded grades, oldest first. Expand a check for evidence. '
    + '<span class="p">✓ Pass</span><span class="f">✕ Fail</span>'
    + '<span class="x">· No pass/fail result</span> Categories name the intended property. Failed checks can share one cause.</div>'
    + '<div class="wrap"><table class="checks"><thead><tr><th>Check</th><th>Requirement</th><th>Category</th>'
    + `<th>Grades</th></tr></thead><tbody>${groups}</tbody></table></div>`;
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

export function attemptPage({ sheet, attemptId, tab, checks, evidence, log, transcript,
  progression, timeBudget, canControl = false, controlError = '' }: AttemptPageInput): string {
  const found = locate(sheet, attemptId);
  const crumbs = (tail: string): string => `<div class="crumbs"><a href="/">Campaigns</a> / `
    + `<a href="/c/${encodeURIComponent(sheet.key)}">${esc(sheet.title)}</a> / `
    + `<b>${esc(tail)}</b></div>`;
  if (!found) {
    return `<div class="page">${crumbs(attemptId)}`
      + '<div class="title"><h2>Attempt not found</h2></div></div>';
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
  const name = `${stackLabel(stack.stack)} rep ${attempt.repetition}`;
  const counts: Record<AttemptTab, string> = {
    checks: checks ? String(checks.checks.length) : '',
    screenshots: evidence
      ? String(evidence.executions.reduce((total, item) => total + item.visuals.length, 0)) : '',
    files: evidence ? String(evidence.executions.reduce((total, item) =>
      total + item.artifacts.filter(entry => entry.kind !== 'visual').length, 0)) : '',
    transcript: attempt.status === 'running' ? 'live' : '',
    log: attempt.status === 'running' ? 'live' : '',
  };
  const tabs = (['checks', 'transcript', 'screenshots', 'files', 'log'] as const).map(entry =>
    `<a class="${entry === tab ? 'on' : ''}"${entry === tab ? ' aria-current="page"' : ''} href="?tab=${entry}">`
    + `${entry[0]!.toUpperCase()}${entry.slice(1)}`
    + `${counts[entry] ? `<i>${esc(counts[entry])}</i>` : ''}</a>`).join('');
  const help: Record<string, string> = {
    'Checks passed': 'Accepted checks passed / selected, including checks not reached.',
    'Weighted score': 'Earned points / available points.',
    'First build': 'First build at each level. Earlier fixes and feedback are retained.',
    Repairs: 'Completed repairs / allowance. Per-feature limits apply.',
    Elapsed: 'Consumed time across executions / effective time limit. Includes coding, grading, repairs, and host sleep. Time between executions is excluded.'
      + (timeBudget ? ` Original limit: ${duration(timeBudget.originalMinutes * 60)}. Accepted extensions: ${timeBudget.extensionCount}.` : ''),
    Time: 'Recorded attempt duration.',
    Spend: 'Saved receipts or live usage at pinned prices. ~ estimate; ≤ upper bound.',
  };
  const figure = (label: string, text: string, tone = ''): string =>
    `<div><div class="metric-label">${metricLabel(label, help[label])}</div><b class="${tone}">${text}</b></div>`;
  const panel = tab === 'transcript' ? transcriptPanel(transcript)
    : tab === 'checks' ? checksTable(checks)
    : tab === 'log' ? (log ? `<pre class="log">${esc(log)}</pre>` : '<p class="summary-note">No log output is recorded yet.</p>')
      : artifacts(evidence, sheet.key, tab === 'screenshots');
  const issue = attempt.excluded
    ? `<div class="issue"><span class="label">Why this run was excluded</span>`
      + `<p>${esc(attempt.excluded)}</p></div>` : '';
  const categories = Object.entries(attempt.checkCategories ?? {}).filter(([, value]) => value.selected > 0);
  const categorySummary = categories.some(([category]) => category !== 'unknown') ? '<div class="figs">' + categories.map(([category, value]) =>
    figure(CATEGORY[category as keyof typeof CATEGORY], ratio(value.passed, value.selected))).join('') + '</div>' : '';
  const track = progression?.stacks.find(entry => entry.attemptId === attemptId);
  const history = sheet.mode === 'dependency'
    ? '<h3>Feature dependencies</h3>' + (progression && track
      ? graph(progression, [{ stack: track.stack,
        statuses: track.steps.at(-1)?.statuses ?? progression.nodes.map(() => 'locked') }])
      : '<p class="chart-empty">Feature graph unavailable.</p>')
    : `<h3>Grade history</h3>${bigClimb(attempt.climb, level => `L${level}`)}`;
  return `<div class="page">${crumbs(name)}`
    + `<div class="title"><h2>${esc(stackLabel(stack.stack))} `
    + `<span>rep ${attempt.repetition}</span></h2></div>`

    + `<div class="figs">${figure('Checks passed', completionLabel(attempt))}`
    + figure('Spend', spend(attempt.spend, attempt.spendPending, attempt.liveSpend))
    + figure('Status', esc(phrase(attempt)), attempt.stalling ? 'now warn' : 'now')
    + figure('Weighted score', pct(attempt.score))
    + figure('First build', pct(attempt.unaided))
    + figure('Repairs', ratio(attempt.repairs.used, attempt.repairs.budget))
    + figure('Elapsed', attempt.status === 'running' || attempt.executionCompletedAt
      ? clock
        + ` / ${duration((timeBudget?.effectiveMinutes ?? sheet.facts.timeLimitMinutes) * 60)}` : DASH)
    + figure('Time', duration(attempt.timeSec))
    + `</div>${timeControls}${grantStatus}${controlError ? `<p class="err" role="alert">${esc(controlError)}</p>` : ''}${issue}${history}`
    + `<div class="tabs">${tabs}</div>${tab === 'checks' ? categorySummary : ''}${panel}</div>`;
}

function transcriptPanel(page?: TranscriptPage | null): string {
  if (!page) return '<div class="loading" role="status">Loading transcript�</div>';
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
