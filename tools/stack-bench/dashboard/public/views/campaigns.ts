// The batch history, newest first, with any reference run in progress above it.

import type { OverviewCampaign, OverviewEntry, OverviewPage } from '../../dashboard-overview.js';
import { DASH, esc, pct, since, spend } from '../format.js';
import { batchStatus } from './campaign.js';
import type { ReferenceRun } from '../../dashboard-reference-runs.js';

function readable(campaign: OverviewEntry): campaign is OverviewCampaign {
  return 'cost' in campaign;
}

function tone(status: string): string {
  if (status === 'running') return 'run';
  if (status === 'completed') return 'done';
  if (status === 'attention-required' || status === 'unreadable') return 'warn';
  return 'idle';
}

function row(campaign: OverviewEntry): string {
  const summary = readable(campaign) ? campaign : null;
  return `<tr data-key="${esc(campaign.key)}"><td class="name">`
    + `<a href="/c/${encodeURIComponent(campaign.key)}">${esc(campaign.title)}</a></td>`
    + `<td>${summary ? summary.models : DASH}</td><td>${summary ? summary.stacks : DASH}</td>`
    + `<td>${summary ? pct(summary.best === null ? null : summary.best * 100) : DASH}</td>`
    + `<td>${summary ? spend(summary.cost, summary.status === 'running') : DASH}</td>`
    + `<td><span class="state ${tone(campaign.status)}">${esc(batchStatus(campaign.status))}</span></td>`
    + `<td class="when">${summary ? esc(since(summary.createdAt)) : DASH}</td></tr>`;
}

export function campaignsPage({ campaigns, loading = false, references, pagination }: {
  campaigns: readonly OverviewEntry[];
  loading?: boolean;
  references?: { runs: ReferenceRun[]; error: string | null };
  pagination?: Pick<OverviewPage, 'page' | 'pages' | 'total' | 'pageSize'>;
}): string {
  const body = loading ? '<tr><td colspan="7"><div class="loading" role="status">Loading batches…</div></td></tr>'
    : campaigns.length ? campaigns.map(row).join('')
    : '<tr><td colspan="7">No batches yet.</td></tr>';
  const pager = pagination && pagination.pages > 1 && !loading ? `<nav class="toolbar" aria-label="Batch pages">`
    + (pagination.page > 1 ? `<a class="btn" href="/?page=${pagination.page - 1}">Previous</a>` : '')
    + `<span>Page ${pagination.page} of ${pagination.pages} · ${pagination.total} batches</span>`
    + (pagination.page < pagination.pages ? `<a class="btn" href="/?page=${pagination.page + 1}">Next</a>` : '')
    + '</nav>' : '';
  const validations = references?.runs.filter(run => run.status === 'running')
    .map(run => `<details class="reference-run" data-key="reference:${esc(run.id)}">`
    + `<summary><span class="reference-identity"><b>${esc(run.title)}</b>`
    + `<span class="state run">${esc(run.status)}</span></span><span class="reference-score">${run.points
      ? `<strong>${run.points.passed}${run.points.planned === null ? '' : `/${run.points.planned}`}</strong> points passed`
      : 'Awaiting results'}</span>`
    + `<span class="reference-toggle">Log <span aria-hidden="true">›</span></span></summary>`
    + `<pre class="log">${esc(run.log || 'No log recorded.')}</pre></details>`).join('') ?? '';
  return `<div class="page"><div class="title"><h2>Batches</h2></div>`
    + validations
    + (references?.error ? `<p class="err">${esc(references.error)}</p>` : '')
    + `<div class="tablewrap"><div class="wrap">`
    + '<table class="runs"><thead><tr><th>Batch</th><th>Models</th><th>Stacks</th><th>Best score</th>'
    + `<th>Cost</th><th>Status</th><th class="when">Started</th></tr></thead><tbody>${body}</tbody></table></div>${pager}</div></div>`;
}
