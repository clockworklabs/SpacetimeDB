import { ARTIFACT_FILE } from '../evidence/artifacts.js';
import type { CostEvidence } from '../evidence/cost-proof.js';
import { validateCampaignReport } from './campaign-report.js';
import type { CampaignReport, CampaignReportCondition } from './campaign-report.js';

function formatDurationMs(value: unknown): string {
  if (typeof value !== 'number' || !Number.isFinite(value) || value < 0) return '—';
  const totalSeconds = Math.round(value / 1000);
  const hours = Math.floor(totalSeconds / 3600);
  const minutes = Math.floor((totalSeconds % 3600) / 60);
  const seconds = totalSeconds % 60;
  if (hours) return `${hours}h ${minutes}m ${seconds}s`;
  if (minutes) return `${minutes}m ${seconds}s`;
  return `${seconds}s`;
}

function formatUsd(value: unknown): string {
  return typeof value === 'number' && Number.isFinite(value)
    ? `$${Number(value.toFixed(4))}` : '—';
}

export function formatCostEvidence(cost: CostEvidence): string {
  return cost.status === 'unknown' ? cost.lowerBoundUsd === undefined ? 'Unknown' : `≥ ${formatUsd(cost.lowerBoundUsd)}`
    : `${cost.status === 'upper-bound' ? '≤ ' : ''}${formatUsd(cost.costUsd)}`;
}

function formatRate(value: unknown): string {
  return typeof value === 'number' && Number.isFinite(value)
    ? `${Number((value * 100).toFixed(2))}%` : '—';
}

function formatTokens(value: unknown): string {
  if (typeof value !== 'number' || !Number.isFinite(value) || value < 0) return '—';
  if (value >= 1_000_000) return `${Number((value / 1_000_000).toFixed(1))}M tokens`;
  if (value >= 1_000) return `${Math.round(value / 1_000)}k tokens`;
  return `${Math.round(value)} tokens`;
}

function formatMetric(metric: string, value: unknown): string {
  if (metric.endsWith('Rate')) return formatRate(value);
  if (metric.endsWith('CostUsd') || metric.endsWith('SpendUsd')) return formatUsd(value);
  if (metric === 'totalDurationMs') return formatDurationMs(value);
  return typeof value === 'number' && Number.isFinite(value) ? String(value) : '—';
}

function escape(value: unknown): string {
  return String(value).replaceAll('&', '&amp;').replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;').replaceAll('"', '&quot;');
}

export function renderCampaignHtml(report: CampaignReport,
  { evidencePrefix = '..' }: { evidencePrefix?: string } = {},
): string {
  report = validateCampaignReport(report);
  const coverageMetric = report.policy.primaryMetric === 'finalScoreRate'
    ? 'finalCoverageRate' : report.policy.primaryMetric === 'firstBuildScoreRate'
      ? 'firstBuildCoverageRate' : null;
  const primaryLabel = report.policy.primaryMetric === 'finalScoreRate'
    ? 'Final score' : report.policy.primaryMetric === 'firstBuildScoreRate'
      ? 'First-build score' : report.policy.primaryMetric;
  const rows = report.conditions.map(condition => `<tr><td>${escape(condition.stack)}</td>`
    + `<td>${escape(condition.agent.adapter)} / ${escape(condition.agent.model)}${condition.agent.providerRoute ? ` / ${escape(condition.agent.providerRoute)}` : ''}</td>`
    + `<td>${escape(condition.condition.id)}</td>`
      + `<td>${condition.sample.completedAttempts}/${condition.sample.plannedAttempts}`
      + `<br><small>Target delivered: ${condition.targetDelivery.passedAttempts}/${condition.targetDelivery.assignedAttempts} assigned</small></td>`
    + `<td>${condition.sample.invalidExecutions}/${condition.sample.executions}</td>`
    + `<td>${escape(formatMetric(report.policy.primaryMetric,
      condition.metrics[report.policy.primaryMetric]?.center))}`
    + ` (n=${condition.metrics[report.policy.primaryMetric]?.n ?? 0})`
    + `<br><small>${coverageMetric
      ? `${escape(formatRate(condition.metrics[coverageMetric]?.center))} coverage · ` : ''}`
    + `${condition.metrics.questlineAverageRate?.center != null
      ? `${escape(formatRate(condition.metrics.questlineAverageRate.center))} questline average · ` : ''}`
    + `${escape(formatUsd(condition.metrics.totalCostUsd?.center))} API-equivalent usage`
    + `${condition.metrics.totalTokens?.center != null
      ? ` (${escape(formatTokens(condition.metrics.totalTokens.center))})` : ''} · `
    + `${escape(formatDurationMs(condition.metrics.totalDurationMs?.center))}</small>`
    + `<br><small>Check completion: ${escape(formatRate(condition.metrics.checkCompletionRate?.center))}`
    + ` · All execution spend: ${escape(formatCostEvidence(condition.spend))}`
    + ` · ${condition.spend.unknownExecutions} unknown, ${condition.spend.boundedExecutions} bounded execution(s)</small></td></tr>`).join('');
  const treatmentRows = report.scope.conditions.flatMap(condition =>
    (condition.requested?.levels ?? []).flatMap(level => {
      const specifications = level.selection?.schemaVersion === 3
        ? level.selection.specifications : null;
      if (!specifications) return [];
      const list = (values: string[]): string => values.length ? values.join(', ') : 'none';
      return [`<tr><td>${escape(condition.id)}</td>`
        + `<td>L${escape(level.level)}</td>`
        + `<td>${escape(list(specifications.requested ?? []))}</td>`
        + `<td>${escape(list(specifications.expected ?? []))}</td>`
        + `<td>${escape(list(specifications.observed ?? []))}</td></tr>`];
    })).join('');
  const treatmentSection = treatmentRows
    ? `<h2>What this run asks for and tests</h2><p>The build brief lists what the coding agent is asked to build. Scored checks affect the result and may be included in repair feedback. Additional measurements are reported separately and do not affect the score or repairs.</p><table><thead><tr><th>Run setup</th><th>Level</th><th>Build brief + score</th><th>Score</th><th>Additional measurements</th></tr></thead><tbody>${treatmentRows}</tbody></table>`
    : '';
  const observationRows = report.conditions.filter((condition): condition is CampaignReportCondition & {
    firstBuildObservations: NonNullable<CampaignReportCondition['firstBuildObservations']>;
  } => condition.firstBuildObservations !== null)
    .map(condition => `<tr><td>${escape(condition.stack)}</td>`
      + `<td>${escape(condition.agent.adapter)} / ${escape(condition.agent.model)}${condition.agent.providerRoute ? ` / ${escape(condition.agent.providerRoute)}` : ''}</td>`
      + `<td>${escape(condition.condition.id)}</td>`
      + `<td>${condition.firstBuildObservations.sample.measuredAttempts}/${condition.firstBuildObservations.sample.selectedAttempts}</td>`
      + `<td>${escape(formatRate(condition.firstBuildObservations.metrics.passRate.center))}`
      + `<br><small>${escape(formatRate(condition.firstBuildObservations.metrics.coverageRate.center))} coverage</small></td></tr>`)
    .join('');
  const observationSection = observationRows ? `<h2>Additional first-build measurements</h2><p>These checks record selected behavior in the original build. They are shown separately, add no points to the score, and do not enter repair feedback.</p><table><thead><tr><th>Stack</th><th>Agent / model</th><th>Run setup</th><th>Measured</th><th>Pass rate</th></tr></thead><tbody>${observationRows}</tbody></table>` : '';
  const qualificationWarning = report.scope.grading.status === 'pending'
    ? '<div class="warn"><strong>Provisional scores.</strong> Grading qualification is pending.</div>'
    : '';
  const curves = report.attempts.map(attempt => `<section><h3>${escape(attempt.id)}</h3>`
    + (attempt.completion.unmeasured === attempt.completion.selected ? '<p>Check completion: not measured.</p>'
      : `<p>Check completion: ${attempt.completion.passed}/${attempt.completion.selected}`
      + ` (${escape(formatRate(attempt.completion.rate))}). ${attempt.completion.failed} failed, `
      + `${attempt.completion.blocked} blocked, ${attempt.completion.unmeasured} `
      + `${attempt.mode.id === 'dependency' ? 'without an accepted outcome' : 'unmeasured'}.</p>`)
    + (attempt.mode.id === 'dependency'
      ? '<p>Blocked descendants receive no completion credit, even when a raw check passed. A guarantee may be deferred after a prerequisite fails. '
        + 'The saved summary does not separate prerequisite deferral from missing conclusive evidence in the unmeasured count. '
        + 'Use the linked grade evidence for raw outcomes; neither condition changes the full selected denominator.</p>'
        + (attempt.curveBasis === 'raw' ? '<p>This curve shows raw grade outcomes: the progression history behind these points could not be replayed.</p>' : '') : '')
    + (attempt.curve.checkpoints.length ? '<table><thead><tr><th>Measurement</th><th>Phase</th><th>Completion</th><th>All execution spend</th><th>Source</th></tr></thead><tbody>'
      + attempt.curve.checkpoints.map(point => `<tr><td>${point.sequence}${point.excluded ? ' (excluded execution)' : point.accepted ? '' : ' (rejected regression)'}</td>`
        + `<td>${escape(point.phase)}</td><td>${point.completion.passed}/${point.completion.selected}</td>`
        + `<td>${escape(formatCostEvidence(point.cost))}</td><td><a href="${escape(`${evidencePrefix}/${point.evidence.path}`)}">Grade evidence</a><br><code>${escape(point.sourceSha256)}</code></td></tr>`).join('')
      + '</tbody></table>' : '<p>No recorded cost/completion checkpoints. Progress between grades is not estimated.</p>')
    + (attempt.curve.completionAtSpend.length ? '<ul>' + attempt.curve.completionAtSpend.map(point =>
      `<li>At or below ${escape(formatUsd(point.budgetUsd))}: ${point.completion
        ? `${point.completion.passed}/${point.completion.selected} at measurement ${point.sequence}` : 'unmeasured'}</li>`).join('') + '</ul>' : '')
    + (attempt.curve.costToCompletion.length ? '<ul>' + attempt.curve.costToCompletion.map(point =>
      `<li>${escape(formatRate(point.targetRate))} completion: ${point.status === 'reached'
        ? escape(formatCostEvidence(point.cost)) : escape(point.status)}</li>`).join('') + '</ul>' : '')
    + (attempt.groups.length ? '<table><thead><tr><th>Feature group</th><th>Completion</th><th>Cost attribution</th></tr></thead><tbody>'
      + attempt.groups.map(group => `<tr><td>${escape(group.title)}</td><td>${group.completion.passed}/${group.completion.selected}</td>`
        + `<td>${group.costAttribution === 'measured-work' ? escape(formatCostEvidence(group.cost))
          : 'Not separable from shared coding sessions'}</td></tr>`).join('') + '</tbody></table>' : '')
    + '<ul>' + attempt.executions.map(execution => `<li>${escape(execution.id)}: ${escape(formatCostEvidence(execution.cost))}`
      + ` · build ${escape(formatCostEvidence(execution.usage.build))}, repair ${escape(formatCostEvidence(execution.usage.repair))}, resume ${escape(formatCostEvidence(execution.usage.resume))}`
      + ` · input ${escape(execution.usage.input ?? 'unknown')}, output ${escape(execution.usage.output ?? 'unknown')}, cache read ${escape(execution.usage.cacheRead ?? 'unknown')}, cache write ${escape(execution.usage.cacheWrite ?? 'unknown')}`
      + (execution.providerWaits ? ` · provider waits ${execution.providerWaits.waits}, ${execution.providerWaits.durationKind === 'lower-bound' ? 'at least ' : ''}${escape(formatDurationMs(execution.providerWaits.waitedMs))}, continued ${execution.providerWaits.continued}, stopped ${execution.providerWaits.stopped}, unclosed ${execution.providerWaits.waiting ?? 0}` : '')
      + (execution.providerContinuation ? `<p>Provider continuation ineligible (${escape(execution.providerContinuation.work)}): ${escape(execution.providerContinuation.reason)}</p>` : '')
      + '</li>').join('')
    + '</ul></section>').join('');
  return `<!doctype html>\n<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>${escape(report.campaign.title)}</title><style>body{font:16px system-ui;max-width:1100px;margin:40px auto;padding:0 20px;color:#17202a}code{font-size:.85em}table{border-collapse:collapse;width:100%}th,td{padding:.65rem;border-bottom:1px solid #ccd;text-align:left}.meta{color:#566} .warn{background:#fff4cf;padding:1rem}</style></head><body><h1>${escape(report.campaign.title)}</h1><p class="meta">Campaign <code>${escape(report.campaign.id)}</code> · ${escape(report.campaign.sha256)} · status ${escape(report.summary.campaignStatus)}</p>${qualificationWarning}<p>This report shows exactly what ran: ${report.summary.completedAttempts} completed of ${report.summary.plannedAttempts} planned attempts, with ${report.summary.invalidExecutions} invalid execution(s) retained.</p><h2>Conditions</h2><table><thead><tr><th>Stack</th><th>Agent / model</th><th>Study condition</th><th>Completed</th><th>Invalid executions</th><th>${escape(primaryLabel)}</th></tr></thead><tbody>${rows}</tbody></table>${treatmentSection}${observationSection}<h2>Cost and measured completion</h2>${curves}<h2>Scope</h2><pre>${escape(JSON.stringify(report.scope, null, 2))}</pre><h2>Attempts and raw evidence</h2><ul>${report.attempts.map(attempt => `<li><strong>${escape(attempt.id)}</strong> — ${escape(attempt.status)}${attempt.executions.map(execution => ` · <a href="${escape(`${evidencePrefix}/${execution.evidence}`)}">${escape(execution.id)}</a> (${escape(execution.outcome ?? execution.status)}) · <a href="${escape(`${evidencePrefix}/${execution.admissionEvidence}`)}">admission</a>${(execution.firstBuildObservations?.levels ?? []).filter(level => level.artifact).map(level => ` · <a href="${escape(`${evidencePrefix}/${execution.evidence.slice(0, -ARTIFACT_FILE.run.length)}${level.artifact}`)}">L${escape(level.level)} observations</a>`).join('')}`).join('')}</li>`).join('')}</ul><div class="warn"><strong>Limitations</strong><ul>${report.limitations.map(item => `<li>${escape(item)}</li>`).join('')}</ul></div><p class="meta">Report identity: <code>${escape(report.contentSha256)}</code></p></body></html>\n`;
}
