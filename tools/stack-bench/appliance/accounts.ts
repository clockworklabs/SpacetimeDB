import { randomUUID } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, rmSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { z } from 'zod';
import { credentialFingerprint, profileSchema } from '../src/agents/credential-profiles.js';
import { listExecutionJobs } from '../src/campaigns/execution-jobs.js';
import { adapterReadiness } from '../src/campaigns/run-setup.js';
import { normalizeStateSecret, writeStateFile, writeStateSecret } from './state-volume.js';

// One account per provider, saved from the dashboard. Each is a credential profile named after its
// provider, whose secret is the same file `set-secret` writes.
export const ACCOUNT_PROVIDERS = ['anthropic', 'openai', 'xai', 'google'] as const;
type Provider = typeof ACCOUNT_PROVIDERS[number];
type Mode = 'api-key' | 'subscription-token';
const SECRET: Record<Provider, Record<Mode, string>> = {
  anthropic: { 'api-key': 'anthropic_api_key', 'subscription-token': 'claude_subscription_token' },
  openai: { 'api-key': 'openai_api_key', 'subscription-token': 'codex_auth' },
  xai: { 'api-key': 'xai_api_key', 'subscription-token': 'grok_auth' },
  google: { 'api-key': 'gemini_api_key', 'subscription-token': 'agy_auth' },
};
const ADAPTER: Record<Provider, string> = { anthropic: 'claude-code', openai: 'codex', xai: 'grok-build', google: 'antigravity' };
// The single account an appliance without saved accounts uses, named by STACK_BENCH_AGENT_AUTH.
const SETUP_ACCOUNT: Record<string, [Provider, Mode]> = {
  'subscription-token': ['anthropic', 'subscription-token'], 'api-key': ['anthropic', 'api-key'],
  'openai-api-key': ['openai', 'api-key'], 'openai-account': ['openai', 'subscription-token'],
  'xai-api-key': ['xai', 'api-key'], 'grok-account': ['xai', 'subscription-token'],
  'gemini-api-key': ['google', 'api-key'], 'agy-account': ['google', 'subscription-token'],
};

export interface AccountStatus { provider: Provider; mode: Mode | null; ready: boolean; editable: boolean }

export class AccountInUseError extends Error {
  constructor(readonly studies: string[]) {
    super(`Studies that are queued or running use this account: ${studies.join(', ')}. Replacing it stops their runs.`);
  }
}

const saveSchema = z.strictObject({ provider: z.enum(ACCOUNT_PROVIDERS), mode: z.enum(['api-key', 'subscription-token']),
  secret: z.string().min(1), replace: z.boolean().optional() });
const removeSchema = z.strictObject({ provider: z.enum(ACCOUNT_PROVIDERS), replace: z.boolean().optional() });
type Registry = Record<string, z.infer<typeof profileSchema>>;

// A parse error can quote what was sent, and that includes the secret.
function parse<T>(schema: z.ZodType<T>, input: unknown): T {
  const parsed = schema.safeParse(input);
  if (!parsed.success) throw new Error('The account request is not valid.');
  return parsed.data;
}

function locations(env: NodeJS.ProcessEnv) {
  const registry = env.STACK_BENCH_CREDENTIAL_PROFILES_FILE;
  const root = env.STACK_BENCH_STATE_ROOT;
  if (!registry || !root) throw new Error('Accounts need the appliance.');
  return { registry, root };
}

function readRegistry(path: string): Registry {
  if (!existsSync(path)) return {};
  return z.record(z.string(), profileSchema).parse(JSON.parse(readFileSync(path, 'utf8')));
}

function writeRegistry(path: string, registry: Registry): void {
  mkdirSync(dirname(path), { recursive: true, mode: 0o700 });
  writeStateFile(path, `${JSON.stringify(registry, null, 2)}\n`);
}

// A changed secret stops every queued or running study that was admitted with the old one.
function studiesUsing(results: string, provider: Provider): string[] {
  const keys: string[] = [];
  let after = '';
  do {
    const page = listExecutionJobs(results, { after, limit: 200 });
    for (const { job, status } of page.jobs) {
      const { default: fallback, adapters = {}, attempts = {} } = job.credentials;
      if ((status === 'queued' || status === 'running')
        && [fallback, ...Object.values(adapters), ...Object.values(attempts)].includes(provider)) keys.push(job.key);
    }
    after = page.next ?? '';
  } while (after);
  return keys;
}

// The page writes only its own entry: named after the provider, with the secret in the set-secret file.
function own(registry: Registry, provider: Provider, root: string): Registry[string] | undefined {
  const entry = registry[provider];
  return entry && entry.provider === provider && !entry.upstream
    && entry.secretFile === join(root, 'secrets', SECRET[provider][entry.mode]) ? entry : undefined;
}

function foreignEntry(registry: Registry, provider: Provider, root: string): string | undefined {
  return Object.keys(registry).find(id => (id === provider || registry[id]!.provider === provider)
    && !(id === provider && own(registry, provider, root)));
}

function fingerprintOf(provider: Provider, mode: Mode, file: string): string | null {
  try { return credentialFingerprint({ provider, mode }, readFileSync(file, 'utf8').trim()); }
  catch { return null; }
}

// A new version for each account, never reused after a remove.
const newVersion = () => `${new Date().toISOString().replace(/[:.]/g, '-')}-${randomUUID().slice(0, 8)}`;

export function accountStatuses(env: NodeJS.ProcessEnv, runEnv: NodeJS.ProcessEnv): AccountStatus[] {
  const { registry, root } = locations(env);
  const profiles = readRegistry(registry);
  const ready = adapterReadiness(Object.values(ADAPTER), runEnv);
  const setup = SETUP_ACCOUNT[env.STACK_BENCH_AGENT_AUTH ?? 'subscription-token'];
  return ACCOUNT_PROVIDERS.map(provider => {
    const saved = Object.values(profiles).find(profile => profile.provider === provider);
    const fromSetup = setup?.[0] === provider && ready[ADAPTER[provider]] ? setup[1] : null;
    return { provider, mode: saved?.mode ?? fromSetup, ready: ready[ADAPTER[provider]] ?? false,
      editable: foreignEntry(profiles, provider, root) === undefined };
  });
}

export function saveAccount(env: NodeJS.ProcessEnv, results: string, input: unknown): void {
  const { provider, mode, secret, replace } = parse(saveSchema, input);
  const { registry: path, root } = locations(env);
  const registry = readRegistry(path);
  if (foreignEntry(registry, provider, root)) throw new Error('This account is set in the credential profiles file. Change it there.');
  const name = SECRET[provider][mode];
  const value = normalizeStateSecret(name, secret);
  const existing = own(registry, provider, root);
  // The file this login replaces, which appliance setup may also use.
  const previous = fingerprintOf(provider, mode, join(root, 'secrets', name));
  // The version changes only with the account, so saving a refreshed login keeps running studies going.
  const changed = (existing !== undefined && existing.mode !== mode)
    || previous !== credentialFingerprint({ provider, mode }, value);
  if (changed && !replace) {
    const studies = studiesUsing(results, provider);
    if (studies.length) throw new AccountInUseError(studies);
  }
  writeStateSecret(name, value, root);
  registry[provider] = { provider, mode, secretFile: join(root, 'secrets', name),
    version: existing && !changed ? existing.version : newVersion() };
  writeRegistry(path, registry);
  // One account per provider: the other kind of login goes, so nothing falls back to it.
  rmSync(join(root, 'secrets', SECRET[provider][mode === 'api-key' ? 'subscription-token' : 'api-key']), { force: true });
}

export function removeAccount(env: NodeJS.ProcessEnv, results: string, input: unknown): void {
  const { provider, replace } = parse(removeSchema, input);
  const { registry: path, root } = locations(env);
  const registry = readRegistry(path);
  if (foreignEntry(registry, provider, root)) throw new Error('This account is set in the credential profiles file. Change it there.');
  if (registry[provider] && !replace) {
    const studies = studiesUsing(results, provider);
    if (studies.length) throw new AccountInUseError(studies);
  }
  delete registry[provider];
  writeRegistry(path, registry);
  for (const name of Object.values(SECRET[provider])) rmSync(join(root, 'secrets', name), { force: true });
}
