import type { AccountStatus } from '../../../appliance/accounts.js';
import { esc } from '../format.js';

type Mode = 'api-key' | 'subscription-token';
const PROVIDER: Record<AccountStatus['provider'], { name: string; plan: string; planField: string; planFile: boolean }> = {
  anthropic: { name: 'Anthropic', plan: 'Claude plan', planField: 'Token from claude setup-token', planFile: false },
  openai: { name: 'OpenAI', plan: 'ChatGPT plan', planField: 'auth.json from codex login', planFile: true },
  xai: { name: 'xAI', plan: 'Grok plan', planField: 'auth.json from grok login', planFile: true },
  google: { name: 'Google', plan: 'Google AI plan', planField: 'Token file from agy sign-in', planFile: true },
};

export interface AccountsView {
  accounts: AccountStatus[] | null;
  // The kind of login chosen in each provider's form, before it is saved.
  modes: Partial<Record<AccountStatus['provider'], Mode>>;
  conflict: { provider: string; studies: string[] } | null;
  error: string;
  canSave: boolean;
}

export function modeLabel(provider: AccountStatus['provider'], mode: Mode): string {
  return mode === 'api-key' ? 'API key' : PROVIDER[provider].plan;
}

function row(account: AccountStatus, view: AccountsView): string {
  const { provider } = account;
  const info = PROVIDER[provider];
  const mode = view.modes[provider] ?? account.mode ?? 'api-key';
  const file = mode === 'subscription-token' && info.planFile;
  const label = mode === 'api-key' ? 'Key' : info.planField;
  const saved = account.mode ? modeLabel(provider, account.mode) : 'None';
  const state = account.mode ? `<span class="state ${account.ready ? 'done' : 'warn'}">${account.ready ? 'Ready' : 'Not ready'}</span>` : '<span></span>';
  const controls = !account.editable ? '<span class="account-note">Set in the credential profiles file</span>'
    : `<form data-run="account-save" data-provider="${esc(provider)}" class="account-form" autocomplete="off">`
      + `<select name="mode" aria-label="${esc(info.name)} account type">`
      + (['api-key', 'subscription-token'] as const).map(id =>
        `<option value="${id}"${id === mode ? ' selected' : ''}>${esc(modeLabel(provider, id))}</option>`).join('') + '</select>'
      + `<label><span>${esc(label)}</span>` + (file ? '<input name="secret" type="file" required>'
        : '<input name="secret" type="password" autocomplete="off" spellcheck="false" required>') + '</label>'
      + `<button class="btn primary" type="submit"${view.canSave ? '' : ' disabled'}>Save</button>`
      + `<button class="btn" type="button" data-account-remove="${esc(provider)}"${view.canSave && account.mode ? '' : ' disabled'}>Remove</button>`
      + '</form>';
  return `<div class="account" data-key="${esc(provider)}"><b>${esc(info.name)}</b><span>${esc(saved)}</span>${state}`
    + `${controls}</div>`;
}

export function accountsPage(view: AccountsView): string {
  const head = '<div class="page accounts"><div class="title"><h2>Accounts</h2></div>';
  const conflict = view.conflict
    ? `<p class="err" role="alert">${esc(PROVIDER[view.conflict.provider as AccountStatus['provider']]?.name ?? view.conflict.provider)}: `
      + `queued or running studies use this account: ${view.conflict.studies.map(esc).join(', ')}. Replacing it stops their runs.</p>`
      + `<button class="btn" type="button" data-account-replace="${esc(view.conflict.provider)}">Replace anyway</button>` : '';
  const alert = (view.error ? `<p class="err" role="alert">${esc(view.error)}</p>` : '') + conflict;
  if (!view.accounts) return head + alert + (alert ? '' : '<p role="status">Loading accounts…</p>') + '</div>';
  return head + (view.canSave ? '' : '<p class="warning">This dashboard is read-only. Start the appliance to change accounts.</p>')
    + '<div class="account-list">' + view.accounts.map(account => row(account, view)).join('') + '</div>' + alert + '</div>';
}
