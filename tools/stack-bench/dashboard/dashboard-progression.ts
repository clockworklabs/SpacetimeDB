import { existsSync, statSync } from 'node:fs';
import { basename, join, resolve } from 'node:path';
import type { DependencyPromptSelection, DependencyState } from '../src/progression/dependency-mode.js';
import type { ProgressionState } from '../src/progression/progression-state.js';
import { ARTIFACT_FILE } from '../src/evidence/artifacts.js';
import { CAMPAIGN_FILE } from '../src/campaigns/campaign-path.js';
import { campaignProgressionOwner } from '../src/campaigns/campaign-compiler.js';
import { compileProgressionInput, dependencyRuntimeDefinition }
  from '../src/progression/progression-definition.js';
import { progressionEngine } from '../src/progression/progression-engine.js';
import { readProgressionState } from '../src/progression/progression-state.js';
import { contained } from './dashboard-model.js';
import { campaignDirectory, campaignFingerprint, dashboardCampaignState }
  from './dashboard-campaign-files.js';

export interface ProgressionCatalogNode {
  id: string;
  title: string;
  questline: string;
  depth: number;
  dependencies: string[];
}

export interface ProgressionStep {
  sequence: number;
  action: 'build' | 'repair' | 'grant';
  targets: string[];
  // Node status after the event, index-aligned with `nodes`.
  statuses: string[];
  score: number | null;
  repairs: number;
}

export interface ProgressionTrack {
  stack: string;
  attemptId: string;
  updatedAt: string;
  steps: ProgressionStep[];
}

export interface CampaignProgression {
  key: string;
  depths: number[];
  questlines: Array<{ id: string; title: string; nodes: string[] }>;
  nodes: ProgressionCatalogNode[];
  stacks: ProgressionTrack[];
}

function progressionSnapshot(state: ProgressionState, nodeIds: readonly string[]): {
  statuses: string[];
  score: number | null;
  repairs: number;
} {
  // Passed points over selected points: the same measure as the weighted score.
  const score = progressionEngine.score(state).uniqueChecks.percentage;
  return {
    statuses: nodeIds.map(id => state.nodes[id]?.status ?? 'locked'),
    score: score == null ? null : Math.round(score * 10) / 10,
    repairs: state.attempts.filter(attempt => attempt.repair !== undefined).length,
  };
}

function progressionSteps(state: DependencyState, nodeIds: readonly string[]): ProgressionStep[] {
  let replay = progressionEngine.initialize(state.definition);
  return state.events.map(event => {
    const action = progressionEngine.nextAction(replay);
    if (event.type === 'repairs-granted') {
      replay = progressionEngine.grantRepairs(replay, event.grant);
      return { sequence: event.sequence, action: 'grant' as const,
        targets: [...event.grant.nodeIds], ...progressionSnapshot(replay, nodeIds) };
    }
    const targets = action.type === 'terminal'
      ? [] : [...(action.prompt as DependencyPromptSelection).nodeIds];
    const repair = action.type === 'repair';
    replay = progressionEngine.recordResult(replay, event.result);
    return { sequence: event.sequence, action: repair ? 'repair' as const : 'build' as const,
      targets, ...progressionSnapshot(replay, nodeIds) };
  });
}

const progressionCache = new Map<string, { fingerprint: string; view: CampaignProgression }>();

// The catalog subgraph the campaign runs, plus one node-status snapshot per
// progression event: the graph and its replay come from the same read.
export function campaignProgression(resultsRoot: string, key: string): CampaignProgression | null {
  const directory = campaignDirectory(resultsRoot, key);
  const { plan, state } = dashboardCampaignState(directory);
  if (plan.definition.mode?.id !== 'dependency' || !plan.featureCatalog
    || !plan.dependencyPolicy) return null;
  const fingerprint = campaignFingerprint(directory, [CAMPAIGN_FILE.plan, CAMPAIGN_FILE.state],
    [ARTIFACT_FILE.progressionState]);
  const cached = progressionCache.get(directory);
  if (cached?.fingerprint === fingerprint) return cached.view;
  const progression = compileProgressionInput(dependencyRuntimeDefinition(
    plan.featureCatalog, plan.dependencyPolicy));
  const definition = progression.definition;
  const nodeIds = definition.nodes.map(node => node.id);
  const owned = new Set(nodeIds);
  const stacks: ProgressionTrack[] = [];
  for (const attempt of state.attempts) {
    const execution = attempt.executions.at(-1) ?? null;
    if (!execution) continue;
    const path = join(contained(directory, execution.output, 'campaign execution'),
      ARTIFACT_FILE.progressionState);
    if (!existsSync(path)) continue;
    const stored = readProgressionState(path, {
      progression,
      featureCatalogIdentity: plan.featureCatalog.identity,
      dependencyPolicyIdentity: plan.dependencyPolicy.identity,
      owner: campaignProgressionOwner(plan, attempt.plan, { workspace: true }),
    });
    stacks.push({ stack: attempt.plan.stack, attemptId: attempt.plan.id,
      updatedAt: new Date(statSync(path).mtimeMs).toISOString(),
      steps: progressionSteps(stored.state as DependencyState, nodeIds) });
  }
  const view: CampaignProgression = {
    key: basename(resolve(directory)),
    depths: [...new Set(definition.nodes.map(node => node.level))].sort((a, b) => a - b),
    questlines: definition.questlines.map(questline => ({ id: questline.id,
      title: questline.title, nodes: [...questline.nodes] })),
    nodes: definition.nodes.map(node => ({ id: node.id, title: node.title,
      questline: node.questline, depth: node.level,
      dependencies: node.dependencies.filter(id => owned.has(id)) })),
    stacks,
  };
  progressionCache.set(directory, { fingerprint, view });
  return view;
}
