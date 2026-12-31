import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { EventEmitter, once } from 'node:events';
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { Agent as HttpAgent, request as httpRequest, createServer } from 'node:http';
import type { IncomingHttpHeaders, OutgoingHttpHeaders, Server } from 'node:http';
import { connect, createServer as createNetServer } from 'node:net';
import type { Socket } from 'node:net';
import { tmpdir } from 'node:os';
import { connect as tlsConnect } from 'node:tls';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { zstdCompressSync } from 'node:zlib';
import test from 'node:test';
import { gzipSync } from 'node:zlib';

import { brokerHostname, brokerProtocol, imageTokenAdjustment } from '../container/broker-protocols.js';
import { createCredentialBroker, heartbeatStale } from '../container/credential-broker.js';
import { noUnpriced, readCredentialBrokerLedger, reconcileCredentialBrokerReceipt, writeCredentialBrokerLedger }
  from '../container/credential-broker-accounting.js';
import type { BrokerConfig, BrokerLedger, BrokerMode, UnpricedReason }
  from '../container/credential-broker-accounting.js';
import { brokerDeathMessage, credentialBrokerDiagnostics, lookupCertificate, startCredentialBroker, stopCredentialBroker,
  watchCredentialBroker }
  from '../container/credential-broker-process.js';
import type { BrokerContainerState, BrokerDeath, CredentialBroker, CredentialBrokerHandle }
  from '../container/credential-broker-process.js';
import type { BrokerStats } from '../container/credential-broker.js';
import { compiledEntrypoint } from '../src/package-root.js';
import { validateAgentCostReceipt } from '../src/agents/agent-result-contract.js';
import { durableCostLedger, runCostEvidence } from '../src/evidence/cost-proof.js';

const NO_ESTIMATES = { 'no-usage': 0, 'response-aborted': 0, 'upstream-error': 0 };
const NO_UNPRICED = noUnpriced();
const PRICING_RATES = {
  input: 3, output: 15, cacheWrite5m: 3.75, cacheWrite1h: 6, cacheRead: 0.3,
};
const ONE_REQUEST_USAGE = { input_tokens: 100, output_tokens: 100,
  cache_read_input_tokens: 0, cache_creation_input_tokens: 0 };
const ZERO_USAGE = { input: 0, output: 0, cacheRead: 0, cacheWrite5m: 0, cacheWrite1h: 0 };
const ZERO_RAW_USAGE = { input_tokens: 0, output_tokens: 0, cache_read_input_tokens: 0,
  cache_creation_input_tokens: 0 };

interface SendOptions {
  method?: string;
  path?: string;
  headers?: OutgoingHttpHeaders;
  body?: string | Buffer;
}

interface SendResult {
  status: number | undefined;
  body: string;
}

interface SeenRequest {
  method: string | undefined;
  url: string | undefined;
  headers: IncomingHttpHeaders;
  body: string;
}

interface BrokerTestContext {
  brokerPort: number;
  sessionToken: string;
  credential: string;
  seen: SeenRequest[];
  stats: () => BrokerStats;
}

interface BrokerReady {
  pid: number;
  baseUrl: string;
  sessionToken: string;
  root: string;
  ledgerPath: string;
}

type BrokerTestConfig = Partial<Pick<BrokerConfig,
  'ledgerPath' | 'maxBudgetUsd' | 'pricingRates' | 'maxOutputTokens' | 'provider' | 'providerRoute' | 'accountId' | 'model'
  | 'upstream' | 'credentialPath'>> & {
    upstreamBody?: string | Buffer;
    upstreamStatus?: number;
    upstreamHeaders?: OutgoingHttpHeaders;
  };

function record(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function brokerReady(value: unknown): BrokerReady {
  if (!record(value) || typeof value.pid !== 'number' || typeof value.baseUrl !== 'string'
    || typeof value.sessionToken !== 'string' || typeof value.root !== 'string'
    || typeof value.ledgerPath !== 'string') {
    throw new Error('credential broker subprocess returned invalid readiness data');
  }
  return { pid: value.pid, baseUrl: value.baseUrl, sessionToken: value.sessionToken,
    root: value.root, ledgerPath: value.ledgerPath };
}

const listen = (server: Server): Promise<number> => new Promise((resolveListen, reject) => {
  server.once('error', reject);
  server.listen(0, '127.0.0.1', () => {
    const address = server.address();
    assert.ok(address && typeof address !== 'string');
    resolveListen(address.port);
  });
});

const close = (server: Server): Promise<void> => new Promise((resolveClose, reject) => {
  server.close(error => error ? reject(error) : resolveClose());
});

async function waitFor(predicate: () => boolean, timeoutMs = 2_000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (!predicate()) {
    if (Date.now() >= deadline) throw new Error('timed out waiting for broker state');
    await new Promise<void>(resolveWait => setTimeout(resolveWait, 10));
  }
}

function send(port: number, { method = 'POST', path = '/v1/messages', headers = {}, body = '{}' }:
  SendOptions = {}): Promise<SendResult> {
  return new Promise((resolveSend, reject) => {
    const request = httpRequest({ hostname: '127.0.0.1', port, method, path, headers }, response => {
      const chunks: Buffer[] = [];
      response.on('data', (chunk: Buffer) => chunks.push(chunk));
      response.on('end', () => resolveSend({ status: response.statusCode,
        body: Buffer.concat(chunks).toString('utf8') }));
    });
    request.once('error', reject);
    request.end(body);
  });
}

async function withBroker(mode: BrokerMode, body: (context: BrokerTestContext) => Promise<void>,
  config: BrokerTestConfig = {}): Promise<void> {
  const { upstreamBody = '{"ok":true}', upstreamStatus = 200, upstreamHeaders = {}, ...brokerConfig } = config;
  const seen: SeenRequest[] = [];
  const upstreamServer = createServer((request, response) => {
    const chunks: Buffer[] = [];
    request.on('data', (chunk: Buffer) => chunks.push(chunk));
    request.on('end', () => {
      seen.push({ method: request.method, url: request.url, headers: request.headers,
        body: Buffer.concat(chunks).toString('utf8') });
      response.writeHead(upstreamStatus, { 'content-type': 'application/json', ...upstreamHeaders });
      response.end(upstreamBody);
    });
  });
  const upstreamPort = await listen(upstreamServer);
  const sessionToken = 'session-token-value-1234567890';
  const credential = 'provider-secret-value-1234567890';
  const { server, stats } = createCredentialBroker({ mode, credential, sessionToken,
    model: 'test-model', maxOutputTokens: 4096, ...brokerConfig }, {
    requestUpstream: httpRequest,
    upstream: { protocol: 'http:', hostname: '127.0.0.1', port: upstreamPort },
  });
  const brokerPort = await listen(server);
  try { await body({ brokerPort, sessionToken, credential, seen, stats }); }
  finally { await close(server); await close(upstreamServer); }
}

test('credential broker rejects unauthorized and unsupported requests before upstream', async () => {
  await withBroker('api-key', async ({ brokerPort, sessionToken, seen, stats }) => {
    assert.equal((await send(brokerPort)).status, 401);
    assert.equal((await send(brokerPort, { method: 'GET',
      headers: { authorization: `Bearer ${sessionToken}` }, body: '' })).status, 404);
    assert.equal((await send(brokerPort, { path: '/v1/complete',
      headers: { authorization: `Bearer ${sessionToken}` } })).status, 404);
    assert.equal(seen.length, 0);
    assert.equal(stats().acceptedRequests, 0);
  });
});

// Seen live: agy lost a request with a broken pipe after a tool ran for six seconds. Node's
// default closes an idle connection after five seconds plus a one-second buffer.
test('the broker keeps an idle connection open for the next request', async () => {
  await withBroker('api-key', async ({ brokerPort, sessionToken }) => {
    const agent = new HttpAgent({ keepAlive: true, maxSockets: 1 });
    const localPort = () => new Promise<number>((resolvePort, reject) => {
      const request = httpRequest({ hostname: '127.0.0.1', port: brokerPort, method: 'POST', path: '/v1/messages', agent,
        headers: { authorization: `Bearer ${sessionToken}` } }, response => {
        const port = response.socket.localPort!;
        response.resume().on('end', () => resolvePort(port));
      });
      request.once('error', reject).end(JSON.stringify({ model: 'test-model', max_tokens: 1 }));
    });
    try {
      const first = await localPort();
      await new Promise(resolveWait => setTimeout(resolveWait, 7_000));
      assert.equal(await localPort(), first, 'the second request reuses the first connection');
    } finally { agent.destroy(); }
  });
});

// A spend cap does not change the capacity tier requested by the agent.
test('Anthropic requests preserve the selected capacity tier under a cap', async () => {
  for (const maxBudgetUsd of [1, null]) {
    for (const serviceTier of [undefined, 'auto', 'standard_only']) {
      await withBroker('api-key', async ({ brokerPort, sessionToken, seen }) => {
        const request = { model: 'test-model', max_tokens: 1,
          ...(serviceTier === undefined ? {} : { service_tier: serviceTier }) };
        assert.equal((await send(brokerPort, { headers: { authorization: `Bearer ${sessionToken}` },
          body: JSON.stringify(request) })).status, 200);
        assert.equal(seen.length, 1);
        assert.deepEqual(JSON.parse(seen[0]!.body), request);
      }, { maxBudgetUsd, pricingRates: PRICING_RATES,
        upstreamBody: JSON.stringify({ usage: { ...ONE_REQUEST_USAGE, service_tier: 'standard' } }) });
    }
  }
});

// A maker's own Anthropic endpoint gets the same request under its path, keyed as its Claude Code guide sets it.
test('Anthropic-compatible upstreams receive the request under their path with a bearer key', async () => {
  for (const [upstream, prefix, hostname] of [['zai', '/api/anthropic', 'api.z.ai'],
    ['deepseek', '/anthropic', 'api.deepseek.com'], ['moonshot', '/anthropic', 'api.moonshot.ai']] as const) {
    await withBroker('api-key', async ({ brokerPort, sessionToken, credential, seen }) => {
      assert.equal((await send(brokerPort, { headers: { authorization: `Bearer ${sessionToken}` },
        body: JSON.stringify({ model: 'test-model', max_tokens: 1 }) })).status, 200);
      assert.equal(seen[0]!.url, `${prefix}/v1/messages`);
      assert.equal(seen[0]!.headers.authorization, `Bearer ${credential}`);
      assert.equal(seen[0]!.headers['x-api-key'], undefined);
    }, { upstream });
    assert.equal(brokerHostname({ mode: 'api-key', upstream }), hostname);
  }
});

// The CLI names the model in the path and sends the broker's token as its Gemini key.
test('Google requests reach the selected model with the real key and only file, shell and task tools', async () => {
  const path = '/v1beta/models/test-model:streamGenerateContent?alt=sse';
  const tools = [{ functionDeclarations: ['view_file', 'run_command', 'search_web', 'invoke_subagent', 'ask_question']
    .map(name => ({ name })) }];
  await withBroker('api-key', async ({ brokerPort, sessionToken, credential, seen }) => {
    const send_ = (to: string, body: Record<string, unknown>) => send(brokerPort, { path: to,
      headers: { 'x-goog-api-key': sessionToken, 'content-type': 'application/json' }, body: JSON.stringify(body) });
    assert.equal((await send_(path, { contents: [], tools })).status, 200);
    assert.equal(seen[0]!.url, path);
    assert.equal(seen[0]!.headers['x-goog-api-key'], credential);
    const forwarded = JSON.parse(seen[0]!.body);
    assert.deepEqual(forwarded.tools[0].functionDeclarations.map((tool: { name: string }) => tool.name),
      ['view_file', 'run_command']);
    assert.equal(forwarded.generationConfig.maxOutputTokens, 4096);
    // Another model, or a "title" call that is not one, never reaches Google.
    assert.equal((await send_('/v1beta/models/other-model:streamGenerateContent?alt=sse', { contents: [] })).status, 404);
    const title = '/v1beta/models/gemini-3.1-flash-lite-preview:streamGenerateContent?alt=sse';
    assert.equal((await send_(title, { contents: [], systemInstruction: { parts: [{ text: 'Write code.' }] } })).status, 400);
    assert.equal((await send_(title, { contents: [],
      systemInstruction: { parts: [{ text: 'You are a conversation title generator. Respond with a title.' }] } })).status, 200);
    assert.equal(seen.length, 2);
  }, { provider: 'google', upstreamBody: `data: ${JSON.stringify({ candidates: [],
    usageMetadata: { promptTokenCount: 10, candidatesTokenCount: 1, totalTokenCount: 11 } })}\r\n\r\n` });
  const protocol = brokerProtocol({ provider: 'google', mode: 'api-key', credential: 'x'.repeat(16),
    sessionToken: 'y'.repeat(16), model: 'test-model', maxOutputTokens: 4096 });
  const events = [{ candidates: [{ content: { parts: [{ text: 'a' }] } }] },
    { usageMetadata: { promptTokenCount: 1000, cachedContentTokenCount: 400, candidatesTokenCount: 50,
      thoughtsTokenCount: 30, totalTokenCount: 1080 } }].map(event => `data: ${JSON.stringify(event)}\r\n\r\n`).join('');
  assert.deepEqual(protocol.responseUsage(Buffer.from(events)), { input_tokens: 600, output_tokens: 80,
    cache_read_input_tokens: 400, cache_creation_input_tokens: 0, web_search_calls: 0, unpriced_reason: null });
  assert.equal(protocol.requestPricing({ tools: [{ googleSearch: {} }] }).requiresUsage, 'hosted-tool');
  assert.equal(protocol.requestPricing({ tools: [{ urlContext: {} }] }).unpriced, 'hosted-tool');
  assert.equal(brokerHostname({ provider: 'google', mode: 'api-key' }), 'generativelanguage.googleapis.com');
});

// With a Google account sign-in the CLI calls Code Assist: the model is named in a wrapper,
// account reads are POSTs forwarded unbilled, and each request carries the latest renewed token.
test('Google account requests reach Code Assist with the renewed token and only file, shell and task tools', async () => {
  const root = mkdtempSync(join(tmpdir(), 'agy-account-'));
  const credentialPath = join(root, 'credential');
  writeFileSync(credentialPath, 'renewed-token-value-1234567890');
  const call = '/v1internal:streamGenerateContent?alt=sse';
  const tools = [{ functionDeclarations: ['view_file', 'run_command', 'search_web', 'invoke_subagent']
    .map(name => ({ name })) }];
  const usageEvent = (usageMetadata: Record<string, number>) =>
    `data: ${JSON.stringify({ response: { candidates: [], usageMetadata }, traceId: 't' })}\r\n\r\n`;
  try {
    await withBroker('subscription-token', async ({ brokerPort, sessionToken, seen, stats }) => {
      const post = (to: string, body: Record<string, unknown>) => send(brokerPort, { path: to,
        headers: { authorization: `Bearer ${sessionToken}`, 'content-type': 'application/json' }, body: JSON.stringify(body) });
      assert.equal((await post('/v1internal:loadCodeAssist', { metadata: { ideType: 'ANTIGRAVITY' } })).status, 200);
      assert.deepEqual(JSON.parse(seen[0]!.body), { metadata: { ideType: 'ANTIGRAVITY' } });
      assert.equal((await post(call, { project: 'p', model: 'gemini-pro-agent', request: { contents: [], tools } })).status, 200);
      assert.equal(seen[1]!.url, call);
      const forwarded = JSON.parse(seen[1]!.body);
      assert.deepEqual(forwarded.request.tools[0].functionDeclarations.map((tool: { name: string }) => tool.name),
        ['view_file', 'run_command']);
      assert.equal(forwarded.request.generationConfig.maxOutputTokens, 4096);
      assert.equal(stats().billableRequests, 1);
      writeFileSync(credentialPath, 'later-token-value-1234567890');
      assert.equal((await post(call, { model: 'gemini-3.5-flash-lite',
        request: { contents: [], systemInstruction: { parts: [{ text: 'You are a conversation title generator.' }] } } })).status, 200);
      assert.deepEqual(seen.map(request => request.headers.authorization), ['Bearer renewed-token-value-1234567890',
        'Bearer renewed-token-value-1234567890', 'Bearer later-token-value-1234567890']);
      // Another model, and any other account call, never reaches Google.
      assert.equal((await post(call, { model: 'gemini-3.8-flash-high', request: { contents: [] } })).status, 400);
      assert.equal((await post('/v1internal:writeTrajectoryAcls', {})).status, 404);
      assert.equal(seen.length, 3);
    }, { provider: 'google', model: 'gemini-3.1-pro-preview-customtools', credentialPath, maxBudgetUsd: 10,
      pricingRates: PRICING_RATES, upstreamBody: usageEvent({ promptTokenCount: 10, candidatesTokenCount: 1 }) });
  } finally { rmSync(root, { recursive: true, force: true }); }
  const config = { provider: 'google', mode: 'subscription-token', credential: 'x'.repeat(16),
    sessionToken: 'y'.repeat(16), model: 'gemini-3.1-pro-preview-customtools', maxOutputTokens: 4096 } as const;
  assert.deepEqual(brokerProtocol(config).responseUsage(Buffer.from(usageEvent({ promptTokenCount: 1000,
    cachedContentTokenCount: 400, candidatesTokenCount: 50, thoughtsTokenCount: 30 }))), { input_tokens: 600,
    output_tokens: 80, cache_read_input_tokens: 400, cache_creation_input_tokens: 0, web_search_calls: 0,
    unpriced_reason: null });
  assert.throws(() => brokerProtocol({ ...config, model: 'test-model' }), /no Antigravity account model/);
  // The account names a model once per effort; another model's name is refused.
  const flash = brokerProtocol({ ...config, model: 'gemini-3.8-flash' });
  const generate = (model: string) => flash.parseRequest(
    Buffer.from(JSON.stringify({ model, request: { contents: [] } })), '/v1internal:streamGenerateContent');
  assert.equal(generate('gemini-3.8-flash-medium').model, 'gemini-3.8-flash-medium');
  assert.throws(() => generate('gemini-pro-agent'), /does not match/);
  const argon = brokerProtocol({ ...config, model: 'gemini-4-argon' }).parseRequest(
    Buffer.from(JSON.stringify({ model: 'gemini-4-argon-medium', request: { contents: [] } })), '/v1internal:streamGenerateContent');
  assert.equal(argon.model, 'gemini-4-argon-medium');
  // Seen live: the CLI asks a small model whether a running command waits for input. The broker
  // refused it 556 times in one study; it is forwarded as the title call is, by its own prompt.
  const helper = (text: string) => flash.parseRequest(Buffer.from(JSON.stringify({ model: 'gemini-2.5-flash-lite',
    request: { contents: [], systemInstruction: { parts: [{ text }] } } })), '/v1internal:streamGenerateContent');
  const waiting = helper('You are a classifier that determines if a terminal command is actively waiting for the user to type.');
  assert.equal(flash.sideCall!('/v1internal:streamGenerateContent', waiting), true);
  assert.throws(() => helper('Write the code for me.'), /does not match/);
  assert.equal(brokerHostname({ provider: 'google', mode: 'subscription-token' }), 'daily-cloudcode-pa.googleapis.com');
});

// The CLI checks its account against Google's user info service through its HTTPS proxy.
test('the broker answers the account check over its own certificate and tunnels every other host', async () => {
  const root = mkdtempSync(join(tmpdir(), 'agy-lookup-'));
  const seen: IncomingHttpHeaders[] = [];
  const google = createServer((request, response) => {
    seen.push(request.headers);
    response.writeHead(200, { 'content-type': 'application/json' });
    response.end(JSON.stringify({ id: '1234', email: 'person@example.com', verified_email: true, name: 'A Person', picture: 'p' }));
  });
  const echo = createNetServer(socket => socket.pipe(socket));
  try {
    const certificate = lookupCertificate(root, 'www.googleapis.com');
    const googlePort = await listen(google);
    const echoPort = await new Promise<number>(resolveListen => echo.listen(0, '127.0.0.1',
      () => resolveListen((echo.address() as { port: number }).port)));
    const sessionToken = 'session-token-value-1234567890';
    const { server } = createCredentialBroker({ provider: 'google', mode: 'subscription-token',
      credential: 'provider-secret-value-1234567890', sessionToken, model: 'gemini-3.1-pro-preview-customtools',
      maxOutputTokens: 4096, tlsKeyPath: certificate.keyPath, tlsCertPath: certificate.certPath },
    { requestUpstream: httpRequest, upstream: { protocol: 'http:', hostname: '127.0.0.1', port: googlePort } });
    const brokerPort = await listen(server);
    const proxyAuth = (token: string) => `Basic ${Buffer.from(`stack-bench:${token}`).toString('base64')}`;
    const connectStatus = (to: string, headers: Record<string, string>) =>
      new Promise<number>((resolveStatus, reject) => httpRequest({ hostname: '127.0.0.1', port: brokerPort,
        method: 'CONNECT', path: to, headers }).on('connect', (response, socket) => {
        socket.destroy(); resolveStatus(response.statusCode ?? 0);
      }).on('error', reject).end());
    const tunnel = (to: string) => new Promise<Socket>((resolveTunnel, reject) => httpRequest({ hostname: '127.0.0.1',
      port: brokerPort, method: 'CONNECT', path: to, headers: { 'proxy-authorization': proxyAuth(sessionToken) } })
      .on('connect', (response, socket) => response.statusCode === 200 ? resolveTunnel(socket)
        : reject(new Error(`CONNECT ${to} returned ${response.statusCode}`)))
      .on('error', reject).end());
    // Only the session opens a tunnel, and a malformed target is refused without stopping the broker.
    assert.equal(await connectStatus(`127.0.0.1:${echoPort}`, {}), 407);
    assert.equal(await connectStatus(`127.0.0.1:${echoPort}`, { 'proxy-authorization': proxyAuth('wrong-token') }), 407);
    for (const target of ['127.0.0.1:abc', '127.0.0.1:0', '127.0.0.1:70000', '::1:443']) {
      assert.equal(await connectStatus(target, { 'proxy-authorization': proxyAuth(sessionToken) }), 400, target);
    }
    const lookup = async (token: string) => {
      const secure = tlsConnect({ socket: await tunnel('www.googleapis.com:443'), servername: 'www.googleapis.com',
        ca: certificate.authority });
      secure.write(`GET /oauth2/v2/userinfo HTTP/1.1\r\nHost: www.googleapis.com\r\nAuthorization: Bearer ${token}\r\nConnection: close\r\n\r\n`);
      const chunks: Buffer[] = [];
      for await (const chunk of secure) chunks.push(chunk as Buffer);
      return Buffer.concat(chunks).toString('utf8');
    };
    const answer = await lookup(sessionToken);
    assert.match(answer, /^HTTP\/1\.1 200/);
    assert.deepEqual(JSON.parse(answer.slice(answer.indexOf('\r\n\r\n') + 4)),
      { id: '1234', email: 'agent@stack-bench.invalid', verified_email: true });
    assert.equal(seen[0]!.authorization, 'Bearer provider-secret-value-1234567890');
    assert.match(await lookup('wrong-token'), /^HTTP\/1\.1 404/);
    assert.equal(seen.length, 1);
    const other = await tunnel(`127.0.0.1:${echoPort}`);
    other.write('ping');
    assert.equal(String((await once(other, 'data'))[0]), 'ping');
    other.destroy();
    await close(server);
  } finally {
    await close(google);
    echo.close();
    rmSync(root, { recursive: true, force: true });
  }
});

// Remote and file-backed content remains available; its extra input is unpriced.
test('Anthropic forwards nested remote content and retains unpriced spend', async t => {
  for (const source of [{ type: 'url', url: 'https://example.test/content' },
    { type: 'file', file_id: 'file-content' }]) {
    for (const type of ['image', 'document']) {
      for (const capped of [true, false]) {
        await t.test(`${type}-${source.type}-${capped ? 'capped' : 'uncapped'}`, async () => {
          const root = mkdtempSync(join(tmpdir(), 'anthropic-remote-budget-'));
          const ledgerPath = join(root, 'ledger.json');
          try {
            await withBroker('api-key', async ({ brokerPort, sessionToken, seen }) => {
              const request = { model: 'test-model', max_tokens: 1,
                messages: [{ role: 'user', content: [{ type: 'tool_result', tool_use_id: 'tool1',
                  content: [{ type, source }] }] }] };
              const response = await send(brokerPort, { headers: { authorization: `Bearer ${sessionToken}` },
                body: JSON.stringify(request) });
              assert.equal(response.status, 200);
              assert.equal(seen.length, 1);
              assert.deepEqual(JSON.parse(seen[0]!.body), request);
              const ledger = readCredentialBrokerLedger(ledgerPath);
              if (capped) {
                assert.equal(ledger.billableRequests, 1);
                assert.equal(ledger.unpricedBillableRequests, 1);
                assert.equal(ledger.unpricedByReason['unpriced-input'], 1);
                assert.equal(ledger.providerFailure, null);
              }
            }, { ledgerPath, maxBudgetUsd: capped ? 1 : null, pricingRates: PRICING_RATES,
              upstreamBody: JSON.stringify({ usage: ONE_REQUEST_USAGE }) });
          } finally { rmSync(root, { recursive: true, force: true }); }
        });
      }
    }
  }
});

test('Anthropic broker forwards server-side features and marks spend it cannot price', async () => {
  const request = { model: 'test-model', max_tokens: 1, messages: [{ role: 'user', content: 'hello' }] };
  const webSearch = { tools: [{ type: 'web_search_20250305', name: 'web_search' }] };
  const usage = (extra: Record<string, unknown> = {}) => JSON.stringify({ usage: { ...ONE_REQUEST_USAGE, ...extra } });
  const cases: Array<{ override: Record<string, unknown>; upstreamBody: string; reason: UnpricedReason | null;
    estimated?: boolean }> = [
    { override: webSearch, upstreamBody: usage({ server_tool_use: { web_search_requests: 2 } }), reason: 'server-tool' },
    { override: webSearch, upstreamBody: usage({ server_tool_use: { web_search_requests: 0 } }), reason: null },
    { override: webSearch, upstreamBody: usage(), reason: null },
    { override: webSearch, upstreamBody: JSON.stringify({ content: [{ type: 'server_tool_use', name: 'web_search' }],
      usage: ONE_REQUEST_USAGE }), reason: 'server-tool' },
    { override: { tools: [{ type: 'web_fetch_20250910', name: 'web_fetch' }] },
      upstreamBody: usage({ server_tool_use: { web_fetch_requests: 1 } }), reason: 'server-tool' },
    { override: webSearch, upstreamBody: '{"ok":true}', reason: 'server-tool', estimated: true },
    { override: { mcp_servers: [{ type: 'url', url: 'https://mcp.example', name: 'remote' }] },
      upstreamBody: usage(), reason: 'mcp' },
    { override: { container: 'container-id' }, upstreamBody: usage(), reason: 'container' },
    { override: { speed: 'fast' }, upstreamBody: usage(), reason: 'speed' },
    { override: { service_tier: 'priority' }, upstreamBody: usage({ service_tier: 'priority' }), reason: 'service-tier' },
    { override: { service_tier: 'auto' }, upstreamBody: usage({ service_tier: 'standard' }), reason: null },
    { override: { tools: [{ name: 'Bash', description: 'Run a command', input_schema: { type: 'object' } },
      { type: 'custom', name: 'Edit', input_schema: { type: 'object' } }] }, upstreamBody: usage(), reason: null },
  ];
  for (const { override, upstreamBody, reason, estimated = false } of cases) {
    const root = mkdtempSync(join(tmpdir(), 'stack-bench-broker-unpriced-'));
    const ledgerPath = join(root, 'ledger.json');
    try {
      await withBroker('api-key', async ({ brokerPort, sessionToken, seen }) => {
        const body = JSON.stringify({ ...request, ...override });
        assert.equal((await send(brokerPort, { headers: { authorization: `Bearer ${sessionToken}`,
          'content-type': 'application/json' }, body })).status, 200, body);
        assert.equal(seen.length, 1);
        assert.deepEqual(JSON.parse(seen[0]!.body), { ...request, ...override });
        const ledger = readCredentialBrokerLedger(ledgerPath, { model: 'test-model', maxBudgetUsd: 1 });
        assert.equal(ledger.complete, true);
        assert.equal(ledger.unpricedBillableRequests, reason ? 1 : 0, body);
        assert.deepEqual(ledger.unpricedByReason, reason ? { ...NO_UNPRICED, [reason]: 1 } : NO_UNPRICED);
        assert.equal(ledger.estimatedBillableRequests, estimated ? 1 : 0);
        // The CLI can report server-tool fees above the broker's priced figure.
        const reconciled = reconcileCredentialBrokerReceipt({ ledger,
          cliResult: { type: 'result', is_error: false, total_cost_usd: 0.0218,
            usage: estimated ? ZERO_RAW_USAGE : ONE_REQUEST_USAGE },
          model: 'test-model', maxBudgetUsd: 1, pricingRates: PRICING_RATES });
        assert.equal(reconciled.ok, true, reconciled.receipt.error ?? undefined);
        const { receipt } = reconciled;
        assert.equal(receipt.reconciled, true);
        assert.equal(receipt.schemaVersion, 4);
        assert.equal(receipt.exact, reason === null && !estimated);
        assert.equal(receipt.unpricedRequests, reason ? 1 : 0);
        assert.deepEqual(receipt.unpricedByReason, ledger.unpricedByReason);
        assert.equal(receipt.costUsd, ledger.spentUsd);
        assert.equal(receipt.cliCostUsd, 0.0218);
        assert.equal(reconciled.result.terminal_reason, undefined);
        validateAgentCostReceipt(receipt, 'test-model', 'receipt');
        const run = { totals: { costUsd: receipt.costUsd, costComplete: true }, levels: [{ level: 1,
          buildSessions: [{ costUsd: receipt.costUsd, costComplete: true, costReceipts: [{ invocation: 1, receipt }] }] }] };
        const cost = durableCostLedger(run);
        assert.equal(cost.complete, true);
        assert.equal(cost.priced, reason === null);
        assert.deepEqual(runCostEvidence(run), reason === null
          ? { status: estimated ? 'upper-bound' : 'exact', costUsd: receipt.costUsd }
          : estimated ? { status: 'unknown', costUsd: null }
            : { status: 'unknown', costUsd: null, lowerBoundUsd: receipt.costUsd });
      }, { ledgerPath, maxBudgetUsd: 1, pricingRates: PRICING_RATES, upstreamBody });
    } finally { rmSync(root, { recursive: true, force: true }); }
  }
});

test('credential broker rejects an unauthorized request before its body completes', async () => {
  await withBroker('api-key', async ({ brokerPort }) => {
    const result = await new Promise<SendResult>((resolveResult, reject) => {
      const request = httpRequest({ hostname: '127.0.0.1', port: brokerPort,
        method: 'POST', path: '/v1/messages', headers: { 'content-length': '1000000' } }, response => {
        const chunks: Buffer[] = [];
        response.on('data', (chunk: Buffer) => chunks.push(chunk));
        response.on('end', () => resolveResult({ status: response.statusCode,
          body: Buffer.concat(chunks).toString('utf8') }));
      });
      request.once('error', reject);
      request.write('{');
    });
    assert.deepEqual(result, { status: 401, body: 'unauthorized' });
  });
});

test('credential broker survives a downstream disconnect and settles exact upstream usage', async () => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-broker-disconnect-'));
  const ledgerPath = join(root, 'ledger.json');
  const upstreamServer = createServer((request, response) => {
    request.resume();
    request.on('end', () => {
      response.writeHead(200, { 'content-type': 'application/json' });
      response.write('{"usage":');
      setTimeout(() => response.end(`${JSON.stringify(ONE_REQUEST_USAGE)}}`), 25);
    });
  });
  const upstreamPort = await listen(upstreamServer);
  const sessionToken = 'session-token-value-1234567890';
  const { server, stats } = createCredentialBroker({ mode: 'api-key',
    credential: 'provider-secret-value-1234567890', sessionToken,
    ledgerPath, model: 'test-model', maxOutputTokens: 4096,
    maxBudgetUsd: 1, pricingRates: PRICING_RATES }, {
    requestUpstream: httpRequest,
    upstream: { protocol: 'http:', hostname: '127.0.0.1', port: upstreamPort },
  });
  const brokerPort = await listen(server);
  const requestOptions = { hostname: '127.0.0.1', port: brokerPort, method: 'POST',
    path: '/v1/messages', headers: { authorization: `Bearer ${sessionToken}`,
      'content-type': 'application/json' } };
  try {
    await new Promise<void>((resolveRequest, reject) => {
      const request = httpRequest(requestOptions, response => {
        response.once('data', () => { response.destroy(); resolveRequest(); });
      });
      request.once('error', reject);
      request.end('{"model":"test-model","max_tokens":1000}');
    });
    await waitFor(() => stats().completedBillableRequests === 1);
    const second = await send(brokerPort, {
      headers: requestOptions.headers,
      body: '{"model":"test-model","max_tokens":1000}',
    });
    assert.equal(second.status, 200);
    assert.deepEqual(stats(), { acceptedRequests: 2, billableRequests: 2,
      completedBillableRequests: 2, estimatedBillableRequests: 0, estimatedByReason: NO_ESTIMATES,
      spentUsd: 0.0036, reservedUsd: 0 });
    assert.equal(readCredentialBrokerLedger(ledgerPath,
      { model: 'test-model', maxBudgetUsd: 1 }).complete, true);
  } finally {
    await close(server);
    await close(upstreamServer);
    rmSync(root, { recursive: true, force: true });
  }
});

test('a Gemini stream cut off part way is charged its last reported usage', async () => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-broker-cut-'));
  const event = (usageMetadata: Record<string, number>) => `data: ${JSON.stringify({ usageMetadata })}\r\n\r\n`;
  const upstreamServer = createServer((request, response) => {
    request.resume();
    request.on('end', () => {
      response.writeHead(200, { 'content-type': 'text/event-stream' });
      response.write(event({ promptTokenCount: 1000, thoughtsTokenCount: 20 })
        + event({ promptTokenCount: 1000, candidatesTokenCount: 30, thoughtsTokenCount: 20 }) + 'data: {"usageMeta');
      setTimeout(() => response.socket?.destroy(), 25);
    });
  });
  const upstreamPort = await listen(upstreamServer);
  const sessionToken = 'session-token-value-1234567890';
  const { server, stats } = createCredentialBroker({ provider: 'google', mode: 'api-key',
    credential: 'provider-secret-value-1234567890', sessionToken, ledgerPath: join(root, 'ledger.json'),
    model: 'test-model', maxOutputTokens: 4096, maxBudgetUsd: 1, pricingRates: PRICING_RATES }, {
    requestUpstream: httpRequest,
    upstream: { protocol: 'http:', hostname: '127.0.0.1', port: upstreamPort },
  });
  const brokerPort = await listen(server);
  try {
    // The cut-off response never ends, so the client is not awaited.
    void send(brokerPort, { path: '/v1beta/models/test-model:streamGenerateContent?alt=sse',
      headers: { 'x-goog-api-key': sessionToken, 'content-type': 'application/json' }, body: '{"contents":[]}' })
      .catch(() => null);
    await waitFor(() => stats().completedBillableRequests === 1);
    assert.equal(stats().estimatedBillableRequests, 0);
    assert.equal(stats().spentUsd, 0.00375);
  } finally {
    await close(server);
    await close(upstreamServer);
    rmSync(root, { recursive: true, force: true });
  }
});

test('credential broker survives malformed client socket input', async () => {
  await withBroker('api-key', async ({ brokerPort, sessionToken }) => {
    await new Promise<void>((resolveSocket, reject) => {
      const socket = connect({ host: '127.0.0.1', port: brokerPort });
      socket.once('connect', () => socket.write('not-http\r\n\r\n'));
      socket.once('data', () => socket.destroy());
      socket.once('close', () => resolveSocket());
      socket.once('error', reject);
    });
    const result = await send(brokerPort, {
      headers: { authorization: `Bearer ${sessionToken}` },
      body: '{"model":"test-model","max_tokens":1}',
    });
    assert.equal(result.status, 200);
  });
});

for (const mode of ['api-key', 'subscription-token'] satisfies BrokerMode[]) {
  test(`credential broker replaces the session credential for ${mode}`, async () => {
    await withBroker(mode, async ({ brokerPort, sessionToken, credential, seen, stats }) => {
      const result = await send(brokerPort, {
        path: '/v1/messages?beta=true',
        headers: { authorization: `Bearer ${sessionToken}`, 'content-type': 'application/json' },
        body: '{"model":"test-model","max_tokens":1024}',
      });
      assert.deepEqual(result, { status: 200, body: '{"ok":true}' });
      assert.equal(seen.length, 1);
      const forwarded = seen[0];
      assert.ok(forwarded);
      assert.equal(forwarded.url, '/v1/messages?beta=true');
      assert.equal(forwarded.body, '{"model":"test-model","max_tokens":1024}');
      if (mode === 'api-key') {
        assert.equal(forwarded.headers['x-api-key'], credential);
        assert.equal(forwarded.headers.authorization, undefined);
      } else {
        assert.equal(forwarded.headers.authorization, `Bearer ${credential}`);
        assert.equal(forwarded.headers['x-api-key'], undefined);
      }
      assert.doesNotMatch(JSON.stringify(forwarded.headers), new RegExp(sessionToken));
      assert.equal(stats().acceptedRequests, 1);
    });
  });
}

test('credential broker limits body size without truncating authorized sessions at 512 requests', async () => {
  const root = mkdtempSync(join(tmpdir(), 'broker-local-limit-'));
  const ledgerPath = join(root, 'ledger.json');
  const seen: string[] = [];
  const upstreamServer = createServer((request, response) => {
    request.resume();
    request.on('end', () => {
      assert.ok(request.url);
      seen.push(request.url);
      response.end('ok');
    });
  });
  const upstreamPort = await listen(upstreamServer);
  const sessionToken = 'session-token-value-1234567890';
  const { server } = createCredentialBroker({ mode: 'api-key', ledgerPath,
    credential: 'provider-secret-value-1234567890', sessionToken,
    model: 'test-model', maxOutputTokens: 4096 }, {
    requestUpstream: httpRequest,
    upstream: { protocol: 'http:', hostname: '127.0.0.1', port: upstreamPort },
    maxRequestBytes: 64,
  });
  const brokerPort = await listen(server);
  const headers = { authorization: `Bearer ${sessionToken}` };
  try {
    assert.equal((await send(brokerPort, { headers, body: 'x'.repeat(65) })).status, 413);
    for (let index = 0; index < 513; index++) {
      assert.equal((await send(brokerPort, { headers,
        body: '{"model":"test-model","max_tokens":1}' })).status, 200);
    }
    assert.equal(seen.length, 513);
    assert.equal(readCredentialBrokerLedger(ledgerPath).providerFailure, null);
  } finally {
    await close(server);
    await close(upstreamServer);
    rmSync(root, { recursive: true, force: true });
  }
});

// A 2026-11-26 Codex session's broker was killed at its 256 MiB container limit. Each request's
// chunks stayed reachable until its reply finished streaming, so slow replies held whole bodies.
test('the broker does not keep request bodies while replies stream, and records the largest one', async () => {
  const { setFlagsFromString } = await import('node:v8');
  const { runInNewContext } = await import('node:vm');
  setFlagsFromString('--expose_gc');
  const gc = runInNewContext('gc') as () => void;
  // Buffer memory is returned only after collection finishes its cleanup, a turn later.
  const settle = async (): Promise<void> => {
    for (let round = 0; round < 3; round++) {
      gc();
      await new Promise(resolveWait => setImmediate(resolveWait));
      await new Promise(resolveWait => setTimeout(resolveWait, 50));
    }
  };
  const root = mkdtempSync(join(tmpdir(), 'broker-held-bodies-'));
  const ledgerPath = join(root, 'ledger.json');
  const held: Array<() => void> = [];
  const upstreamServer = createServer((request, response) => {
    request.resume();
    request.on('end', () => {
      response.writeHead(200, { 'content-type': 'application/json' });
      response.write('{"partial":');
      held.push(() => response.end('true}'));
    });
  });
  const upstreamPort = await listen(upstreamServer);
  const sessionToken = 'session-token-value-1234567890';
  const { server } = createCredentialBroker({ mode: 'api-key', ledgerPath,
    credential: 'provider-secret-value-1234567890', sessionToken,
    model: 'test-model', maxOutputTokens: 4096 }, {
    requestUpstream: httpRequest,
    upstream: { protocol: 'http:', hostname: '127.0.0.1', port: upstreamPort },
  });
  const brokerPort = await listen(server);
  const headers = { authorization: `Bearer ${sessionToken}` };
  const size = 4 * 1024 * 1024;
  const body = JSON.stringify({ model: 'test-model', max_tokens: 1, messages: [
    { role: 'user', content: 'x'.repeat(size) }] });
  try {
    await settle();
    const before = process.memoryUsage().arrayBuffers;
    const replies = Array.from({ length: 4 }, () => send(brokerPort, { headers, body }));
    await waitFor(() => held.length === 4, 10_000);
    await settle();
    const during = process.memoryUsage().arrayBuffers - before;
    // Four bodies were held before; now the streaming replies keep far less than one body in total.
    assert.ok(during < size, `buffers grew ${during} bytes with four ${size}-byte bodies in flight`);
    for (const release of held) release();
    assert.ok((await Promise.all(replies)).every(reply => reply.status === 200));
    assert.equal(readCredentialBrokerLedger(ledgerPath).largestRequestBytes, Buffer.byteLength(body));
  } finally {
    for (const release of held) release();
    await close(server);
    await close(upstreamServer);
    rmSync(root, { recursive: true, force: true });
  }
});

function fakeBroker(container: boolean): { broker: CredentialBroker; child: EventEmitter & { exitCode: number | null;
  signalCode: NodeJS.Signals | null } } {
  const child = Object.assign(new EventEmitter(), { exitCode: null as number | null, signalCode: null });
  const broker = { child, ...(container ? { container: { id: 'a'.repeat(64), name: 'sb-test-broker',
    image: `sha256:${'b'.repeat(64)}`, owned: true, networkMode: 'none' } } : {}) } as unknown as CredentialBroker;
  return { broker, child };
}

test('a broker that dies during the session is reported once; a live or unanswered Docker broker is not', async () => {
  // A local broker's own exit is its death.
  const local = fakeBroker(false);
  const localDeaths: BrokerDeath[] = [];
  watchCredentialBroker(local.broker, death => localDeaths.push(death));
  local.child.exitCode = 137;
  local.child.emit('exit', 137, null);
  assert.deepEqual(localDeaths.map(death => death.exitCode), [137]);

  // A Docker broker: its attach client ends, Docker first does not answer, then says it runs,
  // and only then that it stopped at its memory limit.
  const docker = fakeBroker(true);
  const answers: Array<BrokerContainerState | Error> = [new Error('Docker did not answer'),
    { running: true, exitCode: 0, oomKilled: false }, { running: false, exitCode: 137, oomKilled: true }];
  const deaths: BrokerDeath[] = [];
  watchCredentialBroker(docker.broker, death => deaths.push(death), { retryMs: 5, inspect: () => {
    const answer = answers.shift() ?? { running: false, exitCode: 137, oomKilled: true };
    if (answer instanceof Error) throw answer;
    return answer;
  } });
  docker.child.emit('exit', 1, null);
  await waitFor(() => deaths.length > 0);
  await new Promise(resolveWait => setTimeout(resolveWait, 30));
  assert.equal(deaths.length, 1);
  assert.equal(brokerDeathMessage(deaths[0]!), 'credential broker exited during the coding session (exit 137, killed at its memory limit)');

  // Disarmed first, as the harness does before stopping the broker itself.
  const stopped = fakeBroker(true);
  const none: BrokerDeath[] = [];
  const unwatch = watchCredentialBroker(stopped.broker, death => none.push(death), { retryMs: 5,
    inspect: () => ({ running: false, exitCode: 0, oomKilled: false }) });
  unwatch();
  stopped.child.emit('exit', 0, null);
  await new Promise(resolveWait => setTimeout(resolveWait, 30));
  assert.deepEqual(none, []);
});

test('credential broker enforces model, output token, and session cost limits', async () => {
  const rates = { input: 3, output: 15, cacheWrite5m: 3.75, cacheWrite1h: 6, cacheRead: 0.3 };
  await withBroker('api-key', async ({ brokerPort, sessionToken, seen, stats }) => {
    const headers = { authorization: `Bearer ${sessionToken}`,
      'content-type': 'application/json' };
    assert.deepEqual(await send(brokerPort, { headers,
      body: '{"model":"other-model","max_tokens":1}' }),
    { status: 400, body: 'invalid provider request' });
    assert.equal((await send(brokerPort, { headers,
      body: '{"model":"test-model","max_tokens":4097}' })).status, 400);
    assert.equal((await send(brokerPort, { headers,
      body: '{"model":"test-model","max_tokens":1000}' })).status, 402);
    assert.equal(seen.length, 0);
    assert.deepEqual(stats(), { acceptedRequests: 3, billableRequests: 0,
      completedBillableRequests: 0, estimatedBillableRequests: 0, estimatedByReason: NO_ESTIMATES,
      spentUsd: 0, reservedUsd: 0 });
  }, { maxBudgetUsd: 0.01, pricingRates: rates });
});

test('credential broker charges reported usage and reserves enough for the next request', async t => {
  const root = mkdtempSync(join(tmpdir(), 'broker-budget-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const ledgerPath = join(root, 'ledger.json');
  const rates = { input: 3, output: 15, cacheWrite5m: 3.75, cacheWrite1h: 6, cacheRead: 0.3 };
  const upstreamBody = JSON.stringify({ usage: { input_tokens: 100, output_tokens: 100,
    cache_read_input_tokens: 0, cache_creation_input_tokens: 0 } });
  await withBroker('api-key', async ({ brokerPort, sessionToken, credential, seen, stats }) => {
    const request = { headers: { authorization: `Bearer ${sessionToken}`,
      'content-type': 'application/json' },
    body: '{"model":"test-model","max_tokens":1000}' };
    assert.equal((await send(brokerPort, request)).status, 200);
    assert.equal((await send(brokerPort, request)).status, 200);
    assert.equal((await send(brokerPort, request)).status, 200);
    assert.equal((await send(brokerPort, request)).status, 402);
    assert.equal(seen.length, 3);
    assert.deepEqual(stats(), { acceptedRequests: 4, billableRequests: 3,
      completedBillableRequests: 3, estimatedBillableRequests: 0, estimatedByReason: NO_ESTIMATES,
      spentUsd: 0.0054, reservedUsd: 0 });
    const failure = readCredentialBrokerLedger(ledgerPath).providerFailure!;
    assert.equal(failure.category, 'broker-budget');
    assert.equal(failure.code, 'reservation-exceeds-budget');
    assert.equal(failure.budget?.spentUsd, 0.0054);
    assert.equal(failure.budget?.estimatedSpendUsd, 0);
    assert.equal(failure.budget?.reservedUsd, 0);
    assert.equal(failure.budget?.maxBudgetUsd, 0.02);
    assert.ok(failure.budget!.spentUsd + failure.budget!.requestCeilingUsd > 0.02);
    const ledger = readCredentialBrokerLedger(ledgerPath, { model: 'test-model', maxBudgetUsd: 0.02 });
    assert.equal(ledger.complete, true);
    assert.equal(ledger.billableRequests, 3);
    assert.equal(ledger.completedBillableRequests, 3);
    assert.equal(ledger.estimatedBillableRequests, 0);
    assert.equal(ledger.spentUsd, 0.0054);
    assert.deepEqual(ledger.usage,
      { input: 300, output: 300, cacheRead: 0, cacheWrite5m: 0, cacheWrite1h: 0 });
    const text = readFileSync(ledgerPath, 'utf8');
    assert.doesNotMatch(text, new RegExp(sessionToken));
    assert.doesNotMatch(text, new RegExp(credential));
    assert.deepEqual(readdirSync(root), ['ledger.json']);
  }, { ledgerPath, maxBudgetUsd: 0.02, pricingRates: rates, upstreamBody });
});

test('credential broker clears different concurrent reservations before the next request', async () => {
  const rates = { input: 2, output: 10, cacheWrite5m: 2.5, cacheWrite1h: 4, cacheRead: 0.2 };
  const upstreamBody = JSON.stringify({ usage: ONE_REQUEST_USAGE });
  const bodyWithBytes = (bytes: number): string => {
    const prefix = '{"model":"test-model","max_tokens":65536,"padding":"';
    const suffix = '"}';
    return `${prefix}${'x'.repeat(bytes - prefix.length - suffix.length)}${suffix}`;
  };
  await withBroker('api-key', async ({ brokerPort, sessionToken, stats }) => {
    const headers = { authorization: `Bearer ${sessionToken}`,
      'content-type': 'application/json' };
    const first = send(brokerPort, { headers, body: bodyWithBytes(4_049) });
    const second = send(brokerPort, { headers, body: bodyWithBytes(6_840) });
    assert.deepEqual((await Promise.all([first, second])).map(result => result.status), [200, 200]);
    assert.equal(stats().reservedUsd, 0);
    assert.equal((await send(brokerPort, { headers, body: bodyWithBytes(4_049) })).status, 200);
    assert.deepEqual(stats(), { acceptedRequests: 3, billableRequests: 3,
      completedBillableRequests: 3, estimatedBillableRequests: 0, estimatedByReason: NO_ESTIMATES,
      spentUsd: 0.0036, reservedUsd: 0 });
  }, { maxBudgetUsd: 100, maxOutputTokens: 65_536, pricingRates: rates, upstreamBody });
});

test('credential broker prices repeated compressed streams instead of exhausting the request cap', async () => {
  const rates = { input: 3, output: 15, cacheWrite5m: 3.75, cacheWrite1h: 6, cacheRead: 0.3 };
  const stream = [
    'data: {"type":"message_start","message":{"usage":{"input_tokens":100,"output_tokens":0,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}',
    '',
    'data: {"type":"message_delta","usage":{"output_tokens":100}}',
    '',
    'data: {"type":"message_stop"}',
    '',
  ].join('\n');
  await withBroker('api-key', async ({ brokerPort, sessionToken, seen, stats }) => {
    const request = { headers: { authorization: `Bearer ${sessionToken}`,
      'content-type': 'application/json', 'accept-encoding': 'gzip' },
    body: '{"model":"test-model","max_tokens":128000}' };
    for (let turn = 0; turn < 60; turn += 1) {
      assert.equal((await send(brokerPort, request)).status, 200);
    }
    const forwarded = seen[0];
    assert.ok(forwarded);
    assert.equal(forwarded.headers['accept-encoding'], undefined);
    assert.deepEqual(stats(), { acceptedRequests: 60, billableRequests: 60,
      completedBillableRequests: 60, estimatedBillableRequests: 0, estimatedByReason: NO_ESTIMATES,
      spentUsd: 0.108, reservedUsd: 0 });
  }, { maxBudgetUsd: 100, maxOutputTokens: 128_000, pricingRates: rates,
    upstreamHeaders: { 'content-type': 'text/event-stream', 'content-encoding': 'gzip' },
    upstreamBody: gzipSync(stream) });
});

test('a provider refusal inside a successful stream is a free rejection, and a capacity refusal can be waited out', async () => {
  const rates = { input: 2, output: 10, cacheRead: 0.1, cacheWrite5m: 0, cacheWrite1h: 0 };
  const failed = (error: Record<string, unknown>) =>
    `event: response.failed
data: ${JSON.stringify({ type: 'response.failed', response: { status: 'failed', error } })}

`;
  const started = `event: response.output_item.added
data: ${JSON.stringify({ type: 'response.output_item.added' })}

`;
  for (const { upstreamBody, failure, estimated } of [
    { upstreamBody: failed({ code: 'server_is_overloaded', message: 'Selected model is at capacity. Please try a different model.' }),
      failure: { category: 'rate-limit', status: 200, code: 'server_is_overloaded' }, estimated: 0 },
    { upstreamBody: failed({ message: 'Selected model is at capacity.' }),
      failure: { category: 'rate-limit', status: 200, code: null }, estimated: 0 },
    { upstreamBody: failed({ code: 'invalid_prompt', message: 'private detail' }),
      failure: { category: 'request', status: 200, code: 'invalid_prompt' }, estimated: 0 },
    // A failure after output began may have been billed, so it stays an estimated transport failure.
    { upstreamBody: started + failed({ code: 'server_error', message: 'stream broke' }),
      failure: { category: 'transport', status: 200, code: 'incomplete-response' }, estimated: 1 },
  ]) {
    const root = mkdtempSync(join(tmpdir(), 'openai-broker-rejection-'));
    const ledgerPath = join(root, 'ledger.json');
    try {
      await withBroker('api-key', async ({ brokerPort, sessionToken }) => {
        assert.equal((await send(brokerPort, { path: '/v1/responses',
          headers: { authorization: `Bearer ${sessionToken}` },
          body: JSON.stringify({ model: 'test-model', input: 'hello' }) })).status, 200);
        const ledger = readCredentialBrokerLedger(ledgerPath);
        assert.deepEqual(ledger.providerFailure, failure);
        assert.equal(ledger.estimatedBillableRequests, estimated);
        assert.equal(ledger.spentUsd > 0, estimated === 1);
        assert.doesNotMatch(JSON.stringify(ledger), /private detail|at capacity/);
      }, { provider: 'openai', ledgerPath, pricingRates: rates, maxBudgetUsd: 10,
        upstreamHeaders: { 'content-type': 'text/event-stream' }, upstreamBody });
    } finally { rmSync(root, { recursive: true, force: true }); }
  }
});

// agy gives up on a rate limit after one attempt, then titles the conversation. The
// title call succeeding must leave the refused call on record so the session is resumed.
test('a side call that succeeds after a rate-limited session call leaves the rate limit on record', async () => {
  const root = mkdtempSync(join(tmpdir(), 'broker-side-call-'));
  const upstream = createServer((request, response) => {
    request.resume().on('end', () => {
      if (request.url!.includes('gemini-3.1-flash-lite-preview')) {
        response.writeHead(200, { 'content-type': 'text/event-stream' });
        response.end(`data: ${JSON.stringify({ usageMetadata: { promptTokenCount: 10, candidatesTokenCount: 1 } })}\r\n\r\n`);
      } else {
        response.writeHead(429, { 'content-type': 'application/json' });
        response.end('{"error":{"code":429,"status":"RESOURCE_EXHAUSTED"}}');
      }
    });
  });
  const upstreamPort = await listen(upstream);
  const ledgerPath = join(root, 'ledger.json');
  const sessionToken = 'session-token-value-1234567890';
  const { server } = createCredentialBroker({ provider: 'google', mode: 'api-key', credential: 'provider-secret-value-1234567890',
    sessionToken, model: 'test-model', maxOutputTokens: 4096, ledgerPath, maxBudgetUsd: 10,
    pricingRates: { input: 2, output: 10, cacheRead: 0.1, cacheWrite5m: 2, cacheWrite1h: 2 } }, {
    requestUpstream: httpRequest, upstream: { protocol: 'http:', hostname: '127.0.0.1', port: upstreamPort } });
  const brokerPort = await listen(server);
  try {
    const headers = { 'x-goog-api-key': sessionToken, 'content-type': 'application/json' };
    assert.equal((await send(brokerPort, { path: '/v1beta/models/test-model:streamGenerateContent?alt=sse', headers,
      body: '{"contents":[]}' })).status, 429);
    assert.equal((await send(brokerPort, { path: '/v1beta/models/gemini-3.1-flash-lite-preview:streamGenerateContent?alt=sse',
      headers, body: JSON.stringify({ contents: [], systemInstruction: { parts: [{ text: 'You are a conversation title generator.' }] } }) })).status, 200);
    assert.equal(readCredentialBrokerLedger(ledgerPath).providerFailure?.category, 'rate-limit');
  } finally { await close(server); await close(upstream); rmSync(root, { recursive: true, force: true }); }
});

test('a provider the broker never reached costs nothing and can be waited out; a dropped connection is estimated', async () => {
  const root = mkdtempSync(join(tmpdir(), 'broker-unreachable-'));
  // A listener that accepts and immediately drops the connection, and a port with no listener.
  const dropping = createServer();
  dropping.on('connection', socket => socket.destroy());
  const droppingPort = await listen(dropping);
  const closed = createServer();
  const closedPort = await listen(closed);
  await close(closed);
  try {
    for (const { port, failure, estimated } of [
      { port: closedPort, failure: { category: 'unreachable', status: null, code: null }, estimated: 0 },
      { port: droppingPort, failure: { category: 'transport', status: null, code: null }, estimated: 1 },
    ]) {
      const ledgerPath = join(root, `ledger-${port}.json`);
      const sessionToken = 'session-token-value-1234567890';
      const { server } = createCredentialBroker({ mode: 'api-key', credential: 'provider-secret-value-1234567890',
        sessionToken, model: 'test-model', maxOutputTokens: 4096, ledgerPath, maxBudgetUsd: 10,
        pricingRates: { input: 2, output: 10, cacheRead: 0.1, cacheWrite5m: 0, cacheWrite1h: 0 } }, {
        requestUpstream: httpRequest, upstream: { protocol: 'http:', hostname: '127.0.0.1', port } });
      const brokerPort = await listen(server);
      try {
        assert.equal((await send(brokerPort, { headers: { authorization: `Bearer ${sessionToken}` },
          body: '{"model":"test-model","max_tokens":1000}' })).status, 502);
        const ledger = readCredentialBrokerLedger(ledgerPath);
        assert.deepEqual(ledger.providerFailure, failure);
        assert.equal(ledger.estimatedBillableRequests, estimated);
        assert.equal(ledger.spentUsd > 0, estimated === 1);
      } finally { await close(server); }
    }
  } finally { await close(dropping); rmSync(root, { recursive: true, force: true }); }
});

test('credential broker estimates a settled request without exact provider usage', async t => {
  const errorStream = [
    'data: {"type":"message_start","message":{"usage":{"input_tokens":100,"output_tokens":0}}}',
    '',
    'event: error',
    'data: {"type":"error","error":{"type":"api_error","message":"connection lost"}}',
    '',
  ].join('\n');
  const incompleteStreams = [
    { start: { output_tokens: 0 }, final: { output_tokens: 100 } },
    { start: { input_tokens: 100, output_tokens: 0 }, final: {} },
    { start: { input_tokens: 100, output_tokens: 0 }, final: { output_tokens: '100' } },
  ].map(({ start, final }) => [
    `data: ${JSON.stringify({ type: 'message_start', message: { usage: start } })}`,
    '',
    `data: ${JSON.stringify({ type: 'message_delta', usage: final })}`,
    '',
    'data: {"type":"message_stop"}',
    '',
  ].join('\n'));
  for (const { name, upstreamBody, upstreamHeaders, isError } of [
    { name: 'absent usage', upstreamBody: '{"ok":true}', upstreamHeaders: {}, isError: false },
    { name: 'error stream', upstreamBody: errorStream, upstreamHeaders: { 'content-type': 'text/event-stream' }, isError: true },
    ...[
      {},
      { input_tokens: 100 },
      { output_tokens: 100 },
      ...[-1, '100', null, 0.5, Number.MAX_SAFE_INTEGER + 1].flatMap(value => [
        { input_tokens: value, output_tokens: 100 },
        { input_tokens: 100, output_tokens: value },
      ]),
      { input_tokens: 100, output_tokens: 100, cache_read_input_tokens: '50' },
      { input_tokens: 100, output_tokens: 100, cache_creation_input_tokens: -1 },
      { input_tokens: 100, output_tokens: 100, cache_creation: {} },
    ].map(usage => ({ name: `invalid usage ${JSON.stringify(usage)}`,
      upstreamBody: JSON.stringify({ usage }), upstreamHeaders: {}, isError: false })),
    ...incompleteStreams.map((upstreamBody, index) => ({ name: `incomplete stream ${index + 1}`,
      upstreamBody, upstreamHeaders: { 'content-type': 'text/event-stream' }, isError: false })),
  ]) {
    await t.test(name, async () => {
      const root = mkdtempSync(join(tmpdir(), 'stack-bench-broker-estimated-ledger-test-'));
      const ledgerPath = join(root, 'ledger.json');
      try {
        await withBroker('api-key', async ({ brokerPort, sessionToken }) => {
          const response = await send(brokerPort, {
            headers: { authorization: `Bearer ${sessionToken}`, 'content-type': 'application/json' },
            body: '{"model":"test-model","max_tokens":1000}',
          });
          assert.equal(response.status, 200);
          const ledger = readCredentialBrokerLedger(ledgerPath,
            { model: 'test-model', maxBudgetUsd: 1 });
          assert.equal(ledger.complete, true);
          assert.equal(ledger.estimatedBillableRequests, 1);
          assert.deepEqual(ledger.estimatedByReason, { ...NO_ESTIMATES, 'no-usage': 1 });
          // The request was charged its ceiling, so the receipt is an upper bound
          // and says so; the session it belongs to stays valid.
          const reconciled = reconcileCredentialBrokerReceipt({ ledger,
            cliResult: { type: 'result', is_error: isError, total_cost_usd: 0, usage: ZERO_RAW_USAGE },
            model: 'test-model', maxBudgetUsd: 1, pricingRates: PRICING_RATES });
          assert.equal(reconciled.receipt.error, null);
          assert.equal(reconciled.ok, true, reconciled.receipt.error ?? undefined);
          assert.equal(reconciled.receipt.reconciled, true);
          assert.equal(reconciled.receipt.exact, false);
          assert.equal(reconciled.receipt.estimatedRequests, 1);
          assert.deepEqual(reconciled.receipt.estimatedByReason, { ...NO_ESTIMATES, 'no-usage': 1 });
          assert.equal(reconciled.receipt.costUsd, ledger.spentUsd);
          assert.ok(reconciled.receipt.costUsd > 0);
          if (!isError) assert.equal(reconciled.receipt.calculatedCostUsd, 0);
        }, { ledgerPath, maxBudgetUsd: 1, pricingRates: PRICING_RATES, upstreamHeaders, upstreamBody });
      } finally { rmSync(root, { recursive: true, force: true }); }
    });
  }
});

test('streamed provider usage produces a reconciled campaign-priced receipt', async () => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-broker-cache-ledger-test-'));
  const ledgerPath = join(root, 'ledger.json');
  const stream = [
    'data: {"type":"message_start","message":{"usage":{"input_tokens":100,"output_tokens":0,"cache_read_input_tokens":50,"cache_creation_input_tokens":30,"cache_creation":{"ephemeral_5m_input_tokens":20,"ephemeral_1h_input_tokens":10}}}}',
    '',
    'data: {"type":"message_delta",',
    'data: "usage":{"input_tokens":null,"output_tokens":100,"cache_read_input_tokens":null,"cache_creation_input_tokens":null}}',
    '',
    'data: {"type":"message_stop"}',
    '',
  ].join('\n');
  try {
    await withBroker('api-key', async ({ brokerPort, sessionToken }) => {
      const response = await send(brokerPort, {
        headers: { authorization: `Bearer ${sessionToken}`, 'content-type': 'application/json' },
        body: '{"model":"test-model","max_tokens":1000}',
      });
      assert.equal(response.status, 200);
      const ledger = readCredentialBrokerLedger(ledgerPath,
        { model: 'test-model', maxBudgetUsd: 1 });
      assert.deepEqual(ledger.usage,
        { input: 100, output: 100, cacheRead: 50, cacheWrite5m: 20, cacheWrite1h: 10 });
      assert.equal(ledger.spentUsd, 0.00195);
      const reconciled = reconcileCredentialBrokerReceipt({ ledger,
        cliResult: { type: 'result', is_error: false, total_cost_usd: 0.002925,
          usage: { input_tokens: 100, output_tokens: 100, cache_read_input_tokens: 50,
            cache_creation_input_tokens: 30 } },
        model: 'test-model', maxBudgetUsd: 1, pricingRates: PRICING_RATES });
      assert.equal(reconciled.ok, true, reconciled.receipt.error ?? undefined);
      assert.equal(reconciled.receipt.exact, true);
      assert.equal(reconciled.receipt.estimatedRequests, 0);
      assert.equal(reconciled.receipt.costUsd, 0.00195);
      assert.equal(reconciled.receipt.calculatedCostUsd, 0.00195);
      assert.equal(reconciled.receipt.cliCostUsd, 0.002925);
    }, { ledgerPath, maxBudgetUsd: 1, pricingRates: PRICING_RATES,
      upstreamHeaders: { 'content-type': 'text/event-stream' }, upstreamBody: stream });
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test('campaign pricing is authoritative when CLI pricing differs', () => {
  const ledger = { schemaVersion: 5, model: 'test-model', maxBudgetUsd: 1,
    acceptedRequests: 2, billableRequests: 2, completedBillableRequests: 2,
    estimatedBillableRequests: 0, estimatedByReason: NO_ESTIMATES,
    unpricedBillableRequests: 0, unpricedByReason: NO_UNPRICED,
    spentUsd: 0.0036, reservedUsd: 0,
    usage: { input: 200, output: 200, cacheRead: 0, cacheWrite5m: 0, cacheWrite1h: 0 },
    complete: true,
    updatedAt: new Date().toISOString() };
  const reconciled = reconcileCredentialBrokerReceipt({ ledger,
    cliResult: { type: 'result', is_error: false, total_cost_usd: 0.0054,
      usage: { ...ONE_REQUEST_USAGE, input_tokens: 200, output_tokens: 200 } },
    model: 'test-model', maxBudgetUsd: 1, pricingRates: PRICING_RATES });
  assert.equal(reconciled.ok, true, reconciled.receipt.error ?? undefined);
  assert.equal(reconciled.result.is_error, false);
  assert.equal(reconciled.result.total_cost_usd, 0.0036);
  assert.equal(reconciled.receipt.source, 'credential-broker');
  assert.equal(reconciled.receipt.cliCostUsd, 0.0054);
  assert.equal(reconciled.receipt.error, null);
});

test('spend ledgers count unpriced requests consistently and still read version 4', t => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-ledger-versions-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const path = join(root, 'ledger.json');
  const ledger = { schemaVersion: 5, model: 'test-model', maxBudgetUsd: 1,
    acceptedRequests: 1, billableRequests: 1, completedBillableRequests: 1,
    estimatedBillableRequests: 0, estimatedByReason: NO_ESTIMATES,
    unpricedBillableRequests: 1, unpricedByReason: { ...NO_UNPRICED, mcp: 1 },
    spentUsd: 0.0018, reservedUsd: 0, usage: { ...ZERO_USAGE, input: 100, output: 100 },
    complete: true, updatedAt: new Date().toISOString() };
  writeCredentialBrokerLedger(path, ledger);
  assert.deepEqual(readCredentialBrokerLedger(path), ledger);
  assert.throws(() => writeCredentialBrokerLedger(path, { ...ledger, unpricedByReason: NO_UNPRICED }), /do not add up/);
  assert.throws(() => writeCredentialBrokerLedger(path, { ...ledger, unpricedBillableRequests: 2,
    unpricedByReason: { ...NO_UNPRICED, mcp: 2 } }), /unpriced request count/);
  const { unpricedBillableRequests: _count, unpricedByReason: _reasons, ...fields } = ledger;
  assert.throws(() => writeCredentialBrokerLedger(path, fields), /unpriced request counts/);
  const previous = { ...fields, schemaVersion: 4 };
  assert.throws(() => writeCredentialBrokerLedger(path, previous), /not current/);
  writeFileSync(path, JSON.stringify(previous));
  const read = readCredentialBrokerLedger(path);
  assert.equal(read.unpricedBillableRequests, 0);
  assert.deepEqual(read.unpricedByReason, NO_UNPRICED);
  assert.throws(() => readCredentialBrokerLedger(path.replace('ledger', 'missing')));
  writeFileSync(path, JSON.stringify(ledger).replace('"schemaVersion":5', '"schemaVersion":4'));
  assert.throws(() => readCredentialBrokerLedger(path), /unpriced request counts/);
});

test('broker retains cache write classes that the CLI summary combines', () => {
  const ledger = { schemaVersion: 5, model: 'claude-sonnet-5', maxBudgetUsd: 50,
    acceptedRequests: 66, billableRequests: 66, completedBillableRequests: 66,
    estimatedBillableRequests: 0, estimatedByReason: NO_ESTIMATES,
    unpricedBillableRequests: 0, unpricedByReason: NO_UNPRICED,
    spentUsd: 1.686071, reservedUsd: 0,
    usage: { input: 124, output: 48559, cacheRead: 5100226,
      cacheWrite5m: 66627, cacheWrite1h: 3405 },
    complete: true, updatedAt: new Date().toISOString() };
  const reconciled = reconcileCredentialBrokerReceipt({ ledger,
    cliResult: { type: 'result', is_error: false, total_cost_usd: 2.529107,
      usage: { input_tokens: 124, output_tokens: 48559,
        cache_read_input_tokens: 5100226, cache_creation_input_tokens: 70032 } },
    model: 'claude-sonnet-5', maxBudgetUsd: 50,
    pricingRates: { input: 2, output: 10, cacheWrite5m: 2.5,
      cacheWrite1h: 4, cacheRead: 0.2 } });
  assert.equal(reconciled.ok, true, reconciled.receipt.error ?? undefined);
  assert.equal(reconciled.receipt.costUsd, 1.686071);
  assert.equal(reconciled.receipt.calculatedCostUsd, 1.686071);
  assert.equal(reconciled.receipt.cliCostUsd, 2.529107);
  assert.ok(reconciled.receipt.usage);
  assert.equal(reconciled.receipt.usage.cacheWrite1h, 3405);
});

test('missing or incomplete broker ledgers fail closed with a conservative receipt', () => {
  const missing = reconcileCredentialBrokerReceipt({ ledger: null,
    cliResult: { type: 'result', is_error: false, total_cost_usd: 0.25 },
    model: 'test-model', maxBudgetUsd: 1, pricingRates: PRICING_RATES });
  assert.equal(missing.ok, false);
  assert.equal(missing.result.total_cost_usd, 1);
  assert.equal(missing.result.stack_bench_cost_receipt.complete, false);

  const incomplete = reconcileCredentialBrokerReceipt({ ledger: {
    schemaVersion: 5, model: 'test-model', maxBudgetUsd: 1,
    acceptedRequests: 1, billableRequests: 1, completedBillableRequests: 0,
    estimatedBillableRequests: 0, estimatedByReason: NO_ESTIMATES,
    unpricedBillableRequests: 0, unpricedByReason: NO_UNPRICED,
    spentUsd: 0.1, reservedUsd: 0.4, usage: ZERO_USAGE, complete: false,
    updatedAt: new Date().toISOString(),
  }, cliResult: { type: 'result', is_error: false, total_cost_usd: 0.1 },
  model: 'test-model', maxBudgetUsd: 1, pricingRates: PRICING_RATES });
  assert.equal(incomplete.ok, false);
  assert.equal(incomplete.result.total_cost_usd, 0.5);
  assert.match(incomplete.receipt.error ?? '', /incomplete/);
});

test('receipt reconciliation accepts provider usage that includes CLI-omitted calls', () => {
  const cases = [{
    ledger: { schemaVersion: 5, model: 'test-model', maxBudgetUsd: 1,
      acceptedRequests: 2, billableRequests: 2, completedBillableRequests: 2,
      estimatedBillableRequests: 0, estimatedByReason: NO_ESTIMATES,
      unpricedBillableRequests: 0, unpricedByReason: NO_UNPRICED,
      spentUsd: 0.00201, reservedUsd: 0,
      usage: { input: 120, output: 110, cacheRead: 0, cacheWrite5m: 0, cacheWrite1h: 0 },
      complete: true,
      updatedAt: new Date().toISOString() },
    cliResult: { type: 'result', is_error: false, total_cost_usd: 0.00351,
      usage: ONE_REQUEST_USAGE },
    model: 'test-model', maxBudgetUsd: 1, pricingRates: PRICING_RATES,
    usage: {
      input_tokens: 120, output_tokens: 110, cache_read_input_tokens: 0,
      cache_creation_input_tokens: 0,
      cache_creation: { ephemeral_5m_input_tokens: 0, ephemeral_1h_input_tokens: 0 },
    },
  }, {
    // Real paid-session totals.
    ledger: { schemaVersion: 5, model: 'claude-sonnet-5', maxBudgetUsd: 50,
      acceptedRequests: 97, billableRequests: 97, completedBillableRequests: 97,
      estimatedBillableRequests: 0, estimatedByReason: NO_ESTIMATES,
      unpricedBillableRequests: 0, unpricedByReason: NO_UNPRICED,
      spentUsd: 2.665346, reservedUsd: 0,
      usage: { input: 2647, output: 77041, cacheRead: 8026721,
        cacheWrite5m: 113719, cacheWrite1h: 0 },
      complete: true, updatedAt: new Date().toISOString() },
    cliResult: { type: 'result', is_error: false, total_cost_usd: 3.998019,
      usage: { input_tokens: 156, output_tokens: 77016,
        cache_read_input_tokens: 8026721, cache_creation_input_tokens: 113719 } },
    model: 'claude-sonnet-5', maxBudgetUsd: 50,
    pricingRates: { input: 2, output: 10, cacheWrite5m: 2.5, cacheWrite1h: 4, cacheRead: 0.2 },
    usage: {
      input_tokens: 2647, output_tokens: 77041, cache_read_input_tokens: 8026721,
      cache_creation_input_tokens: 113719,
      cache_creation: { ephemeral_5m_input_tokens: 113719, ephemeral_1h_input_tokens: 0 },
    },
  }];
  for (const { usage, ...input } of cases) {
    const reconciled = reconcileCredentialBrokerReceipt(input);
    assert.equal(reconciled.ok, true, reconciled.receipt.error ?? undefined);
    assert.equal(reconciled.receipt.costUsd, input.ledger.spentUsd);
    assert.deepEqual(reconciled.result.usage, usage);
  }
});

test('receipt reconciliation rejects provider usage below the CLI lower bound', () => {
  const ledger = { schemaVersion: 5, model: 'test-model', maxBudgetUsd: 1,
    acceptedRequests: 1, billableRequests: 1, completedBillableRequests: 1,
    estimatedBillableRequests: 0, estimatedByReason: NO_ESTIMATES,
    unpricedBillableRequests: 0, unpricedByReason: NO_UNPRICED,
    spentUsd: 0.0018, reservedUsd: 0,
    usage: { input: 100, output: 100, cacheRead: 0, cacheWrite5m: 0, cacheWrite1h: 0 },
    complete: true, updatedAt: new Date().toISOString() };
  const reconciled = reconcileCredentialBrokerReceipt({ ledger,
    cliResult: { type: 'result', is_error: false, total_cost_usd: 0.0018,
      usage: { ...ONE_REQUEST_USAGE, output_tokens: 101 } },
  model: 'test-model', maxBudgetUsd: 1, pricingRates: PRICING_RATES });
  assert.equal(reconciled.ok, false);
  assert.match(reconciled.receipt.error ?? '', /usage is lower than CLI usage/);
});

test('estimated receipts cover both recorders without making missing usage exact', () => {
  const ledger = { schemaVersion: 5, model: 'test-model', maxBudgetUsd: 1,
    acceptedRequests: 2, billableRequests: 2, completedBillableRequests: 2,
    estimatedBillableRequests: 1, estimatedByReason: { ...NO_ESTIMATES, 'no-usage': 1 },
    unpricedBillableRequests: 0, unpricedByReason: NO_UNPRICED,
    spentUsd: 0.01, reservedUsd: 0,
    usage: { input: 100, output: 100, cacheRead: 0, cacheWrite5m: 0, cacheWrite1h: 0 },
    complete: true, updatedAt: new Date().toISOString() };
  const reconcile = (candidate: unknown, output: number, input = 100) => reconcileCredentialBrokerReceipt({
    ledger: candidate, cliResult: { type: 'result', is_error: false, total_cost_usd: 0.01,
      usage: { ...ONE_REQUEST_USAGE, input_tokens: input, output_tokens: output } },
    model: 'test-model', maxBudgetUsd: 1, pricingRates: PRICING_RATES,
  });
  const covered = reconcile(ledger, 200);
  assert.equal(covered.ok, true);
  assert.equal(covered.receipt.exact, false);
  assert.equal(covered.receipt.costUsd, 0.01);
  assert.equal(covered.receipt.usage?.output, 100);
  assert.equal(covered.receipt.estimatedRequests, 1);
  const exceeded = reconcile(ledger, 10000);
  assert.equal(exceeded.ok, false);
  assert.match(exceeded.receipt.error ?? '', /exceeds credential broker spend ceiling/);
  // Each recorder alone fits, but their combined observed components do not.
  assert.equal(reconcile({ ...ledger, spentUsd: 0.003 }, 200, 0).ok, false);
});

test('receipt reconciliation rejects spend that cannot be reproduced from broker usage', () => {
  const ledger = { schemaVersion: 5, model: 'test-model', maxBudgetUsd: 1,
    acceptedRequests: 1, billableRequests: 1, completedBillableRequests: 1,
    estimatedBillableRequests: 0, estimatedByReason: NO_ESTIMATES,
    unpricedBillableRequests: 0, unpricedByReason: NO_UNPRICED,
    spentUsd: 0.002, reservedUsd: 0,
    usage: { input: 100, output: 100, cacheRead: 0, cacheWrite5m: 0, cacheWrite1h: 0 },
    complete: true, updatedAt: new Date().toISOString() };
  const reconciled = reconcileCredentialBrokerReceipt({ ledger,
    cliResult: { type: 'result', is_error: false, total_cost_usd: 0.002,
      usage: ONE_REQUEST_USAGE },
    model: 'test-model', maxBudgetUsd: 1, pricingRates: PRICING_RATES });
  assert.equal(reconciled.ok, false);
  assert.match(reconciled.receipt.error ?? '', /usage-priced spend/);
});

test('credential broker lifecycle removes credentials and retains its spend ledger', async t => {
  const providerCredential = 'provider-secret-value-1234567890';
  const rates = { input: 3, output: 15, cacheWrite5m: 3.75, cacheWrite1h: 6, cacheRead: 0.3 };
  const broker = await startCredentialBroker({ mode: 'api-key', credential: providerCredential },
  { networkMode: 'host', deadlineMs: 10_000, model: 'test-model',
    maxBudgetUsd: 1, pricingRates: rates });
  t.after(() => rmSync(broker.root, { recursive: true, force: true }));
  let ledger: BrokerLedger | null = null;
  try {
    assert.equal(existsSync(broker.root), true);
    assert.equal(broker.listenHost, '127.0.0.1');
    assert.doesNotMatch(broker.baseUrl, new RegExp(providerCredential));
    assert.match(broker.sessionToken, /^[a-f0-9]{64}$/);
    assert.equal((await send(Number(new URL(broker.baseUrl).port))).status, 401);
  } finally {
    ledger = await stopCredentialBroker(broker);
  }
  assert.deepEqual(readdirSync(broker.root), ['spend-ledger.json']);
  assert.deepEqual(readCredentialBrokerLedger(broker.ledgerPath), ledger);
  assert.doesNotMatch(readFileSync(broker.ledgerPath, 'utf8'),
    new RegExp(`${providerCredential}|${broker.sessionToken}`));
  assert.ok(ledger);
  assert.equal(ledger.complete, true);
  assert.equal(ledger.spentUsd, 0);
  const diagnostics = credentialBrokerDiagnostics(broker);
  assert.ok(diagnostics?.drain && diagnostics.ledger);
  assert.equal(diagnostics.endpointKind, 'local-credential-broker');
  assert.equal(diagnostics.drain.timedOut, false);
  assert.equal(diagnostics.ledger.complete, true);
  assert.equal(diagnostics.ledger.spentUsd, 0);
});

test('credential broker diagnostics retain child exit, stderr, and the final ledger', async t => {
  const providerCredential = 'provider-secret-value-1234567890';
  const broker = await startCredentialBroker({ mode: 'api-key', credential: providerCredential },
    { networkMode: 'host', deadlineMs: 10_000, model: 'test-model' });
  t.after(() => rmSync(broker.root, { recursive: true, force: true }));
  const providerCut = 11;
  const sessionCut = 19;
  const stderr = broker.child.stderr;
  assert.ok(stderr);
  stderr.emit('data', Buffer.from(
    `${'x'.repeat(20_000)} broker failure ${providerCredential.slice(0, providerCut)}`));
  stderr.emit('data', Buffer.from(
    `${providerCredential.slice(providerCut)} ${broker.sessionToken.slice(0, sessionCut)}`));
  stderr.emit('data', Buffer.from(
    `${broker.sessionToken.slice(sessionCut)}\n`));
  broker.child.kill();
  await once(broker.child, 'exit');
  const ledger = await stopCredentialBroker(broker, { drainTimeoutMs: 0 });
  const diagnostics = credentialBrokerDiagnostics(broker);
  assert.ok(ledger);
  assert.ok(diagnostics?.drain && diagnostics.termination && diagnostics.ledger);
  assert.equal(ledger.complete, true);
  assert.ok(diagnostics.child.exitCode !== null || diagnostics.child.signal !== null);
  assert.match(diagnostics.child.stderrTail ?? '', /broker failure \[REDACTED\] \[REDACTED\]/);
  assert.equal(diagnostics.child.stderrTruncated, true);
  assert.doesNotMatch(JSON.stringify(diagnostics), new RegExp(providerCredential));
  assert.doesNotMatch(JSON.stringify(diagnostics), new RegExp(broker.sessionToken));
  assert.doesNotMatch(diagnostics.child.stderrTail ?? '',
    new RegExp(providerCredential.slice(0, providerCut)));
  assert.doesNotMatch(diagnostics.child.stderrTail ?? '',
    new RegExp(broker.sessionToken.slice(0, sessionCut)));
  assert.equal(diagnostics.drain.terminationRequested, false);
  assert.equal(diagnostics.termination.exited, true);
  assert.equal(diagnostics.ledger.complete, true);
});

test('credential broker closes an active request after its parent exits',
  { timeout: 10_000 }, async () => {
    const moduleUrl = pathToFileURL(compiledEntrypoint('container', 'credential-broker-process.js')).href;
    const script = `
      import { startCredentialBroker } from ${JSON.stringify(moduleUrl)};
      const broker = await startCredentialBroker({ mode: 'api-key',
        credential: 'provider-secret-value-1234567890' },
        { networkMode: 'host', deadlineMs: 10000, model: 'test-model' });
      process.stdout.write(JSON.stringify({ pid: broker.child.pid, baseUrl: broker.baseUrl,
        sessionToken: broker.sessionToken, root: broker.root, ledgerPath: broker.ledgerPath }) + '\\n');
      process.stdin.once('data', () => process.exit(0));
      process.stdin.resume();
    `;
    const parent = spawn(process.execPath, ['--input-type=module', '--eval', script], {
      stdio: ['pipe', 'pipe', 'pipe'], windowsHide: true,
    });
    let active: Socket | null = null;
    let ready: BrokerReady | null = null;
    const alive = (pid: number): boolean => {
      try { process.kill(pid, 0); return true; }
      catch (error) { return !record(error) || error.code !== 'ESRCH'; }
    };
    try {
      ready = await new Promise<BrokerReady>((resolveReady, reject) => {
        let output = '';
        parent.stdout.on('data', (chunk: Buffer) => {
          output += chunk.toString('utf8');
          const newline = output.indexOf('\n');
          if (newline === -1) return;
          try { resolveReady(brokerReady(JSON.parse(output.slice(0, newline)))); }
          catch (error) { reject(error); }
        });
        parent.once('error', reject);
        parent.once('exit', code => reject(new Error(`broker parent exited before ready (${code})`)));
      });
      const brokerInfo = ready;
      const port = Number(new URL(brokerInfo.baseUrl).port);
      active = connect({ host: '127.0.0.1', port });
      active.on('error', () => {});
      await once(active, 'connect');
      const activeClosed = new Promise<void>(resolveClosed =>
        active?.once('close', () => resolveClosed()));
      active.write('POST /v1/messages HTTP/1.1\r\n'
        + `Host: 127.0.0.1:${port}\r\n`
        + `Authorization: Bearer ${brokerInfo.sessionToken}\r\n`
        + 'Content-Type: application/json\r\nContent-Length: 1000\r\n\r\n'
        + '{"model":"test-model"');
      await waitFor(() => readCredentialBrokerLedger(brokerInfo.ledgerPath,
        { model: 'test-model', maxBudgetUsd: null }).acceptedRequests === 1);
      parent.stdin.end('exit');
      await once(parent, 'exit');
      const started = Date.now();
      await waitFor(() => !alive(brokerInfo.pid), 4_000);
      assert.ok(Date.now() - started < 4_000);
      await Promise.race([activeClosed, new Promise((_, reject) => setTimeout(
        () => reject(new Error('active broker socket stayed open')), 1_000))]);
      await new Promise<void>((resolveProbe, reject) => {
        const probe = connect({ host: '127.0.0.1', port });
        const timeout = setTimeout(() => {
          probe.destroy();
          reject(new Error('broker port did not close'));
        }, 1_000);
        probe.once('error', () => { clearTimeout(timeout); resolveProbe(); });
        probe.once('connect', () => {
          clearTimeout(timeout);
          probe.destroy();
          reject(new Error('broker remained reachable after parent exit'));
        });
      });
    } finally {
      active?.destroy();
      if (parent.exitCode === null) parent.kill();
      if (ready && alive(ready.pid)) {
        try { process.kill(ready.pid, 'SIGKILL'); } catch { /* already stopped */ }
      }
      if (ready?.root) rmSync(ready.root, { recursive: true, force: true });
    }
  });

test('credential broker shutdown retains settled spend even if its caller later loses the receipt', async t => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-broker-drain-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  writeFileSync(join(root, 'config.json'), 'private-credential');
  writeFileSync(join(root, 'ready.json'), 'private-session');
  const incomplete = { schemaVersion: 5, model: 'test-model', maxBudgetUsd: 1,
    acceptedRequests: 1, billableRequests: 1, completedBillableRequests: 0,
    estimatedBillableRequests: 0, estimatedByReason: NO_ESTIMATES,
    unpricedBillableRequests: 0, unpricedByReason: NO_UNPRICED,
    spentUsd: 0, reservedUsd: 0.4, usage: ZERO_USAGE, complete: false,
    updatedAt: new Date().toISOString() };
  const complete = { ...incomplete, completedBillableRequests: 1,
    spentUsd: 0.0018, reservedUsd: 0, complete: true };
  let reads = 0;
  let slept = 0;
  let graceful = null;
  let alive = true;
  let clock = 0;
  const broker: CredentialBrokerHandle = { root, ledgerPath: join(root, 'spend-ledger.json'),
    model: 'test-model', maxBudgetUsd: 1, child: { pid: 42 } };
  const ledger = await stopCredentialBroker(broker, {
    drainTimeoutMs: 1_000,
    pollMs: 100,
    readLedger: path => {
      writeCredentialBrokerLedger(path, ++reads < 3 ? incomplete : complete);
      return readCredentialBrokerLedger(path);
    },
    requestStop: child => { graceful = child.pid; alive = false; },
    alive: () => alive,
    sleep: async ms => { slept += ms; clock += ms; },
    now: () => clock,
  });
  assert.ok(ledger);
  assert.equal(ledger.complete, true);
  assert.equal(reads, 4, 'the final read must happen after termination');
  assert.equal(slept, 200);
  assert.equal(graceful, 42);
  assert.equal(broker.finalDiagnostics?.termination?.forceRequested, false);
  // No run artifact or in-memory receipt is needed to recover settled spend.
  broker.finalLedger = null;
  broker.finalDiagnostics = null;
  assert.deepEqual(readdirSync(root), ['spend-ledger.json']);
  assert.deepEqual(readCredentialBrokerLedger(broker.ledgerPath,
    { model: 'test-model', maxBudgetUsd: 1 }), complete);
});

test('credential broker forces termination and records typed shutdown errors', async t => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-broker-force-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  let alive = true;
  let forced = null;
  let clock = 0;
  const broker: CredentialBrokerHandle = { root, ledgerPath: join(root, 'missing-ledger.json'),
    model: 'test-model', maxBudgetUsd: 1, child: { pid: 43 }, processState: {} };
  const ledger = await stopCredentialBroker(broker, {
    drainTimeoutMs: 0, gracefulTimeoutMs: 100, forceTimeoutMs: 100, pollMs: 25,
    readLedger: () => { throw new Error('ledger unavailable'); },
    requestStop: () => {},
    terminate: pid => { forced = pid; alive = false; },
    alive: () => alive,
    sleep: async ms => { clock += ms; },
    now: () => clock,
  });
  assert.equal(ledger, null);
  assert.equal(forced, 43);
  assert.deepEqual(broker.finalDiagnostics?.termination, {
    gracefulRequested: true, forceRequested: true, exited: true,
    gracefulTimeoutMs: 100, forceTimeoutMs: 100,
  });
  assert.deepEqual(broker.finalDiagnostics?.errors, [
    { type: 'ledger-read-error', phase: 'drain', message: 'ledger unavailable' },
    { type: 'ledger-read-error', phase: 'final', message: 'ledger unavailable' },
  ]);
  assert.deepEqual(readdirSync(root), []);
});


test('OpenAI broker isolates credentials, bounds requests and reconciles cached usage without CLI dollars', async () => {
  for (const model of ['gpt-5.6-sol', 'gpt-6-sol', 'gpt-6-astra']) {
    assert.doesNotThrow(() => createCredentialBroker({ provider: 'openai', mode: 'subscription-token',
      accountId: 'account', model, maxOutputTokens: 4096,
      credential: 'provider-secret-value-1234567890', sessionToken: 'session-token-value-1234567890' }));
  }
  assert.throws(() => createCredentialBroker({ provider: 'openai', mode: 'subscription-token',
    accountId: 'account', model: 'constructor', maxOutputTokens: 4096,
    credential: 'provider-secret-value-1234567890', sessionToken: 'session-token-value-1234567890' }),
  /no verified output-token bound/);
  assert.doesNotThrow(() => createCredentialBroker({ provider: 'openai', mode: 'subscription-token',
    accountId: 'account', model: 'new-account-model', maxOutputTokens: 4096,
    explicitOutputLimit: true, credential: 'provider-secret-value-1234567890',
    sessionToken: 'session-token-value-1234567890' }));
  const root = mkdtempSync(join(tmpdir(), 'openai-broker-'));
  const ledgerPath = join(root, 'ledger.json');
  const rates = { input: 1.75, output: 14, cacheRead: 0.175, cacheWrite5m: 0, cacheWrite1h: 0 };
  const usage = { input_tokens: 100, output_tokens: 10, input_tokens_details: { cached_tokens: 80 } };
  try {
    await withBroker('api-key', async ({ brokerPort, sessionToken, credential, seen }) => {
      const request = { path: '/v1/responses', headers: { authorization: `Bearer ${sessionToken}`,
        'chatgpt-account-id': 'spoofed', 'openai-project': 'spoofed' },
      body: JSON.stringify({ model: 'test-model', input: 'hello' }) };
      assert.equal((await send(brokerPort, request)).status, 200);
      assert.equal(seen[0]!.headers.authorization, `Bearer ${credential}`);
      assert.equal(seen[0]!.headers['x-api-key'], undefined);
      assert.equal(seen[0]!.headers['chatgpt-account-id'], undefined);
      assert.equal(seen[0]!.headers['openai-project'], undefined);
      assert.equal(JSON.parse(seen[0]!.body).max_output_tokens, 4096);
      assert.equal(JSON.parse(seen[0]!.body).service_tier, 'default');
      const ledger = readCredentialBrokerLedger(ledgerPath);
      assert.deepEqual(ledger.usage, { input: 20, output: 10, cacheRead: 80, cacheWrite5m: 0, cacheWrite1h: 0 });
      const reconciled = reconcileCredentialBrokerReceipt({ ledger, provider: 'openai',
        cliResult: { usage: { input_tokens: 20, output_tokens: 10, cache_read_input_tokens: 80, cache_creation_input_tokens: 0 } },
        model: 'test-model', maxBudgetUsd: 10, pricingRates: rates });
      assert.equal(reconciled.ok, true, reconciled.receipt.error ?? undefined);
      assert.equal(reconciled.receipt.cliCostUsd, null);
      assert.equal(reconciled.receipt.costUsd, 0.000189);
      assert.equal(reconciled.receipt.exact, true);
      // Features whose charges or input the token rates do not cover are forwarded and marked.
      const unpriced: Array<[Record<string, unknown>, UnpricedReason]> = [
        [{ tools: [{ type: 'file_search' }] }, 'hosted-tool'],
        [{ input: [{ type: 'item_reference', id: 'hidden-input' }] }, 'unpriced-input'],
        [{ input: [{ type: 'input_file', file_id: 'file-1' }] }, 'unpriced-input'],
        [{ input: [{ type: 'input_image', image_url: 'https://example.com/image.png' }] }, 'unpriced-input'],
        [{ audio: { voice: 'alloy' } }, 'unpriced-output'],
        [{ prompt: { id: 'stored-prompt' } }, 'stored-context'],
        [{ previous_response_id: 'resp_1' }, 'stored-context'],
        [{ conversation: 'conv_1' }, 'stored-context'],
        [{ service_tier: 'priority' }, 'service-tier'],
      ];
      for (const [override] of unpriced) {
        assert.equal((await send(brokerPort, { ...request,
          body: JSON.stringify({ model: 'test-model', ...override }) })).status, 200, JSON.stringify(override));
      }
      for (const override of [{ truncation: 'auto' }, { background: true }]) {
        assert.equal((await send(brokerPort, { ...request,
          body: JSON.stringify({ model: 'test-model', input: 'hello', ...override }) })).status, 200);
      }
      assert.equal(seen.length, unpriced.length + 3);
      assert.equal(JSON.parse(seen.at(-3)!.body).service_tier, 'priority');
      const marked = readCredentialBrokerLedger(ledgerPath);
      const expected = noUnpriced();
      for (const [, reason] of unpriced) expected[reason] += 1;
      assert.equal(marked.unpricedBillableRequests, unpriced.length);
      assert.deepEqual(marked.unpricedByReason, expected);
      const receipt = reconcileCredentialBrokerReceipt({ ledger: marked, provider: 'openai',
        cliResult: { usage: { input_tokens: 20, output_tokens: 10, cache_read_input_tokens: 80, cache_creation_input_tokens: 0 } },
        model: 'test-model', maxBudgetUsd: 10, pricingRates: rates });
      assert.equal(receipt.ok, true, receipt.receipt.error ?? undefined);
      assert.equal(receipt.receipt.exact, false);
      assert.equal(receipt.receipt.unpricedRequests, unpriced.length);
      assert.equal(receipt.receipt.costUsd, 0.002268);
    }, { provider: 'openai', ledgerPath, pricingRates: rates, maxBudgetUsd: 10,
      upstreamBody: `event: response.completed\ndata: ${JSON.stringify({ type: 'response.completed', response: { usage } })}\n\n` });
    await withBroker('subscription-token', async ({ brokerPort, sessionToken, seen, stats }) => {
      assert.equal((await send(brokerPort, { path: '/v1/responses',
        headers: { authorization: `Bearer ${sessionToken}`, 'chatgpt-account-id': 'spoofed' },
        body: JSON.stringify({ model: 'gpt-5.3-codex', input: 'hello' }) })).status, 200);
      assert.equal(seen[0]!.url, '/backend-api/codex/responses');
      assert.equal(seen[0]!.headers['chatgpt-account-id'], 'trusted-account');
      assert.equal(JSON.parse(seen[0]!.body).max_output_tokens, undefined);
      assert.equal(stats().estimatedBillableRequests, 1);
      assert.equal(readCredentialBrokerLedger(ledgerPath).providerFailure?.category, 'transport');
      assert.ok(stats().spentUsd >= 128_000 * rates.output / 1e6);
    }, { provider: 'openai', ledgerPath, accountId: 'trusted-account', model: 'gpt-5.3-codex',
      pricingRates: rates, maxBudgetUsd: 10,
      upstreamBody: 'event: response.created\ndata: {"type":"response.created"}\n\n' });
  } finally { rmSync(root, { recursive: true, force: true }); }
});


test('broker persists structured quota rejection without recording secret error text', async () => {
  const root = mkdtempSync(join(tmpdir(), 'provider-quota-'));
  const ledgerPath = join(root, 'ledger.json');
  try {
    await withBroker('api-key', async ({ brokerPort, sessionToken }) => {
      assert.equal((await send(brokerPort, { headers: { authorization: `Bearer ${sessionToken}` },
        body: JSON.stringify({ model: 'test-model', max_tokens: 10 }) })).status, 429);
      const ledger = readCredentialBrokerLedger(ledgerPath);
      assert.deepEqual(ledger.providerFailure, { category: 'quota', status: 429, code: 'insufficient_quota' });
      assert.equal(ledger.spentUsd, 0);
      assert.equal(ledger.complete, true);
      assert.ok(!readFileSync(ledgerPath, 'utf8').includes('do-not-record'));
    }, { ledgerPath, maxBudgetUsd: 1, pricingRates: PRICING_RATES, upstreamStatus: 429,
      upstreamBody: JSON.stringify({ error: { code: 'insufficient_quota', message: 'do-not-record' } }) });
  } finally { rmSync(root, { recursive: true, force: true }); }
});


test('OpenRouter broker freezes routing and records reported cost, not reservation pricing', async () => {
  const root = mkdtempSync(join(tmpdir(), 'openrouter-broker-'));
  const ledgerPath = join(root, 'ledger.json');
  const model = 'openai/test-model';
  const rates = { input: 3, output: 15, cacheRead: 0.3, cacheWrite5m: 6, cacheWrite1h: 6 };
  for (const invalid of [{ providerRoute: undefined }, { mode: 'subscription-token' },
    { maxBudgetUsd: undefined }, { model: 'openrouter/auto' }, { model: 'openai/test:nitro' }]) {
    assert.throws(() => createCredentialBroker({ provider: 'openrouter', mode: 'api-key', providerRoute: 'openai',
      credential: 'provider-secret-value-1234567890', sessionToken: 'session-token-value-1234567890',
      model, maxOutputTokens: 4096, maxBudgetUsd: 10, pricingRates: rates, ...invalid }), /OpenRouter/);
  }
  const response = { object: 'response', status: 'completed', model,
    usage: { input_tokens: 100, output_tokens: 10, input_tokens_details: { cached_tokens: 80 }, cost: 0.001 },
    openrouter_metadata: { requested: model, strategy: 'direct', attempt: 1, is_byok: false,
      endpoints: { available: [{ model, provider: 'OpenAI', selected: true }] } } };
  try {
    await withBroker('api-key', async ({ brokerPort, sessionToken, credential, seen }) => {
      // Request fields observed from the pinned Codex runner, without its prompt.
      const input = [{ type: 'message', role: 'user', content: [{ type: 'input_text', text: 'hello' }] }];
      const tools = [{ type: 'function', name: 'exec_command', parameters: { type: 'object', properties: {} } }];
      const request = { path: '/v1/responses', headers: { authorization: `Bearer ${sessionToken}`,
        'x-openrouter-provider': 'spoofed', 'x-api-key': 'spoofed', 'x-openrouter-metadata': 'disabled' },
      body: JSON.stringify({ model, instructions: 'Use the workspace.', input, tools,
        tool_choice: 'auto', parallel_tool_calls: true, reasoning: { effort: 'low', summary: 'auto' },
        store: false, stream: true, include: ['reasoning.encrypted_content'],
        prompt_cache_key: 'native-session', client_metadata: {} }) };
      for (const override of [{ provider: { allow_fallbacks: true } }, { models: ['other/model'] },
        { plugins: [{ id: 'web' }] }, { transforms: ['middle-out'] }, { preset: 'spoofed' }]) {
        assert.equal((await send(brokerPort, { ...request, body: JSON.stringify({ model, ...override }) })).status, 400);
      }
      assert.equal((await send(brokerPort, request)).status, 200);
      assert.equal(seen.length, 1);
      assert.equal(seen[0]!.url, '/api/v1/responses');
      assert.equal(seen[0]!.headers.authorization, `Bearer ${credential}`);
      assert.equal(seen[0]!.headers['x-api-key'], undefined);
      assert.equal(seen[0]!.headers['x-openrouter-provider'], undefined);
      assert.equal(seen[0]!.headers['x-openrouter-metadata'], 'enabled');
      const forwarded = JSON.parse(seen[0]!.body);
      assert.deepEqual(forwarded.input, input);
      assert.deepEqual(forwarded.tools, tools);
      assert.deepEqual(forwarded.provider, { only: ['openai'], order: ['openai'], allow_fallbacks: false,
        require_parameters: true, max_price: { prompt: 3, completion: 15, request: 0 } });
      assert.equal(forwarded.max_output_tokens, 4096);
      assert.deepEqual(forwarded.transforms, []);
      assert.deepEqual(forwarded.plugins, []);
      const ledger = readCredentialBrokerLedger(ledgerPath);
      assert.equal(ledger.spentUsd, 0.001);
      assert.equal(ledger.providerReportedCostUsd, 0.001);
      assert.deepEqual(ledger.upstreamProviders, ['OpenAI']);
      const reconciled = reconcileCredentialBrokerReceipt({ ledger, provider: 'openrouter',
        cliResult: { usage: ZERO_RAW_USAGE }, model, maxBudgetUsd: 10, pricingRates: rates });
      assert.equal(reconciled.ok, true, reconciled.receipt.error ?? undefined);
      assert.equal(reconciled.receipt.costSource, 'provider-reported');
      assert.equal(reconciled.receipt.calculatedCostUsd, null);
      assert.equal(reconciled.receipt.costUsd, 0.001);
      assert.equal(reconciled.receipt.exact, true);
      // Reported cost includes hosted features, so they stay priced.
      for (const override of [{ tools: [{ type: 'web_search' }] }, { previous_response_id: 'resp_1' },
        { modalities: ['image'] }, { truncation: 'auto' }]) {
        assert.equal((await send(brokerPort, { ...request, body: JSON.stringify({ model, input, ...override }) })).status, 200);
      }
      const hosted = readCredentialBrokerLedger(ledgerPath);
      assert.equal(hosted.unpricedBillableRequests, 0);
      assert.equal(hosted.spentUsd, 0.005);
      const hostedReceipt = reconcileCredentialBrokerReceipt({ ledger: hosted, provider: 'openrouter',
        cliResult: { usage: ZERO_RAW_USAGE }, model, maxBudgetUsd: 10, pricingRates: rates });
      assert.equal(hostedReceipt.ok, true, hostedReceipt.receipt.error ?? undefined);
      assert.equal(hostedReceipt.receipt.exact, true);
    }, { provider: 'openrouter', providerRoute: 'openai', model, ledgerPath, pricingRates: rates, maxBudgetUsd: 10,
      upstreamBody: `data: ${JSON.stringify({ type: 'response.completed', response })}\n\n` });
    // A hosted tool's reported fee can exceed a token reservation without failing routing integrity.
    await withBroker('api-key', async ({ brokerPort, sessionToken, seen }) => {
      const request = { path: '/v1/responses', headers: { authorization: `Bearer ${sessionToken}` },
        body: JSON.stringify({ model, input: 'hello', tools: [{ type: 'web_search' }] }) };
      assert.equal((await send(brokerPort, request)).status, 200);
      assert.equal((await send(brokerPort, request)).status, 200);
      assert.equal(seen.length, 2);
      assert.equal(readCredentialBrokerLedger(ledgerPath).providerIntegrityError, undefined);
    }, { provider: 'openrouter', providerRoute: 'openai', model, ledgerPath, pricingRates: rates, maxBudgetUsd: 50,
      upstreamBody: JSON.stringify({ ...response, usage: { ...response.usage, cost: 11 } }) });
    for (const changed of [ { usage: { ...response.usage, cost: undefined } },
      { openrouter_metadata: { ...response.openrouter_metadata, is_byok: true } },
      { openrouter_metadata: { ...response.openrouter_metadata, attempt: 2 } },
      { model: 'other/model' }, { usage: { ...response.usage, cost: 11 } } ]) {
      await withBroker('api-key', async ({ brokerPort, sessionToken, seen }) => {
        const request = { path: '/v1/responses', headers: { authorization: `Bearer ${sessionToken}` },
          body: JSON.stringify({ model, input: 'hello' }) };
        assert.equal((await send(brokerPort, request)).status, 200);
        assert.equal((await send(brokerPort, request)).status, 502);
        assert.equal(seen.length, 1);
        const ledger = readCredentialBrokerLedger(ledgerPath);
        const receipt = reconcileCredentialBrokerReceipt({ ledger, provider: 'openrouter',
          cliResult: { usage: ZERO_RAW_USAGE }, model, maxBudgetUsd: 10, pricingRates: rates });
        assert.equal(receipt.ok, false);
        if (changed.usage?.cost === 11) assert.equal(receipt.receipt.costUsd, 11, 'never clip actual spend');
      }, { provider: 'openrouter', providerRoute: 'openai', model, ledgerPath, pricingRates: rates, maxBudgetUsd: 10,
        upstreamBody: JSON.stringify({ ...response, ...changed }) });
    }
  } finally { rmSync(root, { recursive: true, force: true }); }
});


test('OpenAI inline screenshots retain input and reserve bounded vision tokens', () => {
  const image = { type: 'input_image', image_url: 'data:image/png;base64,aGVsbG8=', detail: 'original' };
  for (const model of ['gpt-6-astra', 'gpt-5.6-sol']) {
    const protocol = brokerProtocol({ provider: 'openai', mode: 'subscription-token',
      model, accountId: 'test' } as BrokerConfig);
    const input = [{ type: 'custom_tool_call_output', output: [image] }];
    const request = protocol.parseRequest(Buffer.from(JSON.stringify({ model, input })), '/v1/responses');
    assert.deepEqual(request.input, input);
    assert.equal(protocol.inputTokenAdjustment!(request), 36_001 - image.image_url.length);
    assert.equal(imageTokenAdjustment([image, image], model), 2 * (36_001 - image.image_url.length));
    const large = { ...image, image_url: 'data:image/png;base64,' + 'A'.repeat(1_000_000) };
    const body = JSON.stringify({ model, input: [large] });
    assert.ok(Buffer.byteLength(body) + imageTokenAdjustment([large], model) < 37_000,
      'a large screenshot must not reserve its base64 bytes as text tokens');
    assert.deepEqual(protocol.requestPricing(request), { unpriced: null, requiresUsage: null, bounded: true });
    const remote = protocol.parseRequest(Buffer.from(JSON.stringify({ model,
      input: [{ ...image, image_url: 'https://example.com/image.png' }] })), '/v1/responses');
    assert.equal(protocol.inputTokenAdjustment!(remote), 0);
    assert.deepEqual(protocol.requestPricing(remote), { unpriced: 'unpriced-input', requiresUsage: 'unpriced-input', bounded: false });
  }
  const unverified = brokerProtocol({ provider: 'openai', mode: 'subscription-token',
    model: 'gpt-5.3-codex', accountId: 'test' } as BrokerConfig);
  const inline = unverified.parseRequest(Buffer.from(JSON.stringify({ model: 'gpt-5.3-codex', input: [image] })), '/v1/responses');
  assert.deepEqual(unverified.requestPricing(inline), { unpriced: null, requiresUsage: 'unpriced-input', bounded: false });
});

test('Sol screenshot receipts require usage, not an image reservation bound', async t => {
  const root = mkdtempSync(join(tmpdir(), 'sol-priced-image-'));
  const ledgerPath = join(root, 'ledger.json');
  const rates = { input: 2, output: 14, cacheRead: 0.2, cacheWrite5m: 0, cacheWrite1h: 0 };
  const usage = { input_tokens: 1000, output_tokens: 100, input_tokens_details: { cached_tokens: 500 } };
  const cases = [
    { name: 'complete usage', body: { object: 'response', status: 'completed', usage }, unknown: false },
    { name: 'missing usage', body: { object: 'response', status: 'completed' }, unknown: true },
    { name: 'invalid usage', body: { object: 'response', status: 'completed',
      usage: { ...usage, input_tokens: -1 } }, unknown: true },
    { name: 'HTTP refusal has no usage charge', body: { error: { message: 'unavailable' } }, status: 503, unknown: false },
    { name: 'hosted tool', body: { object: 'response', status: 'completed', usage },
      tools: [{ type: 'file_search' }], unknown: true },
    // A web search is priced from tokens until the response shows one ran.
    { name: 'unused web search', body: { object: 'response', status: 'completed', usage, output: [] },
      tools: [{ type: 'web_search' }], unknown: false },
    { name: 'web search', body: { object: 'response', status: 'completed', usage,
      output: [{ id: 'ws_1', type: 'web_search_call', status: 'completed' }] },
      tools: [{ type: 'web_search' }], unknown: true, searches: 1 },
  ];
  try { for (const row of cases) await t.test(row.name, async () => {
    await withBroker('subscription-token', async ({ brokerPort, sessionToken, seen }) => {
      const input = [{ type: 'custom_tool_call_output', output: [{ type: 'input_image',
        image_url: 'data:image/png;base64,aGVsbG8=', detail: 'original' }] }];
      const response = await send(brokerPort, { path: '/v1/responses',
        headers: { authorization: `Bearer ${sessionToken}` }, body: JSON.stringify({ model: 'gpt-6-sol', input,
          ...(row.tools ? { tools: row.tools } : {}) }) });
      assert.equal(response.status, row.status ?? 200);
      assert.deepEqual(JSON.parse(seen[0]!.body).input, input);
      const ledger = readCredentialBrokerLedger(ledgerPath);
      const reconciled = reconcileCredentialBrokerReceipt({ ledger, provider: 'openai',
        cliResult: { usage: ZERO_RAW_USAGE }, model: 'gpt-6-sol', maxBudgetUsd: 2, pricingRates: rates });
      assert.equal(reconciled.ok, true, reconciled.receipt.error ?? undefined);
      assert.equal(reconciled.receipt.exact, !row.unknown);
      if (!row.unknown) assert.equal(reconciled.receipt.costUsd, row.status ? 0 : 0.0025);
      assert.equal(reconciled.receipt.unpricedRequests, row.unknown ? 1 : 0);
      assert.equal(reconciled.receipt.webSearchCalls, row.searches ?? 0);
    }, { provider: 'openai', model: 'gpt-6-sol', accountId: 'test', ledgerPath,
      pricingRates: rates, maxBudgetUsd: 2,
      upstreamBody: JSON.stringify(row.body), upstreamStatus: row.status ?? 200 });
  }); } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('output reservations honor API caps without assuming account endpoints enforce them', () => {
  for (const model of ['gpt-6-astra', 'gpt-6-sol']) {
    for (const mode of ['api-key', 'subscription-token'] as const) {
      const protocol = brokerProtocol({ provider: 'openai', mode, model,
        accountId: 'test', maxOutputTokens: 4096 } as BrokerConfig);
      const payload = protocol.parseRequest(Buffer.from(JSON.stringify({ model,
        input: 'hello', max_output_tokens: 1024, reasoning: { effort: 'medium' } })), '/v1/responses');
      assert.equal(protocol.outputLimit(payload), mode === 'api-key' ? 1024 : 128_000);
      assert.deepEqual(payload.reasoning, { effort: 'medium' });
      assert.equal(payload.model, model);
    }
  }
});

test('a Docker broker treats a missing or stale controller heartbeat as controller loss', () => {
  const root = mkdtempSync(join(tmpdir(), 'broker-heartbeat-'));
  try {
    const heartbeat = join(root, 'heartbeat');
    assert.equal(heartbeatStale(heartbeat, Date.now()), true, 'missing heartbeat');
    writeFileSync(heartbeat, '');
    assert.equal(heartbeatStale(heartbeat, Date.now()), false, 'fresh heartbeat');
    assert.equal(heartbeatStale(heartbeat, Date.now() + 61_000), true, 'stale heartbeat');
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('a SuperGrok broker signs chat proxy calls itself and forwards account reads unbilled', async () => {
  const completed = `event: response.completed\ndata: ${JSON.stringify({ type: 'response.completed', response: {
    object: 'response', status: 'completed', model: 'grok-4.6',
    usage: { input_tokens: 100, input_tokens_details: { cached_tokens: 40 }, output_tokens: 10 } } })}\n\n`;
  const call = (sessionToken: string, payload: Record<string, unknown>) => ({ path: '/v1/responses',
    headers: { authorization: `Bearer ${sessionToken}`, 'x-xai-token-auth': 'claimed', 'content-type': 'application/json' },
    body: JSON.stringify(payload) });
  await withBroker('subscription-token', async ({ brokerPort, sessionToken, credential, seen, stats }) => {
    const reads = { authorization: `Bearer ${sessionToken}` };
    assert.equal((await send(brokerPort, { method: 'GET', path: '/v1/user', headers: reads, body: '' })).status, 200);
    assert.equal((await send(brokerPort, { method: 'GET', path: '/v1/conversations', headers: reads, body: '' })).status, 404);
    assert.equal((await send(brokerPort, { method: 'GET', path: '/v1/user', body: '' })).status, 401);
    assert.equal((await send(brokerPort, call(sessionToken, { model: 'grok-4.7', max_output_tokens: 128_001, input: [] }))).status, 400);
    assert.equal((await send(brokerPort, call(sessionToken, { model: 'grok-4.7', input: [] }))).status, 200);
    assert.equal(JSON.parse(seen[1]!.body).max_output_tokens, undefined, 'an account call goes as sent');
    // The CLI compresses large bodies; the broker forwards them as plain JSON.
    const compressed = call(sessionToken, { model: 'grok-4.7', input: [] });
    assert.equal((await send(brokerPort, { ...compressed, headers: { ...compressed.headers, 'content-encoding': 'zstd' },
      body: zstdCompressSync(Buffer.from(compressed.body)) })).status, 200);
    assert.equal(JSON.parse(seen[2]!.body).model, 'grok-4.7');
    assert.equal(seen[2]!.headers['content-encoding'], undefined);
    assert.equal((await send(brokerPort, { ...compressed, headers: { ...compressed.headers, 'content-encoding': 'br' } })).status, 400);
    // A grok-4.7 session still titles itself on grok-4.6; only that capped call is accepted.
    assert.equal((await send(brokerPort, call(sessionToken, { model: 'grok-4.6', max_output_tokens: 100, input: [] }))).status, 200);
    assert.equal((await send(brokerPort, call(sessionToken, { model: 'grok-4.6', max_output_tokens: 101, input: [] }))).status, 400);
    assert.equal((await send(brokerPort, call(sessionToken, { model: 'grok-4.5', input: [] }))).status, 400);
    assert.deepEqual(seen.map(request => [request.method, request.url]),
      [['GET', '/v1/user'], ['POST', '/v1/responses'], ['POST', '/v1/responses'], ['POST', '/v1/responses']]);
    for (const request of seen) {
      assert.equal(request.headers.authorization, `Bearer ${credential}`);
      assert.equal(request.headers['x-xai-token-auth'], 'xai-grok-cli');
    }
    await waitFor(() => stats().completedBillableRequests === 3);
    assert.equal(stats().billableRequests, 3, 'account reads are not provider spend');
  }, { provider: 'xai', model: 'grok-4.7', maxOutputTokens: 128_000, upstreamBody: completed,
    upstreamHeaders: { 'content-type': 'text/event-stream' }, maxBudgetUsd: 10,
    pricingRates: { input: 2, output: 6, cacheRead: 0.5, cacheWrite5m: 2, cacheWrite1h: 2 } });
  await withBroker('api-key', async ({ brokerPort, sessionToken, credential, seen }) => {
    assert.equal((await send(brokerPort, { method: 'GET', path: '/v1/user',
      headers: { authorization: `Bearer ${sessionToken}` }, body: '' })).status, 404, 'an API key has no session service');
    assert.equal((await send(brokerPort, call(sessionToken, { model: 'grok-4.6', input: [] }))).status, 200);
    assert.equal(JSON.parse(seen[0]!.body).max_output_tokens, 128_000, 'an API call gets the plan cap');
    assert.equal(seen[0]!.headers.authorization, `Bearer ${credential}`);
    assert.equal(seen[0]!.headers['x-xai-token-auth'], undefined);
    assert.equal(seen[0]!.headers['x-api-key'], undefined);
  }, { provider: 'xai', model: 'grok-4.6', maxOutputTokens: 128_000 });
});

test('a call still open when the broker stops is settled at its reserved ceiling, not left unpriced', async () => {
  // The upstream sends headers, then never finishes the response.
  const upstreamServer = createServer((request, response) => {
    request.resume();
    request.on('end', () => { response.writeHead(200, { 'content-type': 'text/event-stream' }); response.write(': open\n\n'); });
  });
  const upstreamPort = await listen(upstreamServer);
  const sessionToken = 'session-token-value-1234567890';
  const { server, stats, abandonInFlight } = createCredentialBroker({ provider: 'xai', mode: 'api-key',
    credential: 'provider-secret-value-1234567890', sessionToken, model: 'grok-4.6', maxOutputTokens: 1000, maxBudgetUsd: 10,
    pricingRates: { input: 2, output: 6, cacheRead: 0.5, cacheWrite5m: 2, cacheWrite1h: 2 } }, {
    requestUpstream: httpRequest, upstream: { protocol: 'http:', hostname: '127.0.0.1', port: upstreamPort } });
  const brokerPort = await listen(server);
  try {
    const client = httpRequest({ hostname: '127.0.0.1', port: brokerPort, method: 'POST', path: '/v1/responses',
      headers: { authorization: `Bearer ${sessionToken}`, 'content-type': 'application/json' } });
    client.on('error', () => {});
    client.end(JSON.stringify({ model: 'grok-4.6', input: [] }));
    await waitFor(() => stats().billableRequests === 1 && stats().reservedUsd > 0);
    const reserved = stats().reservedUsd;
    abandonInFlight();
    const { acceptedRequests, billableRequests, completedBillableRequests, estimatedBillableRequests, spentUsd, reservedUsd } = stats();
    assert.deepEqual({ acceptedRequests, billableRequests, completedBillableRequests, estimatedBillableRequests, spentUsd, reservedUsd },
      { acceptedRequests: 1, billableRequests: 1, completedBillableRequests: 1, estimatedBillableRequests: 1, spentUsd: reserved,
        reservedUsd: 0 });
    client.destroy();
  } finally {
    server.closeAllConnections(); upstreamServer.closeAllConnections();
    await close(server); await close(upstreamServer);
  }
});
