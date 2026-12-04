import type { RunSetupCatalog, RunSetupRequest, RunSetupReview } from '../../../src/campaigns/run-setup.js';
import { esc, money, modelLabel, stackLabel } from '../format.js';
import { runName } from './plans.js';

const guidanceLabel = (id: string) => ({ neutral: 'Standard skills',
  'neutral-no-sdk': 'No SDK skills or dev workflow',
  'neutral-dev': 'Standard skills + dev workflow',
  'neutral-dev-no-sdk': 'Dev workflow without SDK skills' } as Record<string, string>)[id] ?? id;

// The preset that holds the leaderboard's settings. The simple views run with them or the try-it settings.
export const LEADERBOARD_WORKLOAD = 'stackbench-1-2';

export type SetupMode = 'try' | 'leaderboard' | 'custom';

// Models in the order the form lists them: by name, not the preset's canonical order.
function modelOrder(w: RunSetupCatalog['workloads'][number]): number[] {
  return w.agents.map((_, index) => index).sort((a, b) =>
    modelLabel(w.agents[a]!.model).localeCompare(modelLabel(w.agents[b]!.model)));
}

// The first listed model that can run with the saved accounts.
// No model is chosen until an account is ready: a model without one cannot run.
function readyModel(w: RunSetupCatalog['workloads'][number]): number[] {
  const index = modelOrder(w).find(index => w.agents[index]!.ready);
  return index === undefined ? [] : [index];
}

export function initialRun(catalog: RunSetupCatalog, id?: string): RunSetupRequest | null {
  const w = catalog.workloads.find(w => w.id === (id ?? LEADERBOARD_WORKLOAD))
    ?? catalog.workloads.find(w => w.mode === 'dependency' && w.workSelection === 'progressive')
    ?? catalog.workloads[0];
  if (!w) return null;
  return { key: runName(w.track, new Date()) + '-' + crypto.randomUUID().slice(0, 8),
    workload: w.id, workloadSha256: w.sha256, level: Math.max(...w.levels), stacks: [...w.stacks],
    agents: readyModel(w).map(index => ({ index, effort: w.agents[index]!.effort ?? 'medium' })),
    conditions: [(w.conditions.find(c => c.guidance === 'neutral-dev')
      ?? w.conditions.find(c => c.guidance === 'neutral') ?? w.conditions[0])!.id], ...w.defaults,
    maxCostUsd: w.defaults.maxCostUsd ?? 0, productionQuality: true, credentials: {} };
}

// Back to the leaderboard's settings, keeping the models and stacks already chosen from it.
// Coming from Try it, the stacks go back to the leaderboard's: one stack is a Try it setting.
export function leaderboardRun(catalog: RunSetupCatalog, current: RunSetupRequest | null, keepStacks = true): RunSetupRequest | null {
  const run = initialRun(catalog, LEADERBOARD_WORKLOAD);
  if (!run || current?.workload !== run.workload) return run;
  const w = catalog.workloads.find(w => w.id === run.workload)!;
  const agents = current.agents.filter(a => !a.model).map(a => ({ index: a.index, effort: w.agents[a.index]!.effort ?? 'medium' }));
  return { ...run, key: current.key, stacks: keepStacks ? current.stacks : run.stacks, agents, credentials: current.credentials };
}

// A first study is cheap: the lowest level, one stack and one run, within a small cap.
export function tryRun(catalog: RunSetupCatalog, current: RunSetupRequest | null): RunSetupRequest | null {
  if (!catalog.workloads.some(w => w.id === LEADERBOARD_WORKLOAD)) return initialRun(catalog);
  const run = leaderboardRun(catalog, current);
  if (!run) return null;
  const w = catalog.workloads.find(w => w.id === run.workload)!;
  return { ...run, level: Math.min(...w.levels), stacks: run.stacks.slice(0, 1),
    repetitions: 1, parallelism: 1, timeoutMinutes: 120, maxCostUsd: 20, pauseAfterDepth: null };
}

export const canReview = (request: RunSetupRequest): boolean => request.agents.length > 0 && request.stacks.length > 0;

export function selectGuidance(conditions: RunSetupCatalog['workloads'][number]['conditions'], sdk: string, dev: string): string[] {
  return conditions.filter(c => c.sdkSkills === (sdk === 'on')
    && c.devWorkflow === (dev === 'on')).map(c => c.id);
}

export function readRunForm(form: HTMLFormElement, catalog: RunSetupCatalog): RunSetupRequest {
  const data = new FormData(form);
  const workload = catalog.workloads.find(w => w.id === data.get('workload'))!;
  const custom = [...new Set(workload.agents.map(a => a.adapter))].flatMap(adapter => {
    const index = workload.agents.findIndex(a => a.adapter === adapter);
    const model = String(data.get(`custom-model-${index}`) ?? '').trim();
    if (!model) return [];
    const rate = (field: string) => {
      const value = String(data.get(`custom-${index}-${field}`) ?? '').trim();
      return value ? Number(value) : Number.NaN;
    };
    return [{ index, effort: String(data.get(`custom-effort-${index}`)) as RunSetupRequest['agents'][number]['effort'],
      model, pricing: { input: rate('input'), output: rate('output'),
        cacheWrite5m: rate('cacheWrite5m'), cacheWrite1h: rate('cacheWrite1h'), cacheRead: rate('cacheRead') },
      pricingSource: String(data.get(`custom-${index}-pricingSource`) ?? '').trim(),
      pricingCapturedAt: `${String(data.get(`custom-${index}-pricingCapturedAt`))}T00:00:00.000Z`,
      ...(data.get(`custom-${index}-maxOutputTokens`) ? { maxOutputTokens: rate('maxOutputTokens'),
        outputLimitSource: String(data.get(`custom-${index}-outputLimitSource`) ?? '').trim() } : {}),
      ...(data.get(`custom-${index}-providerRoute`) ? { providerRoute: String(data.get(`custom-${index}-providerRoute`)).trim() } : {}) }];
  });
  return { key: String(data.get('key')), workload: String(data.get('workload')), workloadSha256: String(data.get('workloadSha256')),
    level: Number(data.get('level')), stacks: data.getAll('stack').map(String),
    agents: [...data.getAll('agent').map(index => ({ index: Number(index),
      effort: String(data.get(`effort-${index}`)) as RunSetupRequest['agents'][number]['effort'] })), ...custom],
    conditions: data.has('sdkSkills') ? selectGuidance(catalog.workloads.find(w => w.id === data.get('workload'))!.conditions,
      String(data.get('sdkSkills')), String(data.get('devWorkflow'))) : data.getAll('condition').map(String), repetitions: Number(data.get('repetitions')),
    productionQuality: data.has('productionQuality'),
    parallelism: Number(data.get('parallelism')), repairs: Number(data.get('repairs')),
    timeoutMinutes: Number(data.get('timeoutMinutes')), maxCostUsd: Number(data.get('maxCostUsd')),
    pauseAfterDepth: data.get('pauseAfterDepth') ? Number(data.get('pauseAfterDepth')) : null,
    credentials: { adapters: Object.fromEntries([...data].filter(([key, value]) =>
      key.startsWith('credential-') && value).map(([key, value]) => [key.slice(11), String(value)])) } };
}

export function runSetupPage(catalog: RunSetupCatalog | null, request: RunSetupRequest | null,
  review: RunSetupReview | null, error: string, canStart: boolean, mode: SetupMode = 'try'): string {
  const field = (label: string, input: string) => `<label><span>${label}</span>${input}</label>`;
  const option = (value: string | number, label: string, selected: boolean) =>
    `<option value="${esc(String(value))}"${selected ? ' selected' : ''}>${esc(label)}</option>`;
  const integer = (name: string, value: number, min = 1) => `<input name="${name}" type="number" min="${min}" step="1" value="${value}" required>`;
  const hidden = (name: string, value: string | number) => `<input type="hidden" name="${name}" value="${esc(String(value))}">`;
  const alert = error ? `<p class="err" role="alert">${esc(error)}</p>` : '';
  const head = '<div class="page setup"><div class="title"><h2>New study</h2></div>';
  if (!catalog) return head + '<p role="status">Loading setup…</p>' + alert + '</div>';
  if (!request || !catalog.workloads.length) return head + '<p>No runnable workloads are configured. Run appliance setup to install the workload presets.</p>'
    + catalog.errors.map(error => `<p class="err">${esc(error)}</p>`).join('') + '</div>';
  const w = catalog.workloads.find(w => w.id === request.workload)!;
  const hasLeaderboard = catalog.workloads.some(w => w.id === LEADERBOARD_WORKLOAD);
  const simple = mode !== 'custom' && w.id === LEADERBOARD_WORKLOAD;
  const shown: SetupMode = simple ? mode : 'custom';
  const modeChip = (chip: SetupMode, label: string) => `<button type="button" class="chip sm${shown === chip ? ' on' : ''}"`
    + ` aria-pressed="${shown === chip}" data-setup-mode="${chip}">${label}</button>`;
  const delivery = { progressive: 'Progressive dependency graph', feature: 'One ready feature at a time',
    'all-at-once': 'Full graph in one build' }[w.workSelection as string] ?? w.workSelection;
  const splitGuidance = w.conditions.length === 4
    && new Set(w.conditions.map(c => `${c.sdkSkills}:${c.devWorkflow}`)).size === 4;
  const guidanceChoice = (key: 'sdkSkills' | 'devWorkflow', label: string) => {
    const value = w.conditions.find(c => request.conditions.includes(c.id))?.[key] ? 'on' : 'off';
    return field(label, `<select name="${key}">${[['on', 'On'], ['off', 'Off']]
      .map(([id, text]) => option(id!, text!, id === value)).join('')}</select>`);
  };
  const model = (index: number) => w.agents[index]!;
  const customModel = (adapter: string) => request.agents.find(a => a.model
    && w.agents[a.index]?.adapter === adapter);
  const customRow = (adapter: string) => {
    const index = w.agents.findIndex(a => a.adapter === adapter);
    const value = customModel(adapter);
    const fields = { pricingSource: value?.pricingSource, maxOutputTokens: value?.maxOutputTokens,
      outputLimitSource: value?.outputLimitSource, providerRoute: value?.providerRoute };
    const input = (key: keyof typeof fields, label: string, type = 'text') => field(label,
      `<input name="custom-${index}-${key}" type="${type}" value="${esc(String(fields[key] ?? ''))}">`);
    const rate = (key: keyof NonNullable<NonNullable<typeof value>['pricing']>, label: string) => field(label,
      `<input name="custom-${index}-${key}" type="number" min="0" step="any" value="${Number.isFinite(value?.pricing?.[key]) ? value!.pricing![key] : ''}">`);
    return `<details${value ? ' open' : ''}><summary>Add ${esc(adapter)} model</summary>`
      + `<p><button class="btn" type="button" data-model-discovery="${esc(adapter)}">Find provider models</button> `
      + `<span data-model-discovery-status="${esc(adapter)}"></span></p><div class="setup-fields">`
      + field('Model ID', `<input name="custom-model-${index}" list="models-${esc(adapter)}" value="${esc(value?.model ?? '')}" autocomplete="off">`
        + `<datalist id="models-${esc(adapter)}"></datalist>`)
      + field('Reasoning', `<select name="custom-effort-${index}">${['low', 'medium', 'high', 'xhigh', 'max'].map(e => option(e, e, e === (value?.effort ?? 'medium'))).join('')}</select>`)
      + rate('input', 'Input / million tokens (USD)') + rate('output', 'Output / million tokens (USD)')
      + rate('cacheWrite5m', '5-minute cache write') + rate('cacheWrite1h', '1-hour cache write')
      + rate('cacheRead', 'Cache read') + input('pricingSource', 'Pricing source (URL)', 'url')
      + field('Pricing checked on', `<input name="custom-${index}-pricingCapturedAt" type="date" value="${esc(value?.pricingCapturedAt?.slice(0, 10) ?? new Date().toISOString().slice(0, 10))}">`)
      + (adapter === 'codex' || adapter === 'openrouter' || adapter === 'grok-build' || adapter === 'antigravity'
        ? input('maxOutputTokens', adapter === 'openrouter' ? 'Maximum output tokens' : 'Documented model maximum output tokens', 'number')
          + input('outputLimitSource', 'Output limit source (URL)', 'url') : '')
      + (adapter === 'openrouter' ? input('providerRoute', 'Provider route') : '')
      + '</div></details>';
  };
  if (review) {
    const rows = [
      ['Workload', `${w.title} · Level ${request.level}`],
      ['Work delivery', delivery],
      ['Stacks', request.stacks.map(stackLabel).join(', ')],
      ['Models', request.agents.map(a => `${modelLabel(a.model ?? model(a.index).model)} (${a.effort})`).join(', ')],
      ['Guidance', request.conditions.map(id => guidanceLabel(w.conditions.find(c => c.id === id)!.guidance)).join(', ')],
      ['Production-quality app', request.productionQuality ? 'Requested' : 'Not requested'],
      ['Runs', `${review.attempts} ${review.attempts === 1 ? 'run' : 'runs'} · ${request.repetitions} each · ${review.parallelism} at once`],
      ['Repairs', `${request.repairs} per run`],
      ['Limits', `${request.timeoutMinutes} minutes and ${money(request.maxCostUsd)} per run`],
      ['Total cost cap', money(review.maxCostUsd)],
      ['Pause', request.pauseAfterDepth ? `After level ${request.pauseAfterDepth}` : 'None'],
      ['Account', review.authentication.map(a => `${a.adapter}: ${a.profile ? `${a.profile.id} (${a.profile.mode})` : `appliance default (${a.source})`}`).join(', ')],
    ];
    return head + '<h3>Review study</h3><dl class="setup-review">' + rows.map(([key, value]) =>
      `<dt>${esc(key!)}</dt><dd>${esc(value!)}</dd>`).join('') + '</dl>'
      + (review.qualification === 'pending' ? '<p class="warning">Grading qualification is pending. Results will be provisional.</p>' : '')
      + '<p class="summary-note">Cost caps use recorded token pricing. Subscription usage is not an invoice charge.</p>'
      + `<details><summary>Recorded pricing and runtime</summary><pre>${esc(JSON.stringify({ pricing: review.pricing, runtime: review.runtime }, null, 2))}</pre></details>`
      + `<form data-run="setup-start" class="setup-actions"><button type="button" class="btn" data-setup-edit>Edit</button>`
      + '<button class="btn primary" type="submit">Start study</button></form>' + alert + '</div>';
  }
  const chosen = (index: number) => request.agents.find(a => a.index === index && !a.model);
  const models = '<fieldset><legend>Models</legend>'
    + modelOrder(w).map(index => [w.agents[index]!, index] as const).map(([agent, index]) => `<div class="setup-model"><label><input type="checkbox" name="agent" value="${index}"${chosen(index) ? ' checked' : agent.ready ? '' : ' disabled'}>${esc(modelLabel(agent.model))}</label>`
      + (agent.ready ? '' : '<a class="setup-account" href="/accounts">Account not ready</a>')
      + (simple ? hidden(`effort-${index}`, agent.effort ?? 'medium')
        : `<select name="effort-${index}" aria-label="Reasoning for ${esc(agent.model)}">${['low', 'medium', 'high', 'xhigh', 'max'].map(e => option(e, e, e === (chosen(index)?.effort ?? agent.effort ?? 'medium'))).join('')}</select>`)
      + '</div>').join('')
    + '</fieldset><fieldset><legend>Stacks</legend><div class="setup-choices">'
    + w.stacks.map(id => `<label><input type="checkbox" name="stack" value="${esc(id)}"${request.stacks.includes(id) ? ' checked' : ''}>${esc(stackLabel(id))}</label>`).join('')
    + '</div></fieldset>';
  const actions = '<div class="setup-actions"><button class="btn primary" type="submit">Review study</button></div>' + alert + '</form></div>';
  const form = head + (canStart ? '' : '<p class="warning">This dashboard is read-only. Start the appliance to start a study.</p>')
    + (hasLeaderboard ? `<nav class="chips" aria-label="Study settings">${modeChip('try', 'Try it')}${modeChip('leaderboard', 'Leaderboard settings')}${modeChip('custom', 'Custom settings')}</nav>` : '')
    + `<form data-run="setup-review" class="setup-form"><input type="hidden" name="workloadSha256" value="${esc(request.workloadSha256)}">`;
  if (simple) return form + models
    + hidden('workload', w.id) + hidden('key', request.key) + hidden('level', request.level)
    + hidden('repetitions', request.repetitions) + hidden('maxCostUsd', request.maxCostUsd)
    + hidden('timeoutMinutes', request.timeoutMinutes) + hidden('parallelism', request.parallelism)
    + hidden('repairs', request.repairs) + hidden('pauseAfterDepth', '')
    + request.conditions.map(id => hidden('condition', id)).join('')
    + (request.productionQuality ? hidden('productionQuality', 'on') : '')
    + Object.entries(request.credentials.adapters ?? {}).map(([adapter, id]) => hidden(`credential-${adapter}`, id)).join('') + actions;
  return form + models + '<div class="setup-fields">'
    + field('Level', `<select name="level">${w.levels.map(n => option(n, String(n), n === request.level)).join('')}</select>`)
    + field('Runs each', integer('repetitions', request.repetitions))
    + field('Cost cap per run (USD)', `<input name="maxCostUsd" type="number" min="0.01" step="0.01" value="${request.maxCostUsd}" required>`)
    + field('Time limit (minutes)', integer('timeoutMinutes', request.timeoutMinutes))
    + '</div><details><summary>More settings</summary><div class="setup-more">'
    + '<div class="setup-fields">'
    + field('Workload', `<select name="workload">${catalog.workloads.map(a => option(a.id, a.title, a.id === w.id)).join('')}</select>`)
    + field('Work delivery', `<output>${esc(String(delivery))}</output>`)
    + '</div><fieldset><legend>App requirement</legend>'
    + `<label><input type="checkbox" name="productionQuality"${request.productionQuality ? ' checked' : ''}>Production-quality app</label>`
    + '<p>Build a production-quality application suitable for real users, not a prototype or demo.</p>'
    + '</fieldset><fieldset><legend>Spacetime guidance</legend>'
    + (splitGuidance ? '<div class="setup-fields">' + guidanceChoice('sdkSkills', 'SDK skills')
      + guidanceChoice('devWorkflow', 'Dev workflow') : '<div class="setup-choices">' + w.conditions.map(c => `<label><input type="checkbox" name="condition" value="${esc(c.id)}"${request.conditions.includes(c.id) ? ' checked' : ''}>${esc(guidanceLabel(c.guidance))}</label>`).join(''))
    + '</div></fieldset><div class="setup-fields">'
    + field('Runs at once', integer('parallelism', request.parallelism))
    + field('Repairs per run', integer('repairs', request.repairs, 0))
    + field('Pause', `<select name="pauseAfterDepth">${option('', 'No pause', request.pauseAfterDepth === null)}`
      + (w.workSelection === 'progressive' ? w.levels.filter(n => n < request.level).map(n => option(n, `After level ${n}`, request.pauseAfterDepth === n)).join('') : '') + '</select>')
    + field('Study name', `<input name="key" value="${esc(request.key)}" pattern="[a-z0-9][a-z0-9.-]{2,119}" required>`)
    + [...new Set(w.agents.map(a => a.adapter))].map(adapter => field(`${esc(adapter)} account`, `<select name="credential-${esc(adapter)}">${option('', 'Automatic', !request.credentials.adapters?.[adapter])}`
      + catalog.profiles.filter(p => p.provider === w.agents.find(a => a.adapter === adapter)?.provider).map(p => option(p.id, `${p.id} (${p.mode})`, p.id === request.credentials.adapters?.[adapter])).join('') + '</select>')).join('')
    + '</div>'
    + [...new Set(w.agents.filter(a => a.provider).map(a => a.adapter))].map(customRow).join('')
    + '</div></details>' + actions;
}
