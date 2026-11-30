import { existsSync, readdirSync } from 'node:fs';
import { basename, join, resolve } from 'node:path';
import type { CompiledCampaignPlan } from '../src/campaigns/campaign-compiler.js';
import { ARTIFACT_FILE } from '../src/evidence/artifacts.js';
import { CAMPAIGN_FILE } from '../src/campaigns/campaign-path.js';
import { inspectCampaignAttempt } from '../src/campaigns/campaign-inspection.js';
import { campaignLockIsActive } from '../src/campaigns/campaign-lock.js';
import { compareCampaign } from './public/metrics.js';
import { errorMessage } from '../src/values.js';
import { campaignFingerprint, controllerInterrupted, dashboardCampaignState, percentage }
  from './dashboard-campaign-files.js';
import type { InspectedAttempt, ViewOptions } from './dashboard-campaign-files.js';

export interface OverviewCampaign {
  key: string;
  id: string;
  title: string;
  status: string;
  mode: string;
  levels: number[];
  repetitions: number;
  updatedAt: string | null;
  // The mode's official score per stack, as a percentage; null until a stack
  // has a comparable result.
  scores: Record<string, number | null>;
  attempts: { total: number; running: number; completed: number };
}

export interface UnreadableOverviewCampaign {
  key: string;
  id: string;
  title: string;
  status: 'unreadable';
  error: string;
}

export type OverviewEntry = OverviewCampaign | UnreadableOverviewCampaign;

const overviewCache = new Map<string, {
  fingerprint: string;
  plan: CompiledCampaignPlan;
  campaign: OverviewCampaign;
}>();

function overviewCampaign(directory: string): {
  plan: CompiledCampaignPlan;
  campaign: OverviewCampaign;
} {
  const { plan, state } = dashboardCampaignState(directory);
  // Only completed attempts can contribute to these scores. Live details and
  // excluded evidence are read when their campaign is opened.
  const attempts = state.attempts.filter(attempt => attempt.status === 'completed').map(attempt =>
    inspectCampaignAttempt(plan, attempt, directory));
  const comparison = compareCampaign<InspectedAttempt>({ attempts });
  const scores = Object.fromEntries(plan.stacks.map(stack =>
    [stack.id, percentage(comparison.rows.find(row => row.stack === stack.id)?.final ?? null)]));
  return {
    plan,
    campaign: {
      key: basename(resolve(directory)),
      id: plan.id,
      title: plan.title,
      status: state.status,
      mode: plan.definition.mode?.id ?? 'sequential',
      levels: plan.definition.levels,
      repetitions: plan.definition.repetitions,
      // Current qualification is checked on the campaign sheet. Listing old
      // runs must not recompile today's qualification for every history row.
      updatedAt: state.updatedAt,
      scores,
      attempts: { total: state.summary.total, running: state.summary.running,
        completed: state.summary.completed },
    },
  };
}

function withInterruption(campaign: OverviewCampaign, interrupted: boolean): OverviewCampaign {
  if (!interrupted) return campaign;
  return { ...campaign, status: 'attention-required',
    attempts: { ...campaign.attempts, running: 0 } };
}

// Summaries only: no attempt list, no log, no plan. The fingerprint covers a
// running campaign too, so a poll that finds nothing changed costs one stat
// per evidence file instead of a full replay.
export function overviewSummary(campaignsRoot: string,
  { controllerActive = campaignLockIsActive, keys }: ViewOptions & { keys?: readonly string[] } = {}): OverviewEntry[] {
  if (!existsSync(campaignsRoot)) return [];
  const campaigns: OverviewEntry[] = [];
  for (const entry of readdirSync(campaignsRoot, { withFileTypes: true })) {
    if (!entry.isDirectory()) continue;
    if (keys && !keys.includes(entry.name)) continue;
    const directory = join(campaignsRoot, entry.name);
    if (!existsSync(join(directory, CAMPAIGN_FILE.state))
      || !existsSync(join(directory, CAMPAIGN_FILE.plan))) continue;
    try {
      const fingerprint = campaignFingerprint(directory,
        [CAMPAIGN_FILE.plan, CAMPAIGN_FILE.state], [ARTIFACT_FILE.run]);
      const cached = overviewCache.get(directory);
      const fresh = cached?.fingerprint === fingerprint
        ? { plan: cached.plan, campaign: cached.campaign } : overviewCampaign(directory);
      overviewCache.set(directory, { fingerprint, ...fresh });
      campaigns.push(withInterruption(fresh.campaign, controllerInterrupted(controllerActive,
        directory, fresh.plan, fresh.campaign.status)));
    } catch (error) {
      campaigns.push({ key: entry.name, id: entry.name, title: entry.name,
        status: 'unreadable', error: errorMessage(error) });
    }
  }
  return campaigns.sort((left, right) =>
    String('updatedAt' in right ? right.updatedAt ?? '' : '')
      .localeCompare(String('updatedAt' in left ? left.updatedAt ?? '' : '')));
}

export type CampaignFilter = 'all' | 'attention' | 'completed' | 'ready';

export function overviewPage(campaignsRoot: string, requestedPage = 1,
  filter: CampaignFilter = 'all', options: ViewOptions = {}) {
  const index: Array<{ key: string; status: string; updatedAt: string }> = [];
  for (const entry of existsSync(campaignsRoot) ? readdirSync(campaignsRoot, { withFileTypes: true }) : []) {
    if (!entry.isDirectory()) continue;
    const directory = join(campaignsRoot, entry.name);
    if (!existsSync(join(directory, CAMPAIGN_FILE.plan)) || !existsSync(join(directory, CAMPAIGN_FILE.state))) continue;
    try {
      const { plan, state } = dashboardCampaignState(directory);
      const interrupted = controllerInterrupted(options.controllerActive ?? campaignLockIsActive, directory, plan, state.status);
      index.push({ key: entry.name, status: interrupted ? 'attention-required' : state.status, updatedAt: state.updatedAt });
    } catch { index.push({ key: entry.name, status: 'unreadable', updatedAt: '' }); }
  }
  index.sort((a, b) => b.updatedAt.localeCompare(a.updatedAt) || a.key.localeCompare(b.key));
  const matches = (status: string, selection: CampaignFilter): boolean => selection === 'all'
    || (selection === 'attention' ? ['attention-required', 'unreadable'].includes(status)
      : status === (selection === 'ready' ? 'prepared' : 'completed'));
  const counts = Object.fromEntries((['all', 'attention', 'completed', 'ready'] as const)
    .map(selection => [selection, index.filter(item => matches(item.status, selection)).length])) as Record<CampaignFilter, number>;
  const selected = index.filter(item => matches(item.status, filter));
  const pageSize = 20;
  const pages = Math.max(1, Math.ceil(selected.length / pageSize));
  const page = Math.min(Math.max(1, requestedPage), pages);
  const keys = selected.slice((page - 1) * pageSize, page * pageSize).map(item => item.key);
  const summaries = new Map(overviewSummary(campaignsRoot, { ...options, keys }).map(item => [item.key, item]));
  return { campaigns: keys.map(key => summaries.get(key)!).filter(Boolean), page, pages,
    total: selected.length, pageSize, counts };
}

export type OverviewPage = ReturnType<typeof overviewPage>;
