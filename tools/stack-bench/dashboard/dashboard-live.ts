import { liveCostTotal, liveTranscriptCost } from './dashboard-live-cost.js';
import { existsSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { contained, parseRunProgress, readTextTail } from './dashboard-model.js';
import { attemptStalling } from './public/metrics.js';
import { LOG_FILE, campaignDirectory, dashboardCampaignState } from './dashboard-campaign-files.js';
import type { ViewOptions } from './dashboard-campaign-files.js';
import { campaignSheet } from './dashboard-campaign-sheet.js';
import type { CampaignSheet } from './dashboard-campaign-sheet.js';
import { campaignProgression } from './dashboard-progression.js';
import type { CampaignProgression } from './dashboard-progression.js';

type LiveCosts = Map<string, Awaited<ReturnType<typeof liveTranscriptCost>>>;
const liveCampaignCache = new Map<string, { at: number; pending: boolean; value: LiveCosts }>();

function campaignLiveCosts(resultsRoot: string, key: string) {
  const directory = campaignDirectory(resultsRoot, key);
  const cached = liveCampaignCache.get(directory);
  if (cached && (cached.pending || Date.now() - cached.at < 5000)) return cached.value;
  const { state } = dashboardCampaignState(directory);
  const entry = { at: Date.now(), pending: true, value: cached?.value ?? new Map() as LiveCosts };
  const refresh = async () => {
    const costs = new Map<string, Awaited<ReturnType<typeof liveTranscriptCost>>>();
    await Promise.all(state.attempts.map(async attempt => {
      const execution = attempt.executions.at(-1);
      // Restored executions can carry older transcript history. Keep their saved
      // receipts until response identities are available across that boundary.
      if (attempt.status !== 'running' || attempt.executions.length !== 1 || !execution?.startedAt
        || !['claude-code', 'codex'].includes(attempt.plan.agentAdapter)) return;
      try {
        costs.set(attempt.plan.id, await liveTranscriptCost(contained(directory, execution.output, 'campaign execution'),
          attempt.plan.agentAdapter, attempt.plan.pricing.rates, attempt.plan.model, execution.startedAt));
      } catch { /* Missing, conflicting, or unpriced usage leaves saved receipts visible. */ }
    }));
    entry.value = costs;
  };
  if (liveCampaignCache.size >= 32) liveCampaignCache.delete(liveCampaignCache.keys().next().value!);
  liveCampaignCache.set(directory, entry);
  void refresh().catch(() => { entry.value = new Map(); }).finally(() => {
    entry.pending = false;
    entry.at = Date.now();
  });
  return entry.value;
}

export function campaignLiveSheet(resultsRoot: string, key: string, options: ViewOptions = {}): CampaignSheet {
  const sheet = structuredClone(campaignSheet(resultsRoot, key, options));
  const live = campaignLiveCosts(resultsRoot, key);
  const directory = campaignDirectory(resultsRoot, key);
  const { state } = dashboardCampaignState(directory);
  for (const stack of sheet.stacks) {
    for (const attempt of stack.attempts) {
      const execution = state.attempts.find(entry => entry.plan.id === attempt.id)?.executions.at(-1);
      if (execution) {
        const path = join(contained(directory, execution.output, 'campaign execution'), LOG_FILE);
        if (existsSync(path)) {
          const updatedAt = new Date(statSync(path).mtimeMs).toISOString();
          if (attempt.logUpdatedAt !== updatedAt) {
            attempt.logUpdatedAt = updatedAt;
            const progress = parseRunProgress(readTextTail(path), { repairs: attempt.repairs.budget,
              running: attempt.status === 'running', status: attempt.status, dependency: sheet.mode === 'dependency' });
            if (attempt.status === 'running' && !attempt.paused) attempt.phase = progress.phase;
            attempt.climb = progress.series;
          }
        }
      }
      if (attempt.status !== 'running') continue;
      const snapshot = live.get(attempt.id);
      if (snapshot?.activityUpdatedAt) {
        attempt.activityUpdatedAt = snapshot.activityUpdatedAt;
        attempt.stalling = attemptStalling(attempt);
      }
      const total = snapshot?.costs.at(-1)?.costUsd;
      attempt.liveSpend = liveCostTotal(attempt.status, total, attempt.spend.costUsd);
    }
    if (stack.attempts.some(attempt => attempt.liveSpend !== undefined)
      && stack.attempts.every(attempt => attempt.liveSpend !== undefined || attempt.spend.status === 'exact')) {
      stack.liveSpend = stack.attempts.reduce((sum, attempt) => sum + (attempt.liveSpend ?? attempt.spend.costUsd!), 0);
    }
  }
  return sheet;
}

// Transcript and log updates do not need another graph replay or evidence payload.
export function campaignLiveUpdate(resultsRoot: string, key: string, options: ViewOptions = {}) {
  const sheet = campaignLiveSheet(resultsRoot, key, options);
  const live = campaignLiveCosts(resultsRoot, key);
  return { updatedAt: sheet.updatedAt, status: sheet.status, stacks: sheet.stacks.map(stack => ({
    stack: stack.stack, liveSpend: stack.liveSpend ?? null,
    attempts: stack.attempts.filter(attempt => attempt.executionStartedAt !== null).map(attempt => ({
      id: attempt.id, phase: attempt.phase, logUpdatedAt: attempt.logUpdatedAt,
      activityUpdatedAt: attempt.activityUpdatedAt ?? null, stalling: attempt.stalling,
      climb: attempt.climb, liveSpend: attempt.liveSpend ?? null,
      liveCosts: attempt.liveSpend === undefined ? [] : live.get(attempt.id)?.costs ?? [],
    })),
  })) };
}
export type CampaignLiveUpdate = ReturnType<typeof campaignLiveUpdate>;

export function campaignLiveProgression(resultsRoot: string, key: string): CampaignProgression | null {
  const progression = structuredClone(campaignProgression(resultsRoot, key));
  if (!progression) return null;
  const live = campaignLiveCosts(resultsRoot, key);
  const sheet = campaignSheet(resultsRoot, key);
  const running = new Set(sheet.stacks.flatMap(stack =>
    stack.attempts.filter(attempt => attempt.status === 'running').map(attempt => attempt.id)));
  for (const stack of sheet.stacks) for (const attempt of stack.attempts) {
    const snapshot = live.get(attempt.id);
    if (running.has(attempt.id) && snapshot?.costs.length
      && !progression.stacks.some(track => track.attemptId === attempt.id)) {
      progression.stacks.push({ stack: stack.stack, attemptId: attempt.id,
        updatedAt: snapshot.activityUpdatedAt ?? sheet.updatedAt, steps: [], costs: [] });
    }
  }
  for (const track of progression.stacks) {
    if (!running.has(track.attemptId)) continue;
    const snapshot = live.get(track.attemptId);
    if (snapshot?.costs.length && liveCostTotal('running', snapshot.costs.at(-1)!.costUsd,
      track.costs?.at(-1)?.cost.costUsd ?? null) !== undefined) {
      track.liveCosts = snapshot.costs;
    }
  }
  return progression;
}
