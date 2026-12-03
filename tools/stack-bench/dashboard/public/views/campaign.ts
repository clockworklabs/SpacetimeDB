// A batch: the leaderboard for its models and stacks, every run, the feature
// groups for one model at a time, and the settings folded at the bottom.

import type { CampaignSheet, SheetAttempt, SheetRow, SheetStack } from '../../dashboard-campaign-sheet.js';
import type { CampaignProgression, ProgressionStep } from '../../dashboard-progression.js';
import { DASH, agentLabel, executionClock, esc, levelLabel, modelLabel, num, pct, phrase, ratio, score,
  spend, stackLabel, statusWord } from '../format.js';
import { boardCell, boardRow, type BoardCell } from '../metrics.js';
import { graph } from '../graph.js';

export type QuestlineView = 'grid' | 'graph' | 'replay';

export interface CampaignPageInput {
  sheet: CampaignSheet;
  progression: CampaignProgression | null;
  view: QuestlineView;
  model?: number;
  step: number;
}

export interface ReplayEvent {
  stack: string;
  ordinal: number;
  step: ProgressionStep;
}

const DOT: Record<string, string> = { passed: 'p', active: 'a', working: 'a', failed: 'f',
  blocked: 'b', locked: 'o' };

function short(value: string | null): string {
  return value ? value.slice(0, 12) : DASH;
}

// The newest run of one model on a stack that has started.
export function selectedAttempt(stack: SheetStack, row: number): SheetAttempt | null {
  return stack.attempts.findLast(attempt => attempt.row === row && attempt.executionStartedAt !== null) ?? null;
}

function rowDetail(row: SheetRow): string {
  return [agentLabel(row.agent), row.effort, row.guidance].filter(Boolean).join(', ');
}

// The model alone, unless another row runs the same model.
export function rowName(sheet: Pick<CampaignSheet, 'rows'>, row: SheetRow): string {
  const shared = sheet.rows.filter(other => other.model === row.model).length > 1;
  return shared ? `${modelLabel(row.model)} (${rowDetail(row)})` : modelLabel(row.model);
}

function runName(sheet: CampaignSheet, stack: string, attempt: SheetAttempt): string {
  const row = sheet.rows[attempt.row];
  return `${row ? rowName(sheet, row) : DASH} on ${stackLabel(stack)}`;
}

function cellOf(stack: SheetStack, row: number): BoardCell | null {
  return boardCell(stack.attempts.flatMap(attempt => attempt.row === row && attempt.board ? [attempt.board] : []));
}

// The site's leaderboard, for this batch. A cell still waiting on runs is live;
// the best value is marked only when two or more models have one.
function leaderboard(sheet: CampaignSheet): string {
  const stacks = sheet.stacks;
  const cells = sheet.rows.map((_, row) => stacks.map(stack => cellOf(stack, row)));
  const totals = cells.map(boardRow);
  const waiting = (row: number, stack: SheetStack): boolean => stack.attempts.some(attempt =>
    attempt.row === row && (attempt.status === 'running' || attempt.status === 'pending'));
  const best = (values: Array<number | null>, pick: (values: number[]) => number): number | null => {
    const present = values.filter((value): value is number => value !== null);
    return present.length > 1 ? pick(present) : null;
  };
  const bestAverage = best(totals.map(total => total.average), values => Math.max(...values));
  const bestCost = best(totals.map(total => total.costUsd), values => Math.min(...values));
  const bestScore = stacks.map((_, column) => best(cells.map(row => row[column]?.score ?? null),
    values => Math.max(...values)));
  const average = stacks.length > 1;
  const td = (text: string, classes: Array<string | false>): string =>
    `<td class="${['num', ...classes.filter(Boolean)].join(' ')}">${text}</td>`;
  const body = sheet.rows.map((row, index) => {
    const total = totals[index]!;
    return `<tr><th scope="row"><b>${esc(modelLabel(row.model))}</b><span>${esc(rowDetail(row))}</span></th>`
      + (average ? td(total.average === null ? DASH : score(total.average),
        ['strong', total.average !== null && total.average === bestAverage && 'best']) : '')
      + td(total.costUsd === null ? DASH : `$${total.costUsd.toFixed(2)}`,
        ['divide', total.costUsd !== null && total.costUsd === bestCost && 'best'])
      + stacks.map((stack, column) => {
        const cell = cells[index]![column] ?? null;
        return td(cell ? score(cell.score) : DASH, [!average && 'strong',
          cell !== null && cell.score === bestScore[column] && 'best', waiting(index, stack) && 'live']);
      }).join('') + '</tr>';
  }).join('');
  return '<div class="sheet-scroll" role="region" aria-label="Leaderboard" tabindex="0"><table class="board"><thead><tr>'
    + '<th scope="col">Model</th>' + (average ? '<th scope="col" class="num">Average</th>' : '')
    + '<th scope="col" class="num divide">Cost</th>'
    + stacks.map(stack => `<th scope="col" class="num">${esc(stackLabel(stack.stack))}</th>`).join('')
    + `</tr></thead><tbody>${body}</tbody></table></div>`;
}

function facts(sheet: CampaignSheet, showRepairs: boolean): string {
  const fact = sheet.facts;
  const dependency = sheet.mode === 'dependency';
  const limits = fact.repairLimits;
  const repairBudget = [
    limits.perFeature === undefined ? '' : `${limits.perFeature} per feature`,
    limits.perDepth === undefined ? '' : `${limits.perDepth.count} per level${limits.perDepth.carry ? ' (carry forward)' : ''}`,
    limits.total === undefined ? '' : `${limits.total} total`,
  ].filter(Boolean).join(' · ');
  const cells: Array<[string, string]> = [
    ['Models', sheet.rows.map(row => `${modelLabel(row.model)} (${rowDetail(row)})`).join(' · ') || DASH],
    ['Level', levelLabel(sheet.mode, sheet.levels)],
    ['Runs each', sheet.repetitions === null ? 'Mixed' : String(sheet.repetitions)],
    ['Time limit', `${fact.timeLimitMinutes} min`],
    ['Cost cap', fact.spendLimitUsd === null ? DASH : `$${fact.spendLimitUsd} per run`],
    ['Production-quality app', fact.productionQuality === null ? 'Mixed'
      : fact.productionQuality ? 'Requested' : 'Not requested'],
    ['Mode', fact.mode],
  ];
  if (dependency) cells.push(['Work delivery', fact.workSelection ?? DASH]);
  if (showRepairs || [limits.perFeature, limits.perDepth?.count, limits.total].some(Boolean)) {
    cells.push(['Repairs', fact.repairSelection ?? DASH], ['Repair budget', repairBudget || 'No count limit']);
  }
  cells.push(['Grader', { qualified: 'Qualified', partial: 'Partly qualified' }[fact.grading] ?? 'Not qualified'],
    ['Recipe', [...new Set(fact.recipes.map(recipe =>
      [recipe.id, short(recipe.contentSha256)].filter(Boolean).join(' ')))].join(' · ') || DASH],
    ['Controller', short(fact.controllerImage)], ['Plan', short(fact.planSha256)]);
  if (sheet.mixedScope) cells.push(['Feature lists', 'Mixed']);
  return `<details class="settings"><summary>Settings</summary><div class="facts">${cells.map(([label, value]) =>
    `<div><span class="label">${esc(label)}</span><b title="${esc(value)}">${esc(value)}</b></div>`).join('')}</div></details>`;
}

function questlineRows(attempts: ReadonlyArray<SheetAttempt | null>): string {
  const lead = attempts.find(attempt => attempt?.questlines?.length)?.questlines ?? [];
  return lead.map(questline => {
    const cells = attempts.map(attempt => {
      const owned = attempt?.questlines?.find(entry => entry.id === questline.id) ?? null;
      const dots = (owned?.nodes ?? []).map(node =>
        `<i class="dot ${DOT[node.status] ?? 'o'}" title="${esc(`${node.id}: ${statusWord(node.status)}`)}"></i>`).join('');
      const value = owned?.score ?? null;
      return `<td><div class="q">${dots}<span class="pct${value === 100 ? ' full' : ''}">`
        + `${pct(value)}</span></div></td>`;
    }).join('');
    return `<tr><th scope="row" class="q k">${esc(questline.title)}</th>${cells}</tr>`;
  }).join('');
}

function levelRows(attempts: ReadonlyArray<SheetAttempt | null>): string {
  const levels = attempts.find(attempt => attempt?.levels?.length)?.levels ?? [];
  return levels.map(level => ['unaided', 'score'].map(kind => {
    const cells = attempts.map(attempt => {
      const owned = attempt?.levels?.find(entry => entry.level === level.level) ?? null;
      const points = kind === 'unaided' ? owned?.unaided ?? null : owned?.score ?? null;
      return `<td><div class="q"><span class="v">${points
        ? ratio(points.score, points.max) : DASH}</span></div></td>`;
    }).join('');
    return `<tr><th scope="row" class="q k">L${level.level} ${kind === 'unaided' ? 'first build' : 'score'}</th>${cells}</tr>`;
  }).join('')).join('');
}

export function selectedProgression(progression: CampaignProgression, sheet: CampaignSheet,
  row: number): CampaignProgression {
  return { ...progression, stacks: sheet.stacks.flatMap(stack => progression.stacks.filter(track =>
    stack.stack === track.stack && selectedAttempt(stack, row)?.id === track.attemptId)) };
}

export function replayTimeline(progression: CampaignProgression): ReplayEvent[] {
  const tracks = progression.stacks;
  const depth = Math.max(0, ...tracks.map(track => track.steps.length));
  const events: ReplayEvent[] = [];
  for (let ordinal = 0; ordinal < depth; ordinal += 1) {
    for (const track of tracks) {
      const step = track.steps[ordinal];
      if (step) events.push({ stack: track.stack, ordinal, step });
    }
  }
  return events;
}

function marker(step: ProgressionStep, failed: boolean): string {
  if (failed) return 'f';
  if (step.action === 'repair') return 'r';
  return step.action === 'grant' ? 'g' : 'b';
}

function replay(progression: CampaignProgression, cursor: number, showRepairs: boolean): string {
  const events = replayTimeline(progression);
  cursor = Math.min(Math.max(0, cursor), Math.max(0, events.length - 1));
  const span = Math.max(1, events.length - 1);
  const selected = events[cursor] ?? events.at(-1) ?? null;
  const failedAt = (step: ProgressionStep): boolean => step.targets.some(target =>
    step.statuses[progression.nodes.findIndex(node => node.id === target)] === 'failed');
  const title = (id: string): string =>
    progression.nodes.find(node => node.id === id)?.title ?? id;
  const head = selected ? [['Step', ratio(cursor + 1, events.length)],
    ['Stack', esc(stackLabel(selected.stack))], ['Action', esc(selected.step.action)],
    ['Feature', selected.step.targets.length === 1
      ? esc(title(selected.step.targets[0] ?? '')) : `${selected.step.targets.length} features`],
    ['Score', pct(selected.step.score)], ...(showRepairs ? [['Repairs', num(selected.step.repairs)]] : [])]
    .map(([label, value]) => `<div class="ev"><span class="label">${label}</span>`
      + `<span class="v">${value}</span></div>`).join('') : '';
  // Drawn as one SVG per stack: the dashboard's policy allows no inline style,
  // and a marker's position is geometry, not decoration.
  const at = (index: number): number => 20 + 960 * index / span;
  const rows = progression.stacks.map(track => {
      const marks = events.map((event, index) => event.stack !== track.stack ? '' :
        `<rect class="st ${marker(event.step, failedAt(event.step))}`
        + `${index > cursor ? ' dim' : ''}${index === cursor ? ' on' : ''}" `
        + `x="${at(index).toFixed(1)}" y="9" width="10" height="10" rx="2"/>`).join('');
      return `<tr><th scope="row" class="k">${esc(stackLabel(track.stack))}</th><td class="replay">`
        + '<svg class="strip" viewBox="0 0 1000 28">'
        + `<line class="cur" x1="${at(cursor).toFixed(1)}" y1="2" `
        + `x2="${at(cursor).toFixed(1)}" y2="26"/>${marks}</svg></td></tr>`;
    }).join('');
  const snapshot = progression.stacks.map(track => {
      const step = events.filter((event, index) =>
        event.stack === track.stack && index <= cursor).at(-1)?.step ?? null;
      return { stack: track.stack,
        statuses: step?.statuses ?? progression.nodes.map(() => 'locked') };
    });
  return `<div class="evhead">${head}</div>`
    + graph(progression, snapshot)
    + `<div class="sheet-scroll"><table class="sheet"><tbody>${rows}</tbody></table></div>`;
}


function features({ sheet, progression, view, step, model = 0 }: CampaignPageInput, showRepairs: boolean): string {
  const stacks = sheet.stacks;
  const dependency = sheet.mode === 'dependency';
  const query = (next: { model?: number; view?: QuestlineView }): string => {
    const params = new URLSearchParams();
    const chosen = next.model ?? model;
    if (chosen) params.set('model', String(chosen));
    const shown = next.view ?? view;
    if (shown !== 'grid') params.set('questlines', shown);
    return `?${params}`;
  };
  const chip = (on: boolean, label: string, href: string): string =>
    `<a class="chip sm${on ? ' on' : ''}"${on ? ' aria-current="page"' : ''} href="${href}">${esc(label)}</a>`;
  const models = sheet.rows.length > 1
    ? `<nav class="chips" aria-label="Model">${sheet.rows.map((row, index) =>
      chip(index === model, rowName(sheet, row), query({ model: index }))).join('')}</nav>` : '';
  const views = dependency ? `<nav class="chips" aria-label="Feature view">${(['grid', 'graph', 'replay'] as const)
    .map(entry => chip(entry === view, `${entry[0]!.toUpperCase()}${entry.slice(1)}`, query({ view: entry }))).join('')}</nav>` : '';
  const heading = stacks.map(stack => `<th scope="col" class="h">${esc(stackLabel(stack.stack))}</th>`).join('');
  const grid = (rows: string): string => `<div class="sheet-scroll" role="region" aria-label="Feature groups" tabindex="0"><table class="sheet"><thead><tr><th scope="col" class="h">Feature group</th>${heading}</tr></thead><tbody>${rows}</tbody></table></div>`;
  const selected = stacks.map(stack => selectedAttempt(stack, model));
  let content: string;
  if (!dependency) content = grid(levelRows(selected));
  else if (view === 'grid' || !progression) content = grid(questlineRows(selected));
  else if (view === 'graph') {
    const tracks = selectedProgression(progression, sheet, model);
    content = graph(tracks, tracks.stacks.map(track => ({ stack: track.stack,
      statuses: track.steps.at(-1)?.statuses ?? tracks.nodes.map(() => 'locked') })));
  } else content = replay(selectedProgression(progression, sheet, model), step, showRepairs);
  return '<section class="feature-progress" aria-labelledby="features-title">'
    + `<div class="section-heading"><h3 id="features-title">Features</h3>${models}${views}</div>`
    + content + '</section>';
}

function runs(sheet: CampaignSheet, showRepairs: boolean): string {
  const ordered = sheet.stacks.flatMap(stack => stack.attempts.map(attempt => ({ stack: stack.stack, attempt })))
    .sort((left, right) => left.attempt.row - right.attempt.row);
  const body = ordered.map(({ stack, attempt }) => {
    const href = `/c/${encodeURIComponent(sheet.key)}/a/${encodeURIComponent(attempt.id)}`;
    const features = attempt.board?.features;
    return `<tr><td><a class="run-name" href="${href}">${esc(runName(sheet, stack, attempt))}</a>`
      + `<span class="run-effort">Run ${attempt.repetition}</span></td>`
      + `<td class="num">${features ? score(features.passed / features.total) : DASH}</td>`
      + `<td class="num">${spend(attempt.spend, attempt.spendPending, attempt.liveSpend)}</td>`
      + (showRepairs ? `<td class="num">${pct(attempt.unaided)}</td><td class="num">${ratio(attempt.repairs.used, attempt.repairs.budget)}</td>` : '')
      + `<td class="num">${attempt.status === 'running' || attempt.executionCompletedAt
        ? executionClock(attempt.executionStartedAt, attempt.executionCompletedAt) : DASH}</td>`
      + `<td class="run-status${attempt.stalling ? ' warn' : ''}">${attempt.excluded
        ? `Excluded: ${esc(statusWord(attempt.excluded))}` : esc(phrase(attempt))}</td></tr>`;
  }).join('');
  return '<h3>Runs</h3><div class="tablewrap"><div class="wrap"><table class="runs attempt-list"><thead><tr>'
    + '<th>Run</th><th class="num">Score</th><th class="num">Cost</th>'
    + (showRepairs ? '<th class="num">First build</th><th class="num">Repairs</th>' : '')
    + `<th class="num">Time</th><th>Status</th></tr></thead><tbody>${body}</tbody></table></div></div>`;
}

// Every run's cost so far; live estimates stand in for running runs until receipts arrive.
function totalCost(sheet: CampaignSheet): string {
  const attempts = sheet.stacks.flatMap(stack => stack.attempts);
  const pending = attempts.some(attempt => attempt.spendPending);
  const live = attempts.some(attempt => attempt.liveSpend !== undefined)
    && attempts.every(attempt => attempt.liveSpend !== undefined || attempt.spend.status === 'exact')
    ? attempts.reduce((sum, attempt) => sum + (attempt.liveSpend ?? attempt.spend.costUsd ?? 0), 0) : undefined;
  return spend(sheet.spend, pending, live);
}

export function batchStatus(status: string): string {
  if (status === 'completed') return 'Finished';
  const word = statusWord(status);
  return `${word[0]?.toUpperCase() ?? ''}${word.slice(1)}`;
}

function stateClass(status: string): string {
  if (status === 'running') return 'run';
  if (status === 'completed') return 'done';
  return status === 'attention-required' || status === 'unreadable' ? 'warn' : 'idle';
}

export function campaignPage(input: CampaignPageInput): string {
  const sheet = input.sheet;
  const showRepairs = sheet.stacks.some(stack => stack.attempts.some(attempt =>
    attempt.repairs.budget > 0 || attempt.repairs.used > 0));
  const head = [['Level', esc(levelLabel(sheet.mode, sheet.levels))],
    ['Runs each', sheet.repetitions === null ? 'Mixed' : num(sheet.repetitions)], ['Total cost', totalCost(sheet)]]
    .map(([label, value]) => `<div><span class="label">${label}</span><b>${value}</b></div>`).join('');
  return `<div class="page"><div class="crumbs"><a href="/">Batches</a> / `
    + `<b>${esc(sheet.key)}</b></div>`
    + `<div class="title"><h2>${esc(sheet.title)}</h2>`
    + `<span class="state ${stateClass(sheet.status)}">${esc(batchStatus(sheet.status))}</span>`
    + (sheet.provisional ? '<span class="state warn">Provisional</span>' : '') + '</div>'
    + `<div class="batch-facts">${head}</div>`
    + leaderboard(sheet)
    + runs(sheet, showRepairs)
    + features(input, showRepairs)
    + facts(sheet, showRepairs) + '</div>';
}
