import assert from 'node:assert/strict';
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import type { AddressInfo } from 'node:net';
import { AccountInUseError, accountStatuses, removeAccount, saveAccount } from '../appliance/accounts.js';
import { createDashboardServer } from '../dashboard/dashboard-server.js';
import { writeStateSecret } from '../appliance/state-volume.js';
import { accountsPage } from '../dashboard/public/views/accounts.js';
import { listCredentialProfiles } from '../src/agents/credential-profiles.js';
import { controllerInstance } from '../src/campaigns/campaign-lock.js';
import { submitExecutionJob } from '../src/campaigns/execution-jobs.js';
import { emptyArtifactIdentities, writeArtifact } from '../src/evidence/artifacts.js';
import { STACK_BENCH_ROOT } from '../src/package-root.js';

function appliance(t: { after(fn: () => void): void }) {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-accounts-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const registry = join(root, 'secrets', 'accounts.json');
  const env = { STACK_BENCH_STATE_ROOT: root, STACK_BENCH_CREDENTIAL_PROFILES_FILE: registry };
  const results = join(root, 'results');
  return { root, registry, env, results, secret: (name: string) => join(root, 'secrets', name),
    profiles: () => JSON.parse(readFileSync(registry, 'utf8')) };
}

const codex = (accountId: string, token: string) =>
  JSON.stringify({ auth_mode: 'chatgpt', tokens: { access_token: token, account_id: accountId } });

test('saving an account keeps its version until the account changes', t => {
  const { env, results, secret, profiles } = appliance(t);
  assert.deepEqual(listCredentialProfiles(env), []);
  assert.deepEqual(accountStatuses(env, env).map(a => [a.provider, a.mode, a.ready, a.editable]), [
    ['anthropic', null, false, true], ['openai', null, false, true], ['xai', null, false, true], ['google', null, false, true]]);
  saveAccount(env, results, { provider: 'anthropic', mode: 'api-key', secret: '  test-key-1\n' });
  assert.equal(readFileSync(secret('anthropic_api_key'), 'utf8'), 'test-key-1\n');
  const first = profiles().anthropic.version;
  assert.deepEqual(accountStatuses(env, env)[0],
    { provider: 'anthropic', mode: 'api-key', ready: true, editable: true });
  saveAccount(env, results, { provider: 'anthropic', mode: 'api-key', secret: 'test-key-1' });
  assert.equal(profiles().anthropic.version, first);
  saveAccount(env, results, { provider: 'anthropic', mode: 'api-key', secret: 'test-key-2' });
  const second = profiles().anthropic.version;
  assert.notEqual(second, first);
  saveAccount(env, results, { provider: 'anthropic', mode: 'subscription-token', secret: 'test-token' });
  assert.notEqual(profiles().anthropic.version, second);
  assert.equal(existsSync(secret('anthropic_api_key')), false, 'one account per provider');
  removeAccount(env, results, { provider: 'anthropic' });
  assert.deepEqual(profiles(), {});
  assert.equal(existsSync(secret('claude_subscription_token')), false);
  saveAccount(env, results, { provider: 'anthropic', mode: 'api-key', secret: 'test-key-1' });
  assert.notEqual(profiles().anthropic.version, first, 'a version is never reused after a remove');

  saveAccount(env, results, { provider: 'openai', mode: 'subscription-token', secret: codex('account-1', 'token-1') });
  const login = profiles().openai.version;
  saveAccount(env, results, { provider: 'openai', mode: 'subscription-token', secret: codex('account-1', 'token-2') });
  assert.equal(profiles().openai.version, login, 'a refreshed login is the same account');
  saveAccount(env, results, { provider: 'openai', mode: 'subscription-token', secret: codex('account-2', 'token-3') });
  assert.notEqual(profiles().openai.version, login);
});

test('changing or removing an account in use needs an explicit replace', t => {
  const { root, env, results, secret, profiles } = appliance(t);
  saveAccount(env, results, { provider: 'anthropic', mode: 'api-key', secret: 'test-key-1' });
  mkdirSync(join(results, 'plans'), { recursive: true });
  copyFileSync(join(STACK_BENCH_ROOT, 'tests/fixtures/campaign.deterministic.json'), join(results, 'plans/test.json'));
  submitExecutionJob(results, { key: 'queued-study', planFile: 'test.json', credentials: { default: 'anthropic' } });
  const inUse = (error: unknown) => error instanceof AccountInUseError && error.studies.join() === 'queued-study';
  assert.throws(() => saveAccount(env, results, { provider: 'anthropic', mode: 'api-key', secret: 'test-key-2' }), inUse);
  assert.throws(() => removeAccount(env, results, { provider: 'anthropic' }), inUse);
  assert.equal(readFileSync(secret('anthropic_api_key'), 'utf8'), 'test-key-1\n');
  const version = profiles().anthropic.version;
  saveAccount(env, results, { provider: 'anthropic', mode: 'api-key', secret: 'test-key-1' });
  saveAccount(env, results, { provider: 'anthropic', mode: 'api-key', secret: 'test-key-2', replace: true });
  assert.notEqual(profiles().anthropic.version, version);
  removeAccount(env, results, { provider: 'anthropic', replace: true });
  assert.deepEqual(profiles(), {});
  assert.ok(existsSync(join(root, 'results', 'jobs')));
});

test('a study on the login from appliance setup keeps it unless replaced', t => {
  const { env, results, secret } = appliance(t);
  mkdirSync(join(results, 'plans'), { recursive: true });
  copyFileSync(join(STACK_BENCH_ROOT, 'tests/fixtures/campaign.deterministic.json'), join(results, 'plans/test.json'));
  writeStateSecret('claude_subscription_token', 'setup-token', env.STACK_BENCH_STATE_ROOT);
  const job = submitExecutionJob(results, { key: 'setup-study', planFile: 'test.json' });
  const snapshot = join(results, 'jobs', job.id, 'plan.json');
  // Only the adapter matters here, and a paid plan cannot be submitted from a fixture.
  const planFor = (adapter: string) => writeFileSync(snapshot, JSON.stringify({ agents: [{ adapter }] }));
  planFor('claude-code');
  const inUse = (error: unknown) => error instanceof AccountInUseError && error.studies.join() === 'setup-study';
  assert.throws(() => saveAccount(env, results, { provider: 'anthropic', mode: 'api-key', secret: 'test-key' }), inUse);
  assert.throws(() => saveAccount(env, results, { provider: 'anthropic', mode: 'subscription-token', secret: 'other-token' }), inUse);
  assert.throws(() => removeAccount(env, results, { provider: 'anthropic' }), inUse);
  assert.equal(readFileSync(secret('claude_subscription_token'), 'utf8'), 'setup-token\n');
  assert.equal(existsSync(secret('anthropic_api_key')), false);

  saveAccount(env, results, { provider: 'anthropic', mode: 'subscription-token', secret: 'setup-token' });
  saveAccount(env, results, { provider: 'openai', mode: 'api-key', secret: 'test-key' });
  removeAccount(env, results, { provider: 'openai' });
  planFor('codex');
  saveAccount(env, results, { provider: 'anthropic', mode: 'subscription-token', secret: 'other-token' });
  planFor('claude-code');
  saveAccount(env, results, { provider: 'anthropic', mode: 'api-key', secret: 'test-key', replace: true });
  assert.equal(existsSync(secret('claude_subscription_token')), false);
});

test('a study started by campaign run keeps the setup login unless replaced', t => {
  const { env, results, secret } = appliance(t);
  writeStateSecret('claude_subscription_token', 'setup-token', env.STACK_BENCH_STATE_ROOT);
  const directory = join(results, 'campaigns', 'direct-study');
  mkdirSync(directory, { recursive: true });
  const plan = { id: 'direct-study', contentSha256: 'a'.repeat(64) };
  const planFor = (adapter: string) =>
    writeArtifact(join(directory, 'plan.json'), { kind: 'campaign_plan', id: `${plan.id}-plan`,
      identities: emptyArtifactIdentities(), payload: { ...plan, agents: [{ adapter }] } });
  const lock = join(directory, '.campaign.lock.json');
  writeFileSync(lock, JSON.stringify({ version: 2, campaignId: plan.id, campaignSha256: plan.contentSha256,
    ownerPid: process.pid, ownerInstance: controllerInstance(), ownershipMarkerSha256: 'b'.repeat(64),
    acquiredAt: new Date().toISOString() }));
  const inUse = (error: unknown) => error instanceof AccountInUseError && error.studies.join() === 'direct-study';
  planFor('codex');
  saveAccount(env, results, { provider: 'anthropic', mode: 'subscription-token', secret: 'other-token' });
  planFor('claude-code');
  assert.throws(() => saveAccount(env, results, { provider: 'anthropic', mode: 'api-key', secret: 'test-key' }), inUse);
  assert.throws(() => removeAccount(env, results, { provider: 'anthropic' }), inUse);
  rmSync(lock);
  removeAccount(env, results, { provider: 'anthropic' });
  assert.equal(existsSync(secret('claude_subscription_token')), false);
});

test('accounts from the credential profiles file are read-only, and bad requests never echo the secret', t => {
  const { registry, env, results, secret } = appliance(t);
  mkdirSync(join(registry, '..'), { recursive: true });
  writeFileSync(registry, JSON.stringify({ team: { provider: 'openai', mode: 'api-key', version: 'v1', secretFile: secret('team') },
    anthropic: { provider: 'anthropic', mode: 'api-key', version: 'v1', secretFile: secret('hand-written') } }));
  const statuses = accountStatuses(env, env);
  assert.equal(statuses.find(a => a.provider === 'openai')!.editable, false);
  assert.equal(statuses.find(a => a.provider === 'anthropic')!.editable, false, 'a hand-written entry named after its provider');
  assert.throws(() => saveAccount(env, results, { provider: 'openai', mode: 'api-key', secret: 'test-key' }),
    /credential profiles file/);
  assert.throws(() => saveAccount(env, results, { provider: 'anthropic', mode: 'api-key', secret: 'test-key' }),
    /credential profiles file/);
  assert.throws(() => removeAccount(env, results, { provider: 'openai' }), /credential profiles file/);
  assert.throws(() => saveAccount(env, results, { provider: 'xai', mode: 'api-key', secret: 'SYNTHETIC_ONLY', extra: 1 }),
    (error: Error) => error.message === 'The account request is not valid.');
  assert.throws(() => saveAccount(env, results, { provider: 'xai', mode: 'subscription-token', secret: 'SYNTHETIC_ONLY' }),
    (error: Error) => !error.message.includes('SYNTHETIC_ONLY'));
  assert.throws(() => accountStatuses({}, {}), /appliance/);
});

test('an appliance set up for one account shows it without a saved entry', t => {
  const { env } = appliance(t);
  const statuses = accountStatuses({ ...env, STACK_BENCH_AGENT_AUTH: 'api-key' }, { ...env, ANTHROPIC_API_KEY: 'test-key' });
  assert.deepEqual(statuses[0], { provider: 'anthropic', mode: 'api-key', ready: true, editable: true });
});

test('account routes need the appliance, the browser token and JSON', async t => {
  const { env, results, profiles } = appliance(t);
  const saved = { ...process.env };
  Object.assign(process.env, env);
  t.after(() => { for (const name of Object.keys(env)) delete process.env[name]; Object.assign(process.env, saved); });
  const listen = async (allowLaunch: boolean) => {
    const { server } = createDashboardServer({ resultsRoot: results, plansRoot: join(results, 'plans'), allowLaunch,
      token: 'test-token', launch: () => { throw new Error('no launches'); } });
    await new Promise<void>(resolve => server.listen(0, '127.0.0.1', resolve));
    t.after(() => server.close());
    return `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
  };
  const origin = await listen(true);
  const body = JSON.stringify({ provider: 'anthropic', mode: 'api-key', secret: 'test-key' });
  const post = (path: string, token = 'test-token', type = 'application/json') => fetch(origin + path,
    { method: 'POST', headers: { origin, 'content-type': type, 'x-stack-bench-token': token }, body });
  assert.equal((await post('/api/accounts', 'wrong')).status, 403);
  assert.equal((await post('/api/accounts', 'test-token', 'text/plain')).status, 415);
  assert.equal(existsSync(env.STACK_BENCH_CREDENTIAL_PROFILES_FILE), false);
  const response = await post('/api/accounts');
  assert.equal(response.status, 200);
  assert.doesNotMatch(await response.text(), /test-key/);
  assert.equal(profiles().anthropic.mode, 'api-key');
  assert.equal((await fetch(`${await listen(false)}/api/accounts`)).status, 503);
});

test('the accounts page shows the login field for each provider, and read-only states', () => {
  const accounts = [{ provider: 'anthropic', mode: 'api-key', ready: true, editable: true },
    { provider: 'openai', mode: null, ready: false, editable: true },
    { provider: 'xai', mode: 'subscription-token', ready: false, editable: false },
    { provider: 'google', mode: null, ready: false, editable: true }] as const;
  const view = { accounts: [...accounts], modes: { openai: 'subscription-token' as const }, conflict: null, error: '', canSave: true };
  const page = accountsPage(view);
  assert.match(page, /Ready/);
  assert.match(page, /auth\.json from codex login<\/span><input name="secret" type="file"/);
  assert.match(page, /Set in the credential profiles file/);
  assert.match(page, /Not ready/);
  assert.doesNotMatch(page, /read-only/);
  const readOnly = accountsPage({ ...view, canSave: false, conflict: { provider: 'anthropic', studies: ['queued-study'] } });
  assert.match(readOnly, /read-only/);
  assert.doesNotMatch(readOnly, /type="submit">/);
  assert.match(readOnly, /queued-study[^]*data-account-replace="anthropic"/);
});
