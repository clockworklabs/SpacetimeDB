import { existsSync, readdirSync } from 'node:fs';
import { basename, join, resolve } from 'node:path';
import type { CompiledCampaignPlan } from '../src/campaigns/campaign-compiler.js';
import { CAMPAIGN_FILE } from '../src/campaigns/campaign-path.js';
import { inspectCampaignAttempt } from '../src/campaigns/campaign-inspection.js';
import { campaignLockIsActive } from '../src/campaigns/campaign-lock.js';
import { executionSpend } from '../src/campaigns/campaign-report.js';
import { ARTIFACT_FILE } from '../src/evidence/artifacts.js';
import { errorMessage } from '../src/values.js';
import { leaderboardRun, sheetRows, type CampaignSheet } from './dashboard-campaign-sheet.js';
import { campaignFingerprint, controllerInterrupted, dashboardCampaignState, type ViewOptions }
  from './dashboard-campaign-files.js';
import { boardCellFor } from './public/metrics.js';

export interface OverviewCampaign {
  key: string;
  title: string;
  status: string;
  createdAt: string;
  models: number;
  stacks: number;
  // The best model-on-stack score in the batch, from 0 to 1, scored as on the batch page.
  best: number | null;
  cost: CampaignSheet['spend'];
}

export interface UnreadableOverviewCampaign {
  key: string;
  title: string;
  status: 'unreadable';
  error: string;
}

export type OverviewEntry = OverviewCampaign | UnreadableOverviewCampaign;

const overviewCache = new Map<string, { fingerprint: string; plan: CompiledCampaignPlan; campaign: OverviewCampaign }>();

// No logs and no grading qualification: those are read when the batch is opened.
function overviewCampaign(directory: string): { plan: CompiledCampaignPlan; campaign: OverviewCampaign } {
  const { plan, state } = dashboardCampaignState(directory);
  const { rows, index } = sheetRows(plan);
  const inspected = state.attempts.map(attempt => inspectCampaignAttempt(plan, attempt, directory));
  const runs = inspected.map(attempt => ({ stack: attempt.stack, ...leaderboardRun(plan, attempt, index) }));
  const scores = rows.flatMap((_, row) => plan.stacks.flatMap(stack =>
    boardCellFor(runs.filter(run => run.stack === stack.id), row)?.score ?? []));
  return { plan, campaign: { key: basename(resolve(directory)), title: plan.title, status: state.status,
    createdAt: state.createdAt, models: new Set(plan.agents.map(agent => agent.model)).size, stacks: plan.stacks.length,
    best: scores.length ? Math.max(...scores) : null,
    cost: executionSpend(inspected.map(attempt => ({ cost: attempt.spend, knownCostUsd: attempt.spend.knownCostUsd }))) } };
}

// Unchanged evidence is not read again. A controller that stopped mid-batch needs attention.
function cachedOverviewCampaign(directory: string, options: ViewOptions): OverviewCampaign {
  const fingerprint = campaignFingerprint(directory, [CAMPAIGN_FILE.plan, CAMPAIGN_FILE.state], [ARTIFACT_FILE.run]);
  const cached = overviewCache.get(directory);
  const fresh = cached?.fingerprint === fingerprint ? cached : { fingerprint, ...overviewCampaign(directory) };
  overviewCache.set(directory, fresh);
  return controllerInterrupted(options.controllerActive ?? campaignLockIsActive, directory, fresh.plan, fresh.campaign.status)
    ? { ...fresh.campaign, status: 'attention-required' } : fresh.campaign;
}

// Newest first, twenty to a page. Only the batches on the page are read.
export function overviewPage(resultsRoot: string, requestedPage = 1, options: ViewOptions = {}) {
  const campaignsRoot = join(resultsRoot, 'campaigns');
  const index: Array<{ key: string; createdAt: string }> = [];
  for (const entry of existsSync(campaignsRoot) ? readdirSync(campaignsRoot, { withFileTypes: true }) : []) {
    if (!entry.isDirectory()) continue;
    const directory = join(campaignsRoot, entry.name);
    if (!existsSync(join(directory, CAMPAIGN_FILE.plan)) || !existsSync(join(directory, CAMPAIGN_FILE.state))) continue;
    try { index.push({ key: entry.name, createdAt: dashboardCampaignState(directory).state.createdAt }); }
    catch { index.push({ key: entry.name, createdAt: '' }); }
  }
  index.sort((a, b) => b.createdAt.localeCompare(a.createdAt) || a.key.localeCompare(b.key));
  const pageSize = 20;
  const pages = Math.max(1, Math.ceil(index.length / pageSize));
  const page = Math.min(Math.max(1, requestedPage), pages);
  const campaigns = index.slice((page - 1) * pageSize, page * pageSize).map(({ key }): OverviewEntry => {
    try { return cachedOverviewCampaign(join(campaignsRoot, key), options); }
    catch (error) { return { key, title: key, status: 'unreadable', error: errorMessage(error) }; }
  });
  return { campaigns, page, pages, total: index.length, pageSize };
}

export type OverviewPage = ReturnType<typeof overviewPage>;
