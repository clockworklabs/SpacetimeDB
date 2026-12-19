/// <reference lib="dom" />
/// <reference lib="dom.iterable" />
import type { readExecutionJob } from '../../src/campaigns/execution-jobs.js';
import type { RunSetupCatalog, RunSetupRequest, RunSetupReview } from '../../src/campaigns/run-setup.js';
import { canReview, initialRun, leaderboardRun, readRunForm, runSetupPage, tryRun, type SetupMode } from './views/run-setup.js';
import type { AccountStatus } from '../../appliance/accounts.js';
import { accountsPage, type AccountsView } from './views/accounts.js';
import type { TranscriptPage } from '../dashboard-transcript.js';
import type { referenceRuns } from '../dashboard-reference-runs.js';


// The client: real paths, one event stream, and keyed reconciliation so a
// refresh does not move what the pointer is on. Every view is a pure function
// of data; the only DOM work in the dashboard happens here.

import type { AttemptChecks, AttemptPackage } from '../dashboard-attempt.js';
import type { CampaignSheet } from '../dashboard-campaign-sheet.js';
import type { CampaignLiveUpdate } from '../dashboard-live.js';
import type { OverviewEntry, OverviewPage } from '../dashboard-overview.js';
import type { CampaignProgression } from '../dashboard-progression.js';
import type { DashboardPlan } from '../dashboard-model.js';
import type { readCampaignTimeBudget } from '../../src/campaigns/campaign-time-grant.js';
import { type QuestlineView, campaignPage, replayTimeline, selectedProgression } from './views/campaign.js';
import { type AttemptTab, attemptPage } from './views/attempt.js';
import { campaignsPage } from './views/campaigns.js';
import { type Page, type RunForm, plansPage, topbar }
  from './views/plans.js';
import { duration, elapsed, esc } from './format.js';

const FALLBACK_MS = 15_000;
const TABS: readonly AttemptTab[] = ['features', 'transcript', 'screenshots', 'files', 'log'];
const VIEWS: readonly QuestlineView[] = ['grid', 'graph', 'replay'];

interface Route {
  key: string;
  attempt: string;
  plans: boolean;
  newRun: boolean;
  accounts: boolean;
  page: number;
  view: QuestlineView;
  model: number;
  step: number;
  tab: AttemptTab;
}

const state = {
  overview: [] as OverviewEntry[],
  overviewPage: null as OverviewPage | null,
  overviewQuery: '',
  references: { runs: [], error: null } as Awaited<ReturnType<typeof referenceRuns>>,
  plans: [] as DashboardPlan[],
  overviewLoaded: false,
  plansLoaded: false,
  pendingJobs: new Map<string, { pendingJob: ReturnType<typeof readExecutionJob>; dispatchError: string | null }>(),
  setup: null as RunSetupCatalog | null,
  setupRequest: null as RunSetupRequest | null,
  setupReview: null as RunSetupReview | null,
  setupMode: 'try' as SetupMode,
  accounts: null as AccountStatus[] | null,
  accountModes: {} as AccountsView['modes'],
  accountConflict: null as AccountsView['conflict'],
  accountError: '',
  // A save or removal waiting for "Replace anyway". It is kept in memory only.
  pendingAccount: null as { path: string; payload: Record<string, unknown> } | null,
  canStart: false,
  csrfToken: '',
  readError: '',
  form: { error: '' } as RunForm,
  sheets: new Map<string, CampaignSheet>(),
  progression: new Map<string, CampaignProgression | null>(),
  checks: new Map<string, AttemptChecks>(),
  evidence: new Map<string, AttemptPackage>(),
  timeBudgets: new Map<string, ReturnType<typeof readCampaignTimeBudget>>(),
  timeGrantIds: new Map<string, string>(),
  timeGrantMinutes: '120',
  transcript: { attempt: '', session: '', before: undefined as number | undefined, page: null as TranscriptPage | null },
  log: { attempt: '', text: '', offset: 0 },
};
let fallback = 0;
let events: EventSource | null = null;
let playing = 0;
let submitting = false;
let loading = false;
let loadVersion = 0;
let loadTask: Promise<void> | null = null;
let loadController = new AbortController();
let refreshPending = false;
let pendingNavigation = false;
let pendingOverview = false;

function route(): Route {
  const url = new URL(location.href);
  const parts = url.pathname.split('/').filter(Boolean);
  const pick = <Value extends string>(values: readonly Value[], name: string, fall: Value): Value =>
    values.find(value => value === url.searchParams.get(name)) ?? fall;
  return {
    key: parts[0] === 'c' ? parts[1] ?? '' : '',
    attempt: parts[2] === 'a' ? parts[3] ?? '' : '',
    plans: parts[0] === 'plans' || parts[0] === 'new',
    newRun: parts[0] === 'new',
    accounts: parts[0] === 'accounts',
    page: /^\d+$/.test(url.searchParams.get('page') ?? '1') && Number.isSafeInteger(Number(url.searchParams.get('page') ?? 1))
      ? Math.max(1, Number(url.searchParams.get('page') ?? 1)) : 1,
    view: pick(VIEWS, 'questlines', 'grid'),
    model: /^\d+$/.test(url.searchParams.get('model') ?? '') ? Number(url.searchParams.get('model')) : 0,
    step: Math.max(0, Number(url.searchParams.get('step') ?? 0)),
    tab: pick(TABS, 'tab', 'features'),
  };
}

async function read<Payload>(url: string): Promise<Payload | null> {
  const version = loadVersion;
  try {
    const response = await fetch(url, { headers: { accept: 'application/json' },
      signal: AbortSignal.any([loadController.signal, AbortSignal.timeout(30_000)]) });
    if (!response.ok) {
      const failure = await response.json().catch(() => ({})) as { error?: string };
      if (version === loadVersion) state.readError = failure.error ?? `Request failed (${response.status}).`;
      return null;
    }
    const payload = await response.json() as Payload;
    return version === loadVersion ? payload : null;
  } catch {
    if (version === loadVersion) state.readError = 'The dashboard did not respond.';
    return null;
  }
}

function attemptUrl(current: Route, suffix: string): string {
  return `/api/campaigns/${encodeURIComponent(current.key)}`
    + `/attempts/${encodeURIComponent(current.attempt)}/${suffix}`;
}

async function readLog(current: Route): Promise<void> {
  const version = loadVersion;
  if (state.log.attempt !== current.attempt) state.log = { attempt: current.attempt, text: '', offset: 0 };
  try {
    const response = await fetch(attemptUrl(current, `log?from=${state.log.offset}`),
      { signal: AbortSignal.any([loadController.signal, AbortSignal.timeout(30_000)]) });
    if (!response.ok) throw new Error('Log request failed');
    const text = await response.text();
    if (version !== loadVersion || state.log.attempt !== current.attempt) return;
    state.log.text += text;
    state.log.offset = Number(response.headers.get('x-stack-bench-log-offset') ?? state.log.offset);
  } catch {
    if (version === loadVersion) state.readError = 'Could not load the run log. Try again.';
  }
}

function chrome(current: Route): string {
  const sheet = state.sheets.get(current.key) ?? null;
  const page: Page = current.accounts ? 'accounts' : current.plans ? 'plans'
    : current.key && !current.attempt ? 'campaign' : 'campaigns';
  return topbar({ page, key: current.key, canStart: state.canStart, error: state.form.error,
    reportFiles: sheet?.reportFiles,
    controllerOwner: page === 'campaign' ? sheet?.controllerOwner : null,
    resumable: state.canStart && page === 'campaign' && (sheet?.resumable ?? false) });
}

function page(current: Route): string {
  const sheet = state.sheets.get(current.key) ?? null;
  const pending = state.pendingJobs.get(current.key);
  if (pending) return `<div class="page"><h2>${esc(pending.pendingJob.job.key)}</h2><p>${esc(pending.pendingJob.status)}</p>`
    + `<p>${esc(pending.dispatchError ?? pending.pendingJob.error ?? pending.pendingJob.capacityWait?.reason ?? 'Waiting for the study to start. This page updates automatically.')}</p>`
    + (state.canStart && ['queued', 'running'].includes(pending.pendingJob.status)
      ? '<form data-run="job-cancel"><button class="btn" type="submit">Cancel study</button></form>' : '')
    + (state.canStart && pending.pendingJob.status === 'queued' && pending.dispatchError
      ? '<form data-run="job-start"><button class="btn" type="submit">Retry worker</button></form>' : '')
    + (state.form.error ? `<p class="err">${esc(state.form.error)}</p>` : '') + '</div>';
  if (current.accounts) return accountsPage({ accounts: state.accounts, modes: state.accountModes,
    conflict: state.accountConflict, error: state.accountError, canSave: state.canStart });
  if (current.newRun) return runSetupPage(state.setup, state.setupRequest, state.setupReview, state.form.error, state.canStart, state.setupMode);
  if (current.plans) {
    return plansPage({ plans: state.plans,
      loading: loading && !state.plansLoaded });
  }
  if (!current.key) {
    return campaignsPage({ campaigns: state.overview,
      pagination: state.overviewPage ?? undefined,
      references: state.references,
      loading: loading && (!state.overviewLoaded || state.overviewQuery !== String(current.page)) });
  }
  if (!sheet) return `<div class="page"><div class="crumbs"><a href="/">Studies</a> / `
    + `<b>${esc(current.key)}</b></div></div>`;
  if (current.attempt) {
    return attemptPage({ sheet, progression: state.progression.get(current.key) ?? null,
      attemptId: current.attempt, tab: current.tab, view: current.view,
      timeBudget: state.timeBudgets.get(current.attempt), canControl: state.canStart,
      controlError: state.form.error,
      transcript: state.transcript.attempt === current.attempt ? state.transcript.page : null,
      checks: state.checks.get(current.attempt) ?? null,
      evidence: state.evidence.get(current.attempt) ?? null,
      log: state.log.attempt === current.attempt ? state.log.text : '' });
  }
  return campaignPage({ sheet, progression: state.progression.get(current.key) ?? null,
    view: current.view, model: Math.min(current.model, Math.max(0, sheet.rows.length - 1)), step: current.step });
}

function sync(current: Element, next: Element): void {
  for (const name of [...current.getAttributeNames()]) {
    if (current.tagName === 'DETAILS' && name === 'open') continue;
    if (!next.hasAttribute(name)) current.removeAttribute(name);
  }
  for (const name of next.getAttributeNames()) {
    if (current.getAttribute(name) !== next.getAttribute(name)) {
      current.setAttribute(name, next.getAttribute(name) ?? '');
    }
  }
}

// Replace only what changed, matching children by position and data-key, so a
// row under the pointer keeps its hover across a refetch.
function patch(current: Element, next: Element): void {
  const mine = [...current.children];
  const theirs = [...next.children];
  if (mine.length !== theirs.length || current.childNodes.length !== mine.length
    || next.childNodes.length !== theirs.length) {
    current.replaceChildren(...next.childNodes);
    return;
  }
  mine.forEach((child, index) => {
    const other = theirs[index]!;
    if (child.tagName !== other.tagName
      || child.getAttribute('data-key') !== other.getAttribute('data-key')) {
      child.replaceWith(other);
      return;
    }
    if (child.outerHTML === other.outerHTML) return;
    if (!child.children.length || !other.children.length) {
      child.replaceWith(other);
      return;
    }
    // Moving option nodes can change a native select's value during reconciliation.
    const selected = other instanceof HTMLSelectElement ? other.value : null;
    sync(child, other);
    patch(child, other);
    if (child instanceof HTMLSelectElement && selected !== null) child.value = selected;
  });
}

function updateTimeTotal(field: HTMLInputElement): void {
  const total = field.form?.querySelector<HTMLOutputElement>('[data-time-base]');
  if (total) total.textContent = field.validity.valid
    ? `Limit after request: ${duration((Number(total.dataset.timeBase) + field.valueAsNumber) * 60)}`
    : 'Enter positive whole minutes.';
}

function render(): void {
  const current = route();
  const root = document.body;
  const next = document.createElement('body');
  const ready = current.plans ? state.plansLoaded : current.key
    ? state.sheets.has(current.key) : state.overviewLoaded;
  next.innerHTML = `${chrome(current)}<main aria-busy="${loading}">`
    + (state.readError ? `<div class="page read-error"><div class="issue" role="alert"><span>${esc(state.readError)}</span>`
      + '<button class="btn" type="button" data-retry>Retry</button></div></div>' : '')
    + (loading && !ready && current.key ? `<div class="page"><div class="title"><h2>${current.attempt ? 'Run' : 'Study'}</h2></div>`
      + '<div class="loading" role="status">Loading…</div></div>' : page(current))
    + '</main>';
  const transcript = root.querySelector<HTMLElement>('.transcript');
  const scroll = transcript?.scrollTop ?? 0;
  const follow = !transcript || transcript.scrollHeight - scroll - transcript.clientHeight < 40;
  const openTools = [...root.querySelectorAll<HTMLDetailsElement>('.transcript details[open]')].map(el => el.dataset.key);
  patch(root, next);
  const updated = root.querySelector<HTMLElement>('.transcript');
  if (updated) {
    for (const tool of updated.querySelectorAll<HTMLDetailsElement>('details')) tool.open = openTools.includes(tool.dataset.key);
    updated.scrollTop = follow ? updated.scrollHeight : scroll;
  }
  // Keep the time limit input across background refreshes.
  for (const field of document.querySelectorAll<HTMLInputElement>('form[data-run] input')) {
    if (field.name === 'minutes') {
      field.value = state.timeGrantMinutes;
      updateTimeTotal(field);
    }
  }
  for (const form of document.querySelectorAll<HTMLFormElement>('form[data-run]')) {
    form.setAttribute('aria-busy', String(submitting));
    if (submitting && form.dataset.run?.startsWith('setup-')) {
      const submit = form.querySelector('button[type=submit]');
      if (submit) submit.textContent = form.dataset.run === 'setup-review' ? 'Preparing review…' : 'Starting…';
    }
    for (const button of form.querySelectorAll<HTMLButtonElement>('button[type=submit]')) {
      button.disabled = submitting || (!state.canStart && (form.dataset.run?.startsWith('setup-') || form.dataset.run === 'account-save'))
        || (form.dataset.run === 'setup-review' && state.setupRequest !== null && !canReview(state.setupRequest)) || (form.dataset.run === 'grant-time'
        && (state.timeBudgets.get(current.attempt)?.grants.some(grant => grant.disposition === 'pending') ?? false));
    }
  }
}

function load(navigation = false, liveOnly = false): Promise<void> {
  refreshPending = true;
  pendingNavigation ||= navigation;
  pendingOverview ||= !liveOnly;
  if (navigation) {
    state.form = { error: '' };
    ++loadVersion;
    loadController.abort();
  }
  if (loadTask) return loadTask;
  if (document.hidden && !navigation) return Promise.resolve();
  loadTask = (async () => {
    while (refreshPending && (!document.hidden || pendingNavigation)) {
      const showLoading = pendingNavigation;
      const refreshOverview = pendingOverview;
      refreshPending = pendingNavigation = false;
      pendingOverview = false;
      const version = ++loadVersion;
      loadController = new AbortController();
      loading = true;
      state.readError = '';
      if (showLoading) render();
      try {
        await loadData(version, refreshOverview);
      } catch {
        if (version === loadVersion) state.readError = 'Could not load this page. Try again.';
      } finally {
        if (version === loadVersion) {
          loading = false;
          render();
        }
      }
    }
  })().finally(() => { loadTask = null; });
  return loadTask;
}

async function loadData(version: number, refreshOverview: boolean): Promise<void> {
  const current = route();
  if (refreshOverview && !current.key && !current.plans) {
    const references = await read<Awaited<ReturnType<typeof referenceRuns>>>('/api/reference-runs');
    if (references && version === loadVersion) { state.references = references; render(); }
  }
  if (!refreshOverview) {
    const keys = current.key ? [current.key] : [];
    await Promise.all(keys.map(async key => {
      const sheet = state.sheets.get(key);
      if (!sheet) return;
      const update = await read<CampaignLiveUpdate>(`/api/campaigns/${encodeURIComponent(key)}/live`);
      if (!update || version !== loadVersion) return;
      if (update.updatedAt !== sheet.updatedAt || update.status !== sheet.status) {
        void load(); // Evidence changed while a log refresh was in flight.
        return;
      }
      for (const stack of sheet.stacks) {
        const fresh = update.stacks.find(entry => entry.stack === stack.stack);
        for (const attempt of stack.attempts) {
          const live = fresh?.attempts.find(entry => entry.id === attempt.id);
          if (!live) continue;
          const { liveSpend, ...fields } = live;
          Object.assign(attempt, fields, { liveSpend: liveSpend ?? undefined });
        }
      }
    }));
    if (version !== loadVersion) return;
    if (current.tab === 'transcript') await readTranscript();
    else if (current.attempt && current.tab === 'log') await readLog(current);
    return;
  }
  if (current.accounts) {
    if (!state.csrfToken) {
      const session = await read<{ canStart: boolean; csrfToken: string }>('/api/session');
      if (version !== loadVersion) return;
      if (session) Object.assign(state, session);
    }
    const accounts = await read<AccountStatus[]>('/api/accounts');
    if (version !== loadVersion) return;
    if (accounts) state.accounts = accounts;
    else { state.accountError = state.readError; state.readError = ''; }
    render();
    return;
  }
  const setupRequest = current.newRun && !state.setup ? read<RunSetupCatalog>('/api/run-setup').then(catalog => {
    if (catalog && version === loadVersion) {
      state.setup = catalog;
      // With no model chosen, the first model whose account is ready, such as one just added.
      const request = state.setupRequest ?? tryRun(catalog, null);
      state.setupRequest = request?.agents.length === 0 ? { ...request, agents: initialRun(catalog, request.workload)?.agents ?? [] } : request;
      state.plansLoaded = true; render();
    }
  }) : null;
  const plansRequest = current.plans && !current.newRun ? read<DashboardPlan[]>('/api/plans').then(plans => {
    if (plans && version === loadVersion) {
      state.plans = plans;
      state.plansLoaded = true;
      render();
    }
  }) : null;
  if (!state.csrfToken && (current.key || current.plans)) {
    const session = await read<{ canStart: boolean; csrfToken: string }>('/api/session');
    if (version !== loadVersion) return;
    if (session) Object.assign(state, session);
  }
  if (!current.key && !current.plans && (refreshOverview || !state.csrfToken)) {
    const overview = await read<OverviewPage & { canStart: boolean;
      csrfToken: string; }>(`/api/overview?page=${current.page}`);
    if (version !== loadVersion) return;
    if (overview) Object.assign(state, { overview: overview.campaigns, overviewLoaded: true,
      overviewPage: overview, overviewQuery: String(current.page),
      canStart: overview.canStart, csrfToken: overview.csrfToken });
    render();
  }
  if (current.plans) {
    await Promise.all([plansRequest, setupRequest]);
    if (version !== loadVersion) return;
    render();
    return;
  }
  if (!current.key) return;
  const result = await read<CampaignSheet | { pendingJob: ReturnType<typeof readExecutionJob>; dispatchError: string | null }>(`/api/campaigns/${encodeURIComponent(current.key)}`);
  if (version !== loadVersion) return;
  if (result && 'pendingJob' in result) { state.pendingJobs.set(current.key, result); render(); return; }
  state.pendingJobs.delete(current.key);
  const sheet = result;
  if (sheet) state.sheets.set(current.key, sheet);
  render();
  if (sheet?.mode === 'dependency') {
    const progression = await read<CampaignProgression>(
      `/api/campaigns/${encodeURIComponent(current.key)}/progression`);
    if (version !== loadVersion) return;
    if (progression) state.progression.set(current.key, progression);
    render();
  }
  if (!current.attempt) return;
  const timeBudget = await read<ReturnType<typeof readCampaignTimeBudget>>(attemptUrl(current, 'time'));
  if (version !== loadVersion) return;
  if (timeBudget) {
    state.timeBudgets.set(current.attempt, timeBudget);
    if (timeBudget.grants.some(grant => grant.request.grantId === state.timeGrantIds.get(current.attempt)
      && grant.disposition !== 'pending')) state.timeGrantIds.delete(current.attempt);
  }
  if (current.tab === 'features') {
    const checks = await read<AttemptChecks>(attemptUrl(current, 'checks'));
    if (checks) state.checks.set(current.attempt, checks);
  } else if (current.tab === 'screenshots' || current.tab === 'files') {
    const evidence = await read<AttemptPackage>(attemptUrl(current, 'package'));
    if (evidence) state.evidence.set(current.attempt, evidence);
  } else if (current.tab === 'transcript') {
    await readTranscript();
  } else if (current.tab === 'log') {
    await readLog(current);
  }
  render();
}

// A message or a held secret from the Accounts page does not outlive it.
function leaveAccounts(): void {
  state.accountError = ''; state.accountConflict = null; state.pendingAccount = null;
}

function go(href: string): void {
  history.pushState(null, '', href);
  leaveAccounts();
  void load(true);
}

function stepTo(offset: number): void {
  const current = route();
  const progression = state.progression.get(current.key) ?? null;
  const sheet = state.sheets.get(current.key);
  if (!progression || !sheet) return;
  const total = replayTimeline(selectedProgression(progression, sheet,
    Math.min(current.model, Math.max(0, sheet.rows.length - 1)))).length;
  const next = Math.min(Math.max(0, current.step + offset), Math.max(0, total - 1));
  const url = new URL(location.href);
  url.searchParams.set('step', String(next));
  history.replaceState(null, '', `${url.pathname}${url.search}`);
  render();
}

function subscribe(): void {
  if (document.hidden || events) return;
  const source = events = new EventSource('/api/events');
  const changed = (event: MessageEvent<string>): void => {
    const current = route();
    const message = JSON.parse(event.data) as { key?: string; attemptId?: string };
    const ids = message.attemptId ? [message.attemptId]
      : state.sheets.get(message.key ?? '')?.stacks.flatMap(stack => stack.attempts.map(attempt => attempt.id)) ?? [];
    for (const id of ids) {
      // Keep the visible tab stable until its replacement data arrives.
      if (message.key === current.key && id === current.attempt) continue;
      state.checks.delete(id);
      state.evidence.delete(id);
    }
    if (current.plans || (current.key && message.key !== current.key)) return;
    if (current.attempt && message.attemptId && message.attemptId !== current.attempt) return;
    void load();
  };
  source.addEventListener('campaign', changed);
  source.addEventListener('reference', async () => {
    const current = route();
    if (!current.key && !current.plans && !document.hidden) {
      const references = await read<Awaited<ReturnType<typeof referenceRuns>>>('/api/reference-runs');
      if (references) { state.references = references; render(); }
    }
  });
  source.addEventListener('log', event => {
    const current = route();
    const message = JSON.parse((event as MessageEvent<string>).data) as { key: string };
    if (!current.plans && (!current.key || message.key === current.key)) void load(false, true);
  });
  source.addEventListener('open', () => {
    if (fallback) clearInterval(fallback);
    fallback = 0;
    void load();
  });
  // Recover missed campaign changes while the stream is down.
  source.addEventListener('error', () => {
    fallback ||= window.setInterval(() => void load(), FALLBACK_MS);
  });
}

let helpClose = 0;
for (const type of ['pointerover', 'focusin']) document.addEventListener(type, event => {
  if (!(event.target instanceof Element)) return;
  if (!event.target.closest('.metric-help, .metric-tooltip')) return;
  clearTimeout(helpClose);
  const trigger = event.target.closest<HTMLButtonElement>('.metric-help');
  trigger?.click();
});
for (const type of ['pointerout', 'focusout']) document.addEventListener(type, event => {
  if (!(event.target instanceof Element)
    || !event.target.closest('.metric-help, .metric-tooltip')) return;
  clearTimeout(helpClose);
  helpClose = window.setTimeout(() => {
    if (document.querySelector('.metric-help:hover, .metric-help:focus, .metric-tooltip:hover')) return;
    document.querySelector<HTMLElement>('.metric-tooltip:popover-open')?.hidePopover();
  }, 150);
});

document.addEventListener('click', event => {
  if (event.defaultPrevented || event.button !== 0 || event.metaKey || event.ctrlKey
    || event.shiftKey || event.altKey) return;
  if ((event.target as Element | null)?.closest('[data-retry]')) {
    void load(true);
    return;
  }
  const shot = (event.target as Element | null)?.closest<HTMLElement>('[data-shot]');
  if (shot) {
    const dialog = document.querySelector<HTMLDialogElement>('.lightbox');
    const image = dialog?.querySelector('img');
    if (!dialog || !image) return;
    image.src = shot.dataset.shot ?? '';
    image.alt = shot.dataset.shotName ?? '';
    dialog.showModal();
    return;
  }
  if (event.target instanceof HTMLDialogElement) event.target.close();
  const link = (event.target as Element | null)?.closest('a');
  const href = link?.getAttribute('href') ?? '';
  if (!href || href === '/checks' || href.startsWith('/api/') || !/^[/?]/.test(href)) return;
  event.preventDefault();
  go(href.startsWith('?') ? `${location.pathname}${href}` : href);
});

// Saves or removes an account. A secret is sent once and never kept in the page's state,
// except while the user decides whether to replace an account a running study uses.
async function sendAccount(path: string, payload: Record<string, unknown>): Promise<void> {
  if (submitting) return;
  submitting = true; state.accountError = ''; state.accountConflict = null; render();
  try {
    const response = await fetch(path, { method: 'POST',
      headers: { 'content-type': 'application/json', 'x-stack-bench-token': state.csrfToken },
      body: JSON.stringify(payload) });
    const result = await response.json().catch(() => ({}));
    if (response.status === 409) {
      state.pendingAccount = { path, payload };
      state.accountConflict = { provider: String(payload.provider), studies: result.studies ?? [] };
      return;
    }
    state.pendingAccount = null;
    if (!response.ok) {
      state.accountError = result.error ?? `Request failed (${response.status})`;
      if (response.status === 403) { state.csrfToken = ''; void load(); }
      return;
    }
    state.accounts = result as AccountStatus[];
    delete state.accountModes[payload.provider as AccountStatus['provider']];
    document.querySelector<HTMLFormElement>(`form[data-run="account-save"][data-provider="${String(payload.provider)}"]`)?.reset();
    // New study reads which models can run again, and keeps the models and stacks already chosen.
    state.setup = null; state.setupReview = null;
    if (state.setupRequest) state.setupRequest = { ...state.setupRequest, credentials: {} };
  } catch { state.accountError = 'Could not reach the dashboard. Check the account and try again.'; }
  finally { submitting = false; render(); }
}

// Controls require the browser token and same origin; the server re-reads the plan.
async function post(form: HTMLFormElement): Promise<void> {
  if (submitting) return;
  const current = route();
  const data = new FormData(form);
  const action = form.dataset.run;
  // A response belongs to this form, even if the user leaves before it arrives.
  const submittedForm = state.form = { error: '' };
  if (action === 'account-save') {
    const field = form.elements.namedItem('secret') as HTMLInputElement;
    const secret = field.type === 'file' ? await field.files?.[0]?.text() ?? '' : field.value;
    await sendAccount('/api/accounts', { provider: form.dataset.provider, mode: data.get('mode'), secret });
    return;
  }
  if (action === 'setup-review' || action === 'setup-start') {
    if (action === 'setup-review') state.setupRequest = readRunForm(form, state.setup!);
    submitting = true; render();
    try {
      const response = await fetch(action === 'setup-review' ? '/api/runs/prepare' : '/api/runs', {
        method: 'POST', headers: { 'content-type': 'application/json', 'x-stack-bench-token': state.csrfToken },
        body: JSON.stringify(action === 'setup-review' ? state.setupRequest
          : { request: state.setupReview!.request, reviewId: state.setupReview!.reviewId }),
      });
      const result = await response.json();
      if (state.form !== submittedForm) return;
      if (!response.ok) {
        submittedForm.error = result.error ?? `Request failed (${response.status})`;
        if (response.status === 403) { state.csrfToken = ''; void load(); }
        return;
      }
      if (action === 'setup-review') state.setupReview = result as RunSetupReview;
      else {
        state.setup = null; state.setupReview = null; state.setupRequest = null; state.setupMode = 'try';
        go(`/c/${encodeURIComponent(result.campaignKey)}`);
      }
    } catch { submittedForm.error = 'Could not confirm the request. Retry with the same setup; it cannot create a second job.'; }
    finally { submitting = false; render(); }
    return;
  }

  const resumeWithTime = action === 'grant-time' && form.dataset.resume === 'true';
  const existing = action === 'job-start' || action === 'job-cancel' || action === 'resume' || action === 'stop' || action === 'grant-time';
  if (!existing) return;
  // Retain the ID after an uncertain response, so retry cannot add time twice.
  if (action === 'grant-time' && !state.timeGrantIds.has(current.attempt)) {
    state.timeGrantIds.set(current.attempt, crypto.randomUUID());
  }
  const grantId = state.timeGrantIds.get(current.attempt);
  submitting = true;
  render();
  let timeAccepted = false;
  try {
    let response = await fetch(action === 'job-start' ? `/api/jobs/${current.key.slice(4)}/start` : action === 'job-cancel' ? `/api/jobs/${current.key.slice(4)}/cancel` : action === 'grant-time' ? attemptUrl(current, 'time') : `/api/campaigns/${encodeURIComponent(current.key)}/${action}`, {
      method: 'POST',
      headers: { 'content-type': 'application/json', 'x-stack-bench-token': state.csrfToken },
      body: JSON.stringify(action === 'grant-time' ? { grantId, minutes: Number(data.get('minutes')) }
        : action === 'stop' ? { owner: data.get('owner') }
        : {}),
    });
    if (response.ok && resumeWithTime) {
      timeAccepted = true;
      response = await fetch(`/api/campaigns/${encodeURIComponent(current.key)}/resume`, {
        method: 'POST', headers: { 'content-type': 'application/json', 'x-stack-bench-token': state.csrfToken }, body: '{}',
      });
    }
    if (response.ok) {
      return void load();
    }
    const failure = await response.json().catch(() => ({})) as { error?: string };
    if (response.status === 403) { state.csrfToken = ''; void load(); }
    submittedForm.error =
      (timeAccepted ? 'Time was added, but resume failed. ' : '')
      + (failure.error || `Request failed (HTTP ${response.status}). Check the study status before retrying.`);
  } catch {
    submittedForm.error = (timeAccepted ? 'Time was added. Could not confirm resume. ' : 'Could not confirm the request. ')
      + 'Check the study status before retrying.';
  } finally {
    submitting = false;
    render();
  }
}

document.addEventListener('submit', event => {
  const form = event.target;
  if (!(form instanceof HTMLFormElement) || !form.dataset.run) return;
  event.preventDefault();
  void post(form);
});

// Keep typed settings across background refreshes.
document.addEventListener('input', event => {
  const field = event.target as HTMLInputElement;
  if (field.form?.dataset.run === 'account-save') {
    // Replace anyway sends what was refused, so it goes once the form changes.
    const stale = state.pendingAccount !== null;
    state.pendingAccount = null; state.accountConflict = null;
    if (field.name === 'mode') {
      state.accountModes[field.form.dataset.provider as AccountStatus['provider']] = field.value as 'api-key' | 'subscription-token';
    }
    if (stale || field.name === 'mode') render();
    return;
  }
  if (field.form?.dataset.run === 'setup-review') {
    if (field.name === 'workload') { state.setupRequest = initialRun(state.setup!, field.value); render(); return; }
    const request = state.setupRequest = readRunForm(field.form, state.setup!);
    if (field.name === 'level') render();
    else field.form.querySelector<HTMLButtonElement>('button[type="submit"]')!.disabled = submitting || !state.canStart || !canReview(request);
    return;
  }

  if (field.name === 'minutes') {
    state.timeGrantMinutes = field.value;
    updateTimeTotal(field);
  }

});

document.addEventListener('keydown', event => {
  if (route().view !== 'replay') return;
  if (event.target instanceof Element
    && event.target.closest('input, textarea, select, button, summary, [contenteditable]')) return;
  if (event.key === 'ArrowRight') stepTo(1);
  else if (event.key === 'ArrowLeft') stepTo(-1);
  else if (event.key === ' ') {
    event.preventDefault();
    if (playing) {
      clearInterval(playing);
      playing = 0;
    } else playing = window.setInterval(() => stepTo(1), 600);
    return;
  } else return;
  if (playing) {
    clearInterval(playing);
    playing = 0;
  }
});

window.setInterval(() => {
  for (const clock of document.querySelectorAll<HTMLElement>('[data-started-at]')) {
    clock.textContent = elapsed(clock.dataset.startedAt ?? null, null);
  }
}, 1000);
window.addEventListener('popstate', () => { leaveAccounts(); void load(true); });
document.addEventListener('visibilitychange', () => {
  if (document.hidden) {
    // Hidden tabs must not consume the browser's limited HTTP connections.
    events?.close();
    events = null;
    clearInterval(fallback);
    fallback = 0;
  } else {
    subscribe();
    void load();
  }
});
subscribe();
void load(true);

let transcriptLoading = false;
let transcriptReload = false;
async function readTranscript(force = false): Promise<void> {
  const current = route();
  if (document.hidden || current.tab !== 'transcript' || !current.attempt) return;
  if (transcriptLoading) { transcriptReload ||= force; return; }
  if (state.transcript.attempt !== current.attempt) state.transcript = {
    attempt: current.attempt, session: '', before: undefined, page: null };
  const pane = document.querySelector<HTMLElement>('.transcript');
  if (!force && state.transcript.page && pane
    && pane.scrollHeight - pane.scrollTop - pane.clientHeight >= 40) return;
  const selected = state.transcript;
  transcriptLoading = true;
  try {
    const query = new URLSearchParams({ session: selected.session });
    if (selected.before !== undefined) query.set('before', String(selected.before));
    const page = await read<TranscriptPage>(attemptUrl(current, `transcript?${query}`));
    if (page && state.transcript === selected) selected.page = page;
  } finally {
    transcriptLoading = false;
    if (transcriptReload) {
      transcriptReload = false;
      await readTranscript(true);
    }
  }
}
setInterval(() => {
  if (document.hidden) return;
  const current = route();
  if (current.plans) return;
  if (current.key && state.sheets.get(current.key)?.status === 'running') {
    void load(false, true);
  } else if (current.tab === 'transcript' && state.transcript.before === undefined) {
    void readTranscript().then(render);
  }
}, 5000);
document.addEventListener('change', event => {
  const target = event.target;
  if (target instanceof HTMLSelectElement && target.matches('[data-transcript-session]')) {
    state.transcript = { ...state.transcript, session: target.value, before: undefined };
    void readTranscript(true).then(render);
  }
});
document.addEventListener('click', event => {
  const target = event.target instanceof Element ? event.target.closest<HTMLElement>('[data-transcript-before], [data-transcript-latest]') : null;
  if (!target) return;
  state.transcript = { ...state.transcript,
    session: state.transcript.page?.session ?? '',
    before: target.hasAttribute('data-transcript-before') ? Number(target.dataset.transcriptBefore) : undefined };
  void readTranscript(true).then(() => {
    render();
    const pane = document.querySelector<HTMLElement>('.transcript');
    if (pane && target.hasAttribute('data-transcript-latest')) pane.scrollTop = pane.scrollHeight;
  });
});

document.addEventListener('click', event => {
  if (event.target instanceof Element && event.target.closest('[data-setup-edit]')) {
    state.setupReview = null; state.form.error = ''; render();
  }
  const remove = event.target instanceof Element ? event.target.closest<HTMLElement>('[data-account-remove]') : null;
  if (remove) void sendAccount('/api/accounts/remove', { provider: remove.dataset.accountRemove });
  const replace = event.target instanceof Element ? event.target.closest<HTMLElement>('[data-account-replace]') : null;
  if (replace && state.pendingAccount) {
    const { path, payload } = state.pendingAccount;
    void sendAccount(path, { ...payload, replace: true });
  }
  const mode = event.target instanceof Element ? event.target.closest<HTMLElement>('[data-setup-mode]') : null;
  const form = document.querySelector<HTMLFormElement>('form[data-run="setup-review"]');
  if (mode && form && state.setup) {
    state.setupRequest = readRunForm(form, state.setup);
    const from = state.setupMode;
    state.setupMode = mode.dataset.setupMode as SetupMode;
    if (state.setupMode === 'try') state.setupRequest = tryRun(state.setup, state.setupRequest);
    if (state.setupMode === 'leaderboard') state.setupRequest = leaderboardRun(state.setup, state.setupRequest, from !== 'try');
    state.form.error = ''; render();
  }
});

document.addEventListener('click', event => {
  const button = event.target instanceof Element
    ? event.target.closest<HTMLButtonElement>('[data-model-discovery]') : null;
  const form = button?.closest<HTMLFormElement>('form[data-run="setup-review"]');
  if (!button || !form) return;
  const adapter = button.dataset.modelDiscovery!;
  const profile = form.querySelector<HTMLSelectElement>(`select[name="credential-${adapter}"]`)?.value;
  const status = form.querySelector<HTMLElement>(`[data-model-discovery-status="${adapter}"]`);
  const list = form.querySelector<HTMLDataListElement>(`#models-${adapter}`);
  if (!status || !list) return;
  button.disabled = true;
  status.textContent = 'Loading…';
  const query = new URLSearchParams({ adapter, ...(profile ? { profile } : {}) });
  void fetch(`/api/run-setup/models?${query}`, { headers: { 'x-stack-bench-token': state.csrfToken },
    signal: AbortSignal.timeout(30_000) })
    .then(async response => {
      const result = await response.json() as { models?: Array<{ id: string }>; error?: string };
      if (!response.ok || !result.models) throw new Error(result.error ?? 'Model list is unavailable');
      list.replaceChildren(...result.models.map(model => {
        const option = document.createElement('option'); option.value = model.id; return option;
      }));
      status.textContent = `${result.models.length} models listed. Select one, then record its pricing.`;
    }).catch(error => { status.textContent = error instanceof Error ? error.message : 'Model list is unavailable'; })
    .finally(() => { button.disabled = false; });
});
