import { randomUUID } from 'node:crypto';
import { closeSync, fsyncSync, lstatSync, mkdirSync, mkdtempSync, openSync, readFileSync,
  readdirSync, realpathSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { basename, dirname, join, relative, resolve, sep } from 'node:path';

import { ARTIFACT_FILE, emptyArtifactIdentities, readArtifact, readArtifactPayload, writeArtifact }
  from '../evidence/artifacts.js';
import { canonicalDefinitionJson } from '../composition/definition-plan.js';
import { sha256 } from '../evidence/provenance.js';
import { compileProgressionInput, dependencyRuntimeDefinition } from '../progression/progression-definition.js';
import type { DependencyState } from '../progression/dependency-mode.js';
import { readProgressionState } from '../progression/progression-state.js';
import { campaignProgressionOwner } from './campaign-compiler.js';
import { CAMPAIGN_FILE, campaignChildPath } from './campaign-path.js';
import { readCampaignProviderWaitHistory } from './campaign-provider-continuation.js';
import { buildCampaignReport, progressionGradeCompletions } from './campaign-report.js';
import type { BenchmarkRun, CampaignReport } from './campaign-report.js';
import { renderCampaignHtml } from './campaign-report-html.js';
import { validateCampaignRun } from './campaign-run-validation.js';
import { inspectCampaign } from './campaign-runner.js';

// Readers see the previous file or the complete new one, never a partial write.
function replaceFile(path: string, text: string): void {
  const temporary = `${path}.${process.pid}.${randomUUID()}.tmp`;
  try {
    const fd = openSync(temporary, 'wx');
    try { writeFileSync(fd, text); fsyncSync(fd); } finally { closeSync(fd); }
    renameSync(temporary, path);
  } finally { rmSync(temporary, { force: true }); }
}

export interface GeneratedCampaignReport { report: CampaignReport; reportPath: string;
  htmlPath: string; exportManifestPath: string; relativeOutput: string }

export function readCampaignReport(directory: string) {
  const { plan, state, paths } = inspectCampaign(directory,
    { requireCurrentInputs: false, allowRelocatedEvidence: true });
  if (state.status === 'running') throw new Error('cannot report while a campaign attempt is running');
  const report = buildCampaignReport(plan, state, (attempt, execution) => {
    const run = readArtifactPayload(join(paths.root, execution.output, ARTIFACT_FILE.run),
      { expectedKind: 'benchmark_run' });
    if (execution.status === 'completed') {
      validateCampaignRun(plan, attempt, run, { resultDir: join(paths.root, execution.output) });
    } else if ((run.artifactEnvelope as { attempt?: { parentId?: string } } | undefined)?.attempt?.parentId !== attempt.id
      || run.backend !== attempt.stack
      || run.model !== attempt.model || canonicalDefinitionJson(run.pricing) !== canonicalDefinitionJson(attempt.pricing)) {
      throw new Error(`invalid execution ${execution.id} cost evidence belongs to another attempt`);
    }
    return run as BenchmarkRun;
  }, (attempt, execution) => readCampaignProviderWaitHistory(paths.root, attempt.id, execution.id),
  (attempt, execution) => {
    if (!plan.featureCatalog || !plan.dependencyPolicy) return null;
    const directory = join(paths.root, execution.output);
    try {
      const stored = readProgressionState(join(directory, ARTIFACT_FILE.progressionState), {
        progression: compileProgressionInput(dependencyRuntimeDefinition(plan.featureCatalog, plan.dependencyPolicy)),
        featureCatalogIdentity: plan.featureCatalog.identity,
        dependencyPolicyIdentity: plan.dependencyPolicy.identity,
        owner: campaignProgressionOwner(plan, attempt, { workspace: true }),
      });
      const completions = progressionGradeCompletions(stored.state as DependencyState);
      return checkpoint => {
        try {
          const bundle = readArtifact(join(directory, checkpoint.evidence.path), { expectedKind: 'grade_bundle' });
          return completions.get(`${bundle.id}:${sha256(canonicalDefinitionJson(bundle))}`) ?? null;
        } catch { return null; }
      };
    } catch { return null; }
  });
  return { plan, state, paths, report };
}

export function generateCampaignReport(directory: string,
  { output: requestedOutput }: { output?: string } = {},
): GeneratedCampaignReport {
  const { plan, state, paths, report } = readCampaignReport(directory);
  const output = campaignChildPath(paths.root, requestedOutput ?? join(resolve(directory), 'report'), 'report output');
  const outputRelative = relative(paths.root, output);
  mkdirSync(output, { recursive: true });
  // The manifest is written last, so it only ever describes this generation's files.
  const exportManifestPath = join(output, 'export-manifest.json');
  rmSync(exportManifestPath, { force: true });
  const reportPath = join(output, CAMPAIGN_FILE.reportJson);
  writeArtifact(reportPath, { kind: 'campaign_report', id: `${plan.id}-report-${report.contentSha256.slice(0, 16)}`,
    timestamps: { startedAt: state.createdAt, completedAt: state.updatedAt },
    identities: emptyArtifactIdentities({ experiment: {
      id: plan.id, version: plan.version, sha256: plan.contentSha256, state: plan.state,
    } }), payload: report });
  const htmlPath = join(output, CAMPAIGN_FILE.reportHtml);
  const evidencePrefix = relative(output, paths.root).replaceAll('\\', '/') || '.';
  replaceFile(htmlPath, renderCampaignHtml(report, { evidencePrefix }));
  replaceFile(exportManifestPath,
    `${JSON.stringify(publicExportManifest(paths.root, report, htmlPath), null, 2)}\n`);
  return { report, reportPath, htmlPath, exportManifestPath,
    relativeOutput: outputRelative.replaceAll('\\', '/') };
}

/** Index only: never copy transcripts, source trees, or private authority into an export. */
function publicExportManifest(root: string, report: CampaignReport, htmlPath: string) {
  const allowed = new Set(['campaign_plan', 'campaign_state', 'campaign_admission', 'campaign_report',
    'benchmark_run', 'grade_bundle', 'grade', 'action_check', 'contract_lint', 'progression_state',
    'source_checkpoint', 'reference_qualification', 'mutation_control', 'null_control']);
  const files: Array<{ path: string; kind: string; bytes: number; sha256: string }> = [];
  const omitted = { privateDirectories: 0, symbolicLinks: 0, otherFiles: 0, invalidArtifacts: 0 };
  const visit = (directory: string): void => {
    for (const entry of readdirSync(directory, { withFileTypes: true })) {
      if (entry.name === 'export-manifest.json') continue;
      const path = join(directory, entry.name);
      if (entry.isSymbolicLink()) { omitted.symbolicLinks++; continue; }
      if (entry.isDirectory()) {
        if (entry.name.startsWith('.') || ['source', 'node_modules', 'transcripts'].includes(entry.name)) {
          omitted.privateDirectories++; continue;
        }
        visit(path); continue;
      }
      if (!entry.isFile() || (!entry.name.endsWith('.json') && path !== htmlPath)) {
        omitted.otherFiles++; continue;
      }
      let kind = 'report_html';
      if (path !== htmlPath) {
        try { kind = readArtifact(path).kind; }
        catch { omitted.invalidArtifacts++; continue; }
        if (!allowed.has(kind)) { omitted.otherFiles++; continue; }
      }
      const bytes = readFileSync(path);
      files.push({ path: relative(root, path).replaceAll('\\', '/'), kind,
        bytes: bytes.length, sha256: sha256(bytes) });
    }
  };
  visit(root);
  return { schemaVersion: 1, campaignSha256: report.campaign.sha256, reportSha256: report.contentSha256,
    scope: 'Manifest of schema-validated public artifacts and generated report HTML. Paths are relative to the campaign directory. No files are copied.',
    reconstruction: 'Partial. Compiled plans and artifact identities retain prompt, definition, reference, and source hashes. Source files, raw transcripts, media, private credentials, and external referenced evidence are omitted; retain their original owners for full reconstruction. Review free-text artifact content before public release.',
    files: files.sort((a, b) => a.path.localeCompare(b.path)), omitted };
}

/** Blank cells mean unknown or unavailable, never zero. Quote and neutralize spreadsheet formulas. */
export function campaignReportCsv(report: CampaignReport): Record<string, string> {
  const csv = (rows: unknown[][]): string => rows.map(row => row.map(value => {
    let text = value === null || value === undefined ? '' : String(value);
    if (typeof value === 'string' && /^[\s]*[=+@-]/.test(text)) text = `'${text}`;
    return `"${text.replaceAll('"', '""')}"`;
  }).join(',')).join('\r\n') + '\r\n';
  return {
    'conditions.csv': csv([
      ['stack', 'agentAdapter', 'model', 'conditionId', 'conditionSha256',
        'targetPassedAttempts', 'assignedAttempts', 'targetDeliveryRate',
        'completedAttempts', 'invalidAttempts', 'pendingAttempts'],
      ...report.conditions.map(condition => [condition.stack, condition.agent.adapter,
        condition.agent.model, condition.condition.id, condition.condition.contentSha256,
        condition.targetDelivery.passedAttempts, condition.targetDelivery.assignedAttempts,
        condition.targetDelivery.rate, condition.sample.completedAttempts,
        condition.sample.invalidAttempts, condition.sample.pendingAttempts]),
    ]),
    'attempts.csv': csv([
      ['campaignId', 'campaignSha256', 'conditionId', 'conditionSha256', 'agentAdapter', 'levels',
        'attempt', 'stack', 'model', 'repetition', 'status', 'selectedChecks', 'diagnosticPassedChecks',
        'diagnosticFailedChecks', 'diagnosticBlockedChecks', 'diagnosticUnmeasuredChecks', 'checkCompletionRate', 'weightedScoreRate',
        'outcomeCostUsd', 'outcomeCostUpperBoundUsd', 'allExecutionCostStatus', 'allExecutionCostUsd',
        'sumOfAvailableExactCostsAndUpperBoundsUsd', 'unknownExecutions', 'boundedExecutions', 'totalTokens', 'durationMs',
        'originalTimeLimitMinutes', 'effectiveTimeLimitMinutes', 'consumedExecutionMs', 'timeExtensions', 'providerRoute', 'maxOutputTokens'],
      ...report.attempts.map(attempt => [report.campaign.id, report.campaign.sha256,
        attempt.condition.id, attempt.condition.contentSha256, attempt.agentAdapter, attempt.levels.join(';'),
        attempt.id, attempt.stack, attempt.model, attempt.repetition,
        attempt.status, attempt.completion.selected, attempt.completion.passed, attempt.completion.failed,
        attempt.completion.blocked, attempt.completion.unmeasured, attempt.metrics?.checkCompletionRate,
        attempt.metrics?.finalScoreRate, attempt.metrics?.totalCostUsd,
        attempt.metrics?.totalCostUpperBoundUsd, attempt.spend.status, attempt.spend.costUsd,
        attempt.spend.knownCostUsd, attempt.spend.unknownExecutions, attempt.spend.boundedExecutions,
        attempt.metrics?.totalTokens, attempt.metrics?.totalDurationMs,
        attempt.timeBudget?.originalMinutes, attempt.timeBudget?.effectiveMinutes,
        attempt.timeBudget?.consumedMs, attempt.timeBudget?.extensionCount, attempt.providerRoute, attempt.maxOutputTokens]),
    ]),
    'executions.csv': csv([
      ['attempt', 'execution', 'stack', 'status', 'outcome', 'recordedStatus', 'recordedOutcome', 'costStatus', 'costUsd',
        'inputTokens', 'outputTokens', 'cacheWriteTokens', 'cacheReadTokens', 'evidence', 'admissionEvidence',
        'providerWaits', 'providerWaitMs', 'providerContinued', 'providerStopped', 'providerUnclosed', 'providerWaitDurationKind', 'providerContinuationWork', 'providerContinuationReason'],
      ...report.attempts.flatMap(attempt => attempt.executions.map(execution => [attempt.id,
        execution.id, attempt.stack, execution.status, execution.outcome,
        execution.recordedStatus ?? execution.status, execution.recordedOutcome ?? execution.outcome, execution.cost.status,
        execution.cost.costUsd, execution.usage.input, execution.usage.output, execution.usage.cacheWrite,
        execution.usage.cacheRead, execution.evidence, execution.admissionEvidence,
        execution.providerWaits?.waits, execution.providerWaits?.waitedMs,
        execution.providerWaits?.continued, execution.providerWaits?.stopped,
        execution.providerWaits?.waiting, execution.providerWaits?.durationKind,
        execution.providerContinuation?.work, execution.providerContinuation?.reason])),
    ]),
  };
}

export function exportCampaignReport(directory: string, destination: string): string {
  const root = realpathSync(directory);
  const requested = resolve(destination);
  if (lstatSync(requested, { throwIfNoEntry: false })) throw new Error('export destination must not exist');
  // Resolve the existing parent so a symlink cannot place the export inside the campaign.
  const output = join(realpathSync(dirname(requested)), basename(requested));
  if (output === root || output.startsWith(`${root}${sep}`)) {
    throw new Error('export destination must be outside the campaign directory');
  }
  const generated = generateCampaignReport(root);
  const manifest = publicExportManifest(root, generated.report, generated.htmlPath);
  const staging = mkdtempSync(join(dirname(output), '.stack-bench-export-'));
  try {
    for (const file of manifest.files) {
      const source = campaignChildPath(root, file.path, 'export source');
      const bytes = readFileSync(source);
      if (bytes.length !== file.bytes || sha256(bytes) !== file.sha256) {
        throw new Error(`export source changed: ${file.path}`);
      }
      const target = campaignChildPath(staging, file.path, 'export target');
      mkdirSync(dirname(target), { recursive: true });
      writeFileSync(target, bytes, { flag: 'wx' });
    }
    const additional = {
      ...campaignReportCsv(generated.report),
      'README.txt': 'Partial research export. Open report/report.html.\n'
        + 'CSV cells left blank mean unknown or unavailable. USD is API-equivalent usage, not an invoice.\n'
        + 'Attempt outcome metrics exclude invalid executions; execution rows and all-execution spend retain them.\n'
        + 'Source, transcripts, media, private directories and external evidence are omitted.\n'
        + 'Links to omitted evidence will not open offline. Review free-text content before publication.\n',
    };
    for (const [path, text] of Object.entries(additional)) {
      const bytes = Buffer.from(text);
      writeFileSync(join(staging, path), bytes, { flag: 'wx' });
      manifest.files.push({ path, kind: path.endsWith('.csv') ? 'report_csv' : 'export_readme',
        bytes: bytes.length, sha256: sha256(bytes) });
    }
    manifest.scope = 'Partial portable copy of the indexed public artifacts and report tables. Paths are relative to this directory.';
    manifest.files.sort((left, right) => left.path.localeCompare(right.path));
    writeFileSync(join(staging, 'export-manifest.json'), `${JSON.stringify(manifest, null, 2)}\n`, { flag: 'wx' });
    if (lstatSync(output, { throwIfNoEntry: false })) throw new Error('export destination must not exist');
    renameSync(staging, output);
  } finally { rmSync(staging, { recursive: true, force: true }); }
  return output;
}
