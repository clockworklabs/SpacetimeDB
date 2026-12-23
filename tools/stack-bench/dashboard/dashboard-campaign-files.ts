import { existsSync, readdirSync, statSync } from 'node:fs';
import { join, resolve } from 'node:path';
import type { CompiledCampaignPlan } from '../src/campaigns/campaign-compiler.js';
import { CAMPAIGN_FILE } from '../src/campaigns/campaign-path.js';
import { inspectCampaignAttempt } from '../src/campaigns/campaign-inspection.js';
import { readCampaignState } from '../src/campaigns/campaign-scheduler.js';
import { contained } from './dashboard-model.js';

const CAMPAIGN_KEY = /^[a-z0-9][a-z0-9.-]*$/;
export const GRADE_DIRECTORY = /^(?:first-build-l(\d+)-grading|l(\d+)-fix(\d+)-grading|grading)$/i;
export const PROGRESSION_ATTEMPT = /^attempt-(\d+)$/i;
export const LOG_FILE = 'process.stdout.log';

type ControllerActive = (directory: string, campaign: CompiledCampaignPlan) => boolean;
export type InspectedAttempt = ReturnType<typeof inspectCampaignAttempt>;

export interface ViewOptions {
  controllerActive?: ControllerActive;
}

export function percentage(value: number | null | undefined): number | null {
  return value == null ? null : Math.round(value * 1000) / 10;
}

export function campaignDirectory(resultsRoot: string, key: string): string {
  if (!CAMPAIGN_KEY.test(key)) throw new Error('campaign key is invalid');
  return contained(join(resolve(resultsRoot), 'campaigns'), key, 'campaign');
}

function fileFingerprint(path: string): string | null {
  if (!existsSync(path)) return null;
  const stat = statSync(path);
  return `${stat.size}:${stat.mtimeMs}`;
}

const campaignStateCache = new Map<string, {
  fingerprint: string;
  value: ReturnType<typeof readCampaignState>;
}>();

// Share frozen plan/state validation across dashboard resources. Execution
// evidence and controller liveness keep their own freshness checks.
export function dashboardCampaignState(directory: string): ReturnType<typeof readCampaignState> {
  const fingerprint = [CAMPAIGN_FILE.plan, CAMPAIGN_FILE.state]
    .map(file => fileFingerprint(join(directory, file))).join('|');
  const cached = campaignStateCache.get(directory);
  if (cached?.fingerprint === fingerprint) return cached.value;
  const value = readCampaignState(directory, { requireCurrentInputs: false });
  campaignStateCache.set(directory, { fingerprint, value });
  return value;
}

// Every file whose change can move a number in the view, and nothing else: a
// running campaign that has written nothing since the last read is unchanged.
function executionFingerprints(directory: string, files: readonly string[]): string[] {
  const attemptsRoot = join(directory, 'attempts');
  if (!existsSync(attemptsRoot)) return [];
  const parts: string[] = [];
  for (const attempt of readdirSync(attemptsRoot, { withFileTypes: true })) {
    if (!attempt.isDirectory()) continue;
    const attemptDirectory = join(attemptsRoot, attempt.name);
    for (const execution of readdirSync(attemptDirectory, { withFileTypes: true })) {
      if (!execution.isDirectory()) continue;
      for (const file of files) {
        const stamp = fileFingerprint(join(attemptDirectory, execution.name, file));
        if (stamp) parts.push(`${attempt.name}/${execution.name}/${file}:${stamp}`);
      }
    }
  }
  return parts.sort();
}

export function campaignFingerprint(directory: string, files: readonly string[],
  executionFiles: readonly string[]): string {
  return [...files.map(file => `${file}:${fileFingerprint(join(directory, file)) ?? 'missing'}`),
    ...executionFingerprints(directory, executionFiles)].join('|');
}

// Liveness is one more fact about a running campaign, not a condition of
// reading it: the read-only host view has no Docker socket to ask.
export function controllerInterrupted(probe: ControllerActive, directory: string,
  plan: CompiledCampaignPlan, status: string): boolean {
  if (status !== 'running') return false;
  try { return !probe(directory, plan); } catch { return false; }
}
