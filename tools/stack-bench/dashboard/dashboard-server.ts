#!/usr/bin/env node
import { prepareRun, runSetupCatalog, submitPreparedRun } from '../src/campaigns/run-setup.js';
import { discoverModels } from '../src/agents/model-discovery.js';

import { randomBytes, randomUUID, timingSafeEqual } from 'node:crypto';
import { appendFileSync, closeSync, createReadStream, existsSync, mkdirSync, openSync, statSync } from 'node:fs';
import { createServer } from 'node:http';
import type { IncomingMessage, ServerResponse } from 'node:http';
import { basename, dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { spawn } from 'node:child_process';
import { parseArgs as parseNodeArgs } from 'node:util';

import { contained, readCampaignArtifactBody,
  readJsonLines, resolveCampaignArtifact, summarizeCampaign,
} from './dashboard-model.js';
import type { DashboardPlan } from './dashboard-model.js';
import { createDashboardReader } from './dashboard-reader.js';
import { watchCampaigns } from './dashboard-events.js';
import type { CampaignChange, CampaignWatcher } from './dashboard-events.js';
import { STACK_BENCH_ROOT } from '../src/package-root.js';
import { referenceRuns } from './dashboard-reference-runs.js';
import { checkGuidePage } from './check-guide.js';
import { SAFE_RESULT_NAME, stackBenchResultsRoot } from '../src/runtime/operational-paths.js';
import { controllerRuntimeCommand, controllerChildEnvironment } from '../appliance/controller.js';
import { AccountInUseError, accountStatuses, removeAccount, saveAccount } from '../appliance/accounts.js';
import { requestCampaignCancellation } from '../src/campaigns/campaign-lock.js';
import { readCampaignTimeBudget, requestCampaignTimeGrant } from '../src/campaigns/campaign-time-grant.js';
import { redactCredentials } from '../src/evidence/diagnostic-sanitizer.js';
import { submitExecutionJob, listExecutionJobs, readExecutionJob, cancelExecutionJob }
  from '../src/campaigns/execution-jobs.js';

const DASHBOARD_ROOT = dirname(fileURLToPath(import.meta.url));
const PUBLIC_ROOT = join(DASHBOARD_ROOT, 'public');
const SPA_PATH = /^\/(?:new|plans|accounts|c\/[^/]+(?:\/a\/[^/]+)?)$/;
const HEARTBEAT_MS = 25_000;
const LOOPBACK = new Set(['127.0.0.1', '::1', 'localhost']);
const STATIC = new Map<string, readonly [file: string, contentType: string]>([
  ['/', ['index.html', 'text/html; charset=utf-8']],
  ['/app.js', ['app.js', 'text/javascript; charset=utf-8']],
  ['/check-guide.js', ['check-guide.js', 'text/javascript; charset=utf-8']],
  ['/climb.js', ['climb.js', 'text/javascript; charset=utf-8']],
  ['/format.js', ['format.js', 'text/javascript; charset=utf-8']],
  ['/graph.js', ['graph.js', 'text/javascript; charset=utf-8']],
  ['/metrics.js', ['metrics.js', 'text/javascript; charset=utf-8']],
  // Shared with the CLI so a state has one name on every surface.
  ['/src/evidence/status-words.js', ['../../src/evidence/status-words.js', 'text/javascript; charset=utf-8']],
  ['/views/attempt.js', ['views/attempt.js', 'text/javascript; charset=utf-8']],
  ['/views/campaign.js', ['views/campaign.js', 'text/javascript; charset=utf-8']],
  ['/views/accounts.js', ['views/accounts.js', 'text/javascript; charset=utf-8']],
  ['/views/campaigns.js', ['views/campaigns.js', 'text/javascript; charset=utf-8']],
  ['/views/plans.js', ['views/plans.js', 'text/javascript; charset=utf-8']],
  ['/views/run-setup.js', ['views/run-setup.js', 'text/javascript; charset=utf-8']],
  ['/styles.css', ['styles.css', 'text/css; charset=utf-8']],
  ['/favicon.svg', ['favicon.svg', 'image/svg+xml']],
  // The brand faces are served from here rather than a CDN: the dashboard's own
  // content-security-policy allows 'self' only, and the appliance has no
  // outbound access to fetch them at view time.
  ['/fonts/source-sans-3-latin-400-normal.woff2', ['fonts/source-sans-3-latin-400-normal.woff2', 'font/woff2']],
  ['/fonts/source-sans-3-latin-500-normal.woff2', ['fonts/source-sans-3-latin-500-normal.woff2', 'font/woff2']],
  ['/fonts/source-sans-3-latin-600-normal.woff2', ['fonts/source-sans-3-latin-600-normal.woff2', 'font/woff2']],
  ['/fonts/ibm-plex-mono-latin-400-normal.woff2', ['fonts/ibm-plex-mono-latin-400-normal.woff2', 'font/woff2']],
  ['/fonts/ibm-plex-mono-latin-500-normal.woff2', ['fonts/ibm-plex-mono-latin-500-normal.woff2', 'font/woff2']],
  ['/fonts/ibm-plex-mono-latin-600-normal.woff2', ['fonts/ibm-plex-mono-latin-600-normal.woff2', 'font/woff2']],
  ['/fonts/newsreader-latin-500-normal.woff2', ['fonts/newsreader-latin-500-normal.woff2', 'font/woff2']],
  ['/fonts/newsreader-latin-600-normal.woff2', ['fonts/newsreader-latin-600-normal.woff2', 'font/woff2']],
]);

interface DashboardArgs {
  host: string;
  port: number;
  resultsRoot: string;
  plansRoot: string;
  allowContainerBind: boolean;
}

export interface DashboardOperation {
  id: string;
  updatedAt: string;
  [key: string]: unknown;
}

function dashboardOperation(value: unknown): DashboardOperation {
  if (!value || typeof value !== 'object') throw new Error('dashboard operation must be an object');
  const id = 'id' in value ? value.id : undefined;
  const updatedAt = 'updatedAt' in value ? value.updatedAt : undefined;
  if (typeof id !== 'string' || !id) throw new Error('dashboard operation id is required');
  if (typeof updatedAt !== 'string' || !updatedAt) {
    throw new Error('dashboard operation updatedAt is required');
  }
  return { ...value, id, updatedAt };
}

export interface OperationFeed {
  readonly path?: string;
  append(event: DashboardOperation): void;
  list(): DashboardOperation[];
}

export interface LaunchChild {
  pid?: number;
  once(event: 'error', listener: (error: Error) => void): unknown;
  once(event: 'exit', listener: (code: number | null, signal: NodeJS.Signals | null) => void): unknown;
}

export interface LaunchInput {
  command: 'resume' | 'work';
  jobId?: string;
  plan: DashboardPlan & { path: string };
  output: string;
  operationId: string;
  resultsRoot: string;
  feed: OperationFeed;
  env?: NodeJS.ProcessEnv;
}

export interface DashboardServerOptions {
  resultsRoot: string;
  plansRoot: string;
  allowLaunch?: boolean;
  token?: string;
  feed?: OperationFeed;
  launch?: (input: LaunchInput) => LaunchChild;
  plans?: () => DashboardPlan[] | Promise<DashboardPlan[]>;
}

function errorMessage(error: unknown): string {
  return redactCredentials(error instanceof Error ? error.message : String(error));
}

function loopbackHost(value: unknown): boolean {
  return /^(?:localhost|127\.0\.0\.1|\[::1\])(?::\d+)?$/i.test(String(value ?? ''));
}

function sameSecret(actual: unknown, expected: unknown): boolean {
  if (typeof actual !== 'string' || typeof expected !== 'string') return false;
  const left = Buffer.from(actual);
  const right = Buffer.from(expected);
  return left.length === right.length && timingSafeEqual(left, right);
}

function controlAuthorized(request: IncomingMessage, host: string | undefined,
  csrfToken: string): boolean {
  return request.headers.origin === `http://${host}`
    && sameSecret(request.headers['x-stack-bench-token'], csrfToken);
}

export function parseDashboardArgs(argv: string[], env: NodeJS.ProcessEnv = process.env): DashboardArgs {
  const { values } = parseNodeArgs({ args: argv.slice(2), options: {
    host: { type: 'string' }, port: { type: 'string' }, results: { type: 'string' },
    'allow-container-bind': { type: 'boolean' },
  } });
  const args: DashboardArgs = { host: values.host ?? '127.0.0.1',
    port: values.port === undefined ? 7331 : Number(values.port),
    resultsRoot: stackBenchResultsRoot(STACK_BENCH_ROOT, env),
    plansRoot: '', allowContainerBind: values['allow-container-bind'] ?? false };
  if (values.results) args.resultsRoot = resolve(values.results);
  args.plansRoot = join(args.resultsRoot, 'plans');
  const applianceContainerBind = args.allowContainerBind
    && env.STACK_BENCH_APPLIANCE === '1' && args.host === '0.0.0.0';
  if (!LOOPBACK.has(args.host) && !applianceContainerBind) {
    throw new Error('dashboard must bind to localhost or a loopback address');
  }
  if (!Number.isInteger(args.port) || args.port < 1 || args.port > 65535) {
    throw new Error('dashboard port must be an integer from 1 through 65535');
  }
  return args;
}

function json(response: ServerResponse, status: number, value: unknown): void {
  const body = Buffer.from(`${JSON.stringify(value)}\n`);
  response.writeHead(status, { 'content-type': 'application/json; charset=utf-8',
    'content-length': body.length, 'cache-control': 'no-store' });
  response.end(body);
}

function securityHeaders(response: ServerResponse): void {
  response.setHeader('content-security-policy', "default-src 'self'; connect-src 'self'; img-src 'self' data:; script-src 'self'; style-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'");
  response.setHeader('x-content-type-options', 'nosniff');
  response.setHeader('x-frame-options', 'DENY');
  response.setHeader('referrer-policy', 'no-referrer');
}

class RequestBodyError extends Error {}

async function body(request: IncomingMessage): Promise<unknown> {
  const chunks: Buffer[] = [];
  let bytes = 0;
  for await (const chunk of request) {
    const buffer = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
    bytes += buffer.length;
    if (bytes > 16 * 1024) throw new RequestBodyError('request body is too large');
    chunks.push(buffer);
  }
  try { return JSON.parse(Buffer.concat(chunks).toString('utf8'));
  } catch { throw new RequestBodyError('request body must be valid JSON'); }
}

function createOperationFeed(resultsRoot: string): OperationFeed {
  const root = join(resolve(resultsRoot), 'dashboard');
  const path = join(root, 'operations.jsonl');
  mkdirSync(root, { recursive: true });
  return {
    path,
    append(event: DashboardOperation) {
      appendFileSync(path, `${JSON.stringify(event)}\n`, { encoding: 'utf8', mode: 0o600 });
    },
    list() {
      const latest = new Map<string, DashboardOperation>();
      for (const value of readJsonLines(path)) {
        const event = dashboardOperation(value);
        latest.set(event.id, { ...(latest.get(event.id) ?? {}), ...event });
      }
      return [...latest.values()].sort((left, right) => right.updatedAt.localeCompare(left.updatedAt));
    },
  };
}

function launchCampaign({ command, jobId, plan, output, operationId, resultsRoot, feed,
  env = process.env }: LaunchInput): LaunchChild {
  const runtime = controllerRuntimeCommand(command === 'work'
    ? ['job', 'work', jobId!, '--results', resultsRoot, '--host', env.STACK_BENCH_HOST_ID ?? 'local']
    : jobId ? ['job', 'resume', jobId, '--results', resultsRoot]
      : ['campaign', command, plan.path, '--out', output], env);
  feed.append({ id: operationId, updatedAt: new Date().toISOString(),
    containerName: runtime.containerName, ownershipLabel: runtime.ownershipLabel });
  const operationsRoot = join(resolve(resultsRoot), 'dashboard', 'operations');
  mkdirSync(operationsRoot, { recursive: true });
  const stdoutPath = join(operationsRoot, `${operationId}.stdout.log`);
  const stderrPath = join(operationsRoot, `${operationId}.stderr.log`);
  const stdout = openSync(stdoutPath, 'a', 0o600);
  const stderr = openSync(stderrPath, 'a', 0o600);
  let child;
  try {
    child = spawn(runtime.executable, runtime.args, {
      cwd: STACK_BENCH_ROOT, env: runtime.env, stdio: ['ignore', stdout, stderr], windowsHide: true,
    });
  } finally {
    closeSync(stdout);
    closeSync(stderr);
  }
  child.once('error', error => feed.append({ schemaVersion: 1, id: operationId,
    status: 'failed', updatedAt: new Date().toISOString(), error: errorMessage(error) }));
  child.once('exit', (code, signal) => feed.append({ schemaVersion: 1, id: operationId,
    status: code === 0 ? 'completed' : 'failed', updatedAt: new Date().toISOString(),
    exitCode: code, signal }));
  return child;
}

export function createDashboardServer(options: DashboardServerOptions) {
  const resultsRoot = resolve(options.resultsRoot);
  const plansRoot = resolve(options.plansRoot);
  const allowLaunch = options.allowLaunch ?? process.env.STACK_BENCH_APPLIANCE === '1';
  const token = options.token ?? randomBytes(24).toString('base64url');
  const feed = options.feed ?? createOperationFeed(resultsRoot);
  const launch = options.launch ?? launchCampaign;
  // The environment a run gets, so readiness and preparation see the accounts it will use.
  const runEnvironment = (): NodeJS.ProcessEnv => options.launch ? process.env : controllerChildEnvironment(process.env);
  // Plan compilation runs in the reader worker, which keeps its cache.
  const plans = options.plans ?? (() => reader.read('discoverPlans', plansRoot));
  const launchReservations = new Set<string>();
  const dispatchJob = (job: ReturnType<typeof submitExecutionJob>) => {
    const status = readExecutionJob(resultsRoot, job.id);
    const key = `job-${job.id}`;
    if (status.status === 'queued' && !launchReservations.has(key)) {
      launchReservations.add(key);
      const now = new Date().toISOString();
      const operation = { schemaVersion: 1, id: randomUUID(), type: 'campaign.run', status: 'running',
        createdAt: now, updatedAt: now, actor: 'local-operator', campaignId: job.key,
        campaignSha256: job.planSha256, outputName: key };
      feed.append(operation);
      try {
        const child = launch({ command: 'work', jobId: job.id,
          plan: { id: job.key, title: job.key, state: 'frozen', file: 'plan.json',
            path: join(resultsRoot, 'jobs', job.id, 'plan.json') },
          output: status.campaignDirectory, operationId: operation.id, resultsRoot, feed });
        child.once('error', () => launchReservations.delete(key));
        child.once('exit', () => launchReservations.delete(key));
        feed.append({ ...operation, pid: child.pid ?? null });
      } catch (error) {
        launchReservations.delete(key);
        feed.append({ ...operation, status: 'failed', error: errorMessage(error) });
        throw new Error(`Job ${job.id} is saved but dispatch failed. Retry Start with the same setup. ${errorMessage(error)}`);
      }
    }
    return { ...readExecutionJob(resultsRoot, job.id), campaignKey: key };
  };
  const campaignsRoot = join(resultsRoot, 'campaigns');
  const listeners = new Set<ServerResponse>();
  const reader = createDashboardReader();
  let watcher: CampaignWatcher | null = null;
  let heartbeat: NodeJS.Timeout | null = null;
  const broadcast = (change: CampaignChange): void => {
    const frame = `event: ${change.type}\ndata: ${JSON.stringify({ key: change.key,
      ...(change.attemptId === undefined ? {} : { attemptId: change.attemptId }) })}\n\n`;
    for (const listener of listeners) listener.write(frame);
  };
  const stopEvents = (): void => {
    watcher?.close();
    watcher = null;
    if (heartbeat) clearInterval(heartbeat);
    heartbeat = null;
  };
  const server = createServer(async (request, response) => {
    securityHeaders(response);
    try {
      if (!loopbackHost(request.headers.host)) {
        return json(response, 421, { error: 'Dashboard requests must use a loopback host.' });
      }
      const url = new URL(request.url ?? '/', `http://${request.headers.host ?? 'localhost'}`);
      if (request.method === 'GET' && url.pathname === '/checks') {
        const html = checkGuidePage();
        response.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' });
        response.end(html);
        return;
      }
      // The client routes are pages, not fragments: each serves the shell.
      const staticFile = STATIC.get(url.pathname)
        ?? (SPA_PATH.test(url.pathname) ? STATIC.get('/') : undefined);
      if (request.method === 'GET' && staticFile) {
        const [file, type] = staticFile;
        const path = join(PUBLIC_ROOT, file);
        const size = existsSync(path) ? statSync(path).size : 0;
        if (!size) return json(response, 404, { error: 'Not found' });
        response.writeHead(200, { 'content-type': type, 'content-length': size,
          'cache-control': file === 'index.html' ? 'no-store' : 'no-cache' });
        createReadStream(path).pipe(response);
        return;
      }
      if (request.method === 'GET' && url.pathname === '/api/run-setup') {
        return json(response, 200, runSetupCatalog(resultsRoot, allowLaunch ? runEnvironment() : process.env));
      }
      if (url.pathname === '/api/accounts' || url.pathname === '/api/accounts/remove') {
        if (!allowLaunch) return json(response, 503, { error: 'Accounts need the appliance.' });
        if (request.method === 'GET' && url.pathname === '/api/accounts') {
          return json(response, 200, accountStatuses(process.env, runEnvironment()));
        }
        if (request.method !== 'POST') return json(response, 405, { error: 'Method not allowed' });
        if (!controlAuthorized(request, request.headers.host, token)) {
          return json(response, 403, { error: 'The account request is not authorized.' });
        }
        if (!String(request.headers['content-type'] ?? '').toLowerCase().startsWith('application/json')) {
          return json(response, 415, { error: 'Account requests must use JSON.' });
        }
        // Errors name the step that failed and never repeat the request, which holds the secret.
        try {
          const input = await body(request);
          if (url.pathname.endsWith('/remove')) removeAccount(process.env, resultsRoot, input);
          else saveAccount(process.env, resultsRoot, input);
          return json(response, 200, accountStatuses(process.env, runEnvironment()));
        } catch (error) {
          if (error instanceof AccountInUseError) return json(response, 409, { error: error.message, studies: error.studies });
          return json(response, 400, { error: errorMessage(error) });
        }
      }
      if (request.method === 'GET' && url.pathname === '/api/run-setup/models') {
        if (!allowLaunch) return json(response, 503, { error: 'Model discovery requires the appliance.' });
        if (!sameSecret(request.headers['x-stack-bench-token'], token)) {
          return json(response, 403, { error: 'The model request is not authorized.' });
        }
        try {
          const adapter = url.searchParams.get('adapter') ?? '';
          const profile = url.searchParams.get('profile') ?? undefined;
          return json(response, 200, await discoverModels(adapter, profile));
        } catch (error) { return json(response, 400, { error: errorMessage(error) }); }
      }
      if (request.method === 'POST' && ['/api/runs/prepare', '/api/runs'].includes(url.pathname)) {
        if (!allowLaunch) return json(response, 503, { error: 'Run controls require the appliance.' });
        if (!controlAuthorized(request, request.headers.host, token)) {
          return json(response, 403, { error: 'The run request is not authorized.' });
        }
        if (!String(request.headers['content-type'] ?? '').toLowerCase().startsWith('application/json')) {
          return json(response, 415, { error: 'Run requests must use JSON.' });
        }
        try {
          const input = await body(request);
          if (url.pathname.endsWith('/prepare')) return json(response, 200, prepareRun(resultsRoot, input, runEnvironment()));
          // Validate dispatch configuration before publishing a job for workers.
          if (!options.launch) controllerRuntimeCommand(['job', 'work'], process.env);
          const job = submitPreparedRun(resultsRoot, input, runEnvironment());
          return json(response, 202, dispatchJob(job));
        } catch (error) { return json(response, 400, { error: errorMessage(error) }); }
      }
      if (request.method === 'GET' && url.pathname === '/api/health') {
        return json(response, 200, { ok: true, mode: allowLaunch ? 'controller' : 'read-only' });
      }
      if (request.method === 'GET' && url.pathname === '/api/overview') {
        const page = Number(url.searchParams.get('page') ?? 1);
        if (!Number.isSafeInteger(page) || page < 1) {
          return json(response, 400, { error: 'Use a positive page number.' });
        }
        return json(response, 200, { ...await reader.read('overviewPage', resultsRoot, page),
          canStart: allowLaunch, csrfToken: token });
      }
      if (request.method === 'GET' && url.pathname === '/api/reference-runs') {
        return json(response, 200, await referenceRuns(resultsRoot));
      }
      if (request.method === 'GET' && url.pathname === '/api/session') {
        return json(response, 200, { canStart: allowLaunch, csrfToken: token });
      }
      if (request.method === 'GET' && url.pathname === '/api/plans') {
        return json(response, 200, await plans());
      }
      const jobRoute = url.pathname.match(/^\/api\/jobs(?:\/([a-f0-9]{64})(?:\/(cancel|start))?)?$/);
      if (jobRoute) {
        const id = jobRoute[1], cancel = jobRoute[2] !== undefined;
        if (request.method === 'GET' && !cancel) {
          if (!id) {
            const after = url.searchParams.get('after') ?? '';
            const limit = Number(url.searchParams.get('limit') ?? 50);
            if ((after && !/^[a-f0-9]{64}$/.test(after)) || !Number.isSafeInteger(limit) || limit < 1 || limit > 200) {
              return json(response, 400, { error: 'Use a valid job cursor and a page size from 1 through 200.' });
            }
            return json(response, 200, listExecutionJobs(resultsRoot, { after, limit }));
          }
          if (!existsSync(join(resultsRoot, 'jobs', id, 'job.json'))) return json(response, 404, { error: 'Job not found.' });
          return json(response, 200, readExecutionJob(resultsRoot, id));
        }
        if (request.method === 'POST' && (!id || cancel)) {
          if (!allowLaunch) return json(response, 503, { error: 'Run controls are available inside the StackBench appliance.' });
          if (!controlAuthorized(request, request.headers.host, token)) {
            return json(response, 403, { error: 'The job request is not authorized.' });
          }
          if (id) {
            if (!existsSync(join(resultsRoot, 'jobs', id, 'job.json'))) return json(response, 404, { error: 'Job not found.' });
            if (jobRoute[2] === 'start') {
              if (!options.launch) controllerRuntimeCommand(['job', 'work'], process.env);
              return json(response, 202, dispatchJob(readExecutionJob(resultsRoot, id).job));
            }
            cancelExecutionJob(resultsRoot, id);
            return json(response, 202, readExecutionJob(resultsRoot, id));
          }
          if (!String(request.headers['content-type'] ?? '').toLowerCase().startsWith('application/json')) {
            return json(response, 415, { error: 'Job submissions must use JSON.' });
          }
          try {
            const job = submitExecutionJob(resultsRoot, await body(request));
            return json(response, 202, readExecutionJob(resultsRoot, job.id));
          } catch (error) { return json(response, 400, { error: errorMessage(error) }); }
        }
      }
      if (request.method === 'GET' && url.pathname === '/api/events') {
        response.writeHead(200, { 'content-type': 'text/event-stream; charset=utf-8',
          'cache-control': 'no-store', connection: 'keep-alive' });
        response.write(': open\n\n');
        listeners.add(response);
        watcher ??= watchCampaigns(campaignsRoot, broadcast,
          mode => console.log(`StackBench dashboard: campaign watcher ${mode}`));
        // A silent connection is dropped by proxies long before a campaign
        // writes anything.
        heartbeat ??= setInterval(() => {
          for (const listener of listeners) listener.write('event: reference\ndata: {}\n\n');
        }, HEARTBEAT_MS).unref();
        request.once('close', () => {
          listeners.delete(response);
          if (!listeners.size) stopEvents();
        });
        return;
      }
      const timeRoute = url.pathname.match(/^\/api\/campaigns\/([^/]+)\/attempts\/([^/]+)\/time$/);
      if (timeRoute && (request.method === 'GET' || request.method === 'POST')) {
        const key = decodeURIComponent(timeRoute[1] ?? '');
        if (!SAFE_RESULT_NAME.test(key)) return json(response, 400, { error: 'The campaign name is invalid.' });
        const directory = contained(campaignsRoot, key, 'campaign');
        const attemptId = decodeURIComponent(timeRoute[2] ?? '');
        if (request.method === 'GET') {
          if (!existsSync(directory)) return json(response, 404, { error: 'Not found' });
          try { return json(response, 200, readCampaignTimeBudget(directory, attemptId)); }
          catch (error) {
            if (error instanceof Error && error.message === `unknown attempt ${attemptId}`) {
              return json(response, 404, { error: 'Not found' });
            }
            throw error;
          }
        }
        if (!allowLaunch) return json(response, 503, { error: 'Run controls are available inside the StackBench appliance.' });
        if (!controlAuthorized(request, request.headers.host, token)) {
          return json(response, 403, { error: 'The time request is not authorized.' });
        }
        const input = await body(request) as { minutes?: unknown; grantId?: unknown } | null;
        if (!input || typeof input.minutes !== 'number' || !Number.isSafeInteger(input.minutes * 60_000)
          || !Number.isInteger(input.minutes) || input.minutes <= 0 || typeof input.grantId !== 'string') {
          return json(response, 400, { error: 'Positive whole minutes and a grant ID are required.' });
        }
        if (!existsSync(directory)) return json(response, 404, { error: 'Not found' });
        try {
          const receipt = requestCampaignTimeGrant(directory, {
            attemptId, grantId: input.grantId, minutes: input.minutes,
          });
          return json(response, receipt.disposition === 'rejected' ? 409 : 202,
            receipt.disposition === 'rejected' ? { ...receipt, error: receipt.reason } : receipt);
        } catch (error) {
          return json(response, 409, { error: errorMessage(error) });
        }
      }
      const stopRoute = url.pathname.match(/^\/api\/campaigns\/([^/]+)\/stop$/);
      if (request.method === 'POST' && stopRoute) {
        if (!allowLaunch) return json(response, 503, { error: 'Run controls are available inside the StackBench appliance.' });
        if (!controlAuthorized(request, request.headers.host, token)) {
          return json(response, 403, { error: 'The stop request is not authorized.' });
        }
        const key = decodeURIComponent(stopRoute[1] ?? '');
        if (!SAFE_RESULT_NAME.test(key)) return json(response, 400, { error: 'The campaign name is invalid.' });
        const input = await body(request);
        const owner = input && typeof input === 'object' && 'owner' in input ? input.owner : null;
        if (typeof owner !== 'string' || !/^[a-f0-9]{64}$/.test(owner)) {
          return json(response, 400, { error: 'The current controller identity is required.' });
        }
        const directory = contained(campaignsRoot, key, 'campaign');
        if (!existsSync(directory)) return json(response, 404, { error: 'Not found' });
        const campaign = summarizeCampaign(directory, { includeAttempts: false });
        if (!requestCampaignCancellation(directory,
          { id: campaign.id, contentSha256: campaign.sha256 }, owner)) {
          return json(response, 409, { error: 'The controller changed or stopped. Refresh the campaign.' });
        }
        const now = new Date().toISOString();
        const operation = { id: randomUUID(), type: 'campaign.stop', status: 'requested',
          updatedAt: now, campaignId: campaign.id, outputName: key, owner };
        feed.append(operation);
        return json(response, 202, operation);
      }
      const resumeRoute = url.pathname.match(/^\/api\/campaigns\/([^/]+)\/resume$/);
      if (request.method === 'POST' && resumeRoute) {
        if (!allowLaunch) return json(response, 503, { error: 'Run controls are available inside the StackBench appliance.' });
        if (!controlAuthorized(request, request.headers.host, token)) {
          return json(response, 403, { error: 'The run request is not authorized.' });
        }
        const key = decodeURIComponent(resumeRoute[1] ?? '');
        if (!SAFE_RESULT_NAME.test(key)) return json(response, 400, { error: 'The campaign name is invalid.' });
        const directory = contained(campaignsRoot, key, 'campaign');
        if (!existsSync(directory)) return json(response, 404, { error: 'Not found' });
        const campaign = summarizeCampaign(directory, { includeAttempts: false });
        const priorExecutions = campaign.summary?.executions ?? 0;
        if (campaign.mode !== 'dependency' || campaign.status !== 'prepared' || priorExecutions < 1) {
          return json(response, 409, { error: 'Only an interrupted campaign that is ready can resume.' });
        }
        const plan = (await plans()).find(item => item.id === campaign.id && item.sha256 === campaign.sha256);
        // A draft campaign can only exist as a model-free trial, which `campaign resume` continues.
        if (!plan || !['frozen', 'draft'].includes(plan.state)) {
          return json(response, 409, { error: 'The test plan used by this campaign is unavailable.' });
        }
        // A job's campaign resumes with the accounts and capacity policy the job saved.
        const jobId = /^job-([a-f0-9]{64})$/.exec(key)?.[1];
        const savedJob = jobId && existsSync(join(resultsRoot, 'jobs', jobId, 'job.json')) ? jobId : undefined;
        const reservation = `${campaign.id}:${campaign.sha256}:${key}`;
        if (launchReservations.has(reservation)) {
          return json(response, 409, { error: 'This campaign already has an active controller.' });
        }
        launchReservations.add(reservation);
        const now = new Date().toISOString();
        const operation = { schemaVersion: 1, id: randomUUID(), type: 'campaign.resume',
          status: 'running', createdAt: now, updatedAt: now, actor: 'local-operator',
          campaignId: campaign.id, campaignSha256: campaign.sha256, outputName: key };
        feed.append(operation);
        const output = join(resultsRoot, 'campaigns', key);
        try {
          const child = launch({ command: 'resume', ...(savedJob ? { jobId: savedJob } : {}),
            plan: { ...plan, path: join(plansRoot, plan.file) }, output,
            operationId: operation.id, resultsRoot, feed, env: process.env });
          if (typeof child?.once === 'function') {
            child.once('error', () => launchReservations.delete(reservation));
            child.once('exit', () => launchReservations.delete(reservation));
          } else {
            launchReservations.delete(reservation);
          }
          feed.append({ ...operation, pid: child?.pid ?? null });
        } catch (error) {
          launchReservations.delete(reservation);
          feed.append({ schemaVersion: 1, id: operation.id, status: 'failed',
            updatedAt: new Date().toISOString(), error: errorMessage(error) });
          throw error;
        }
        return json(response, 202, operation);
      }
      const artifactRoute = url.pathname.match(/^\/api\/campaigns\/([^/]+)\/artifacts\/([^/]+)$/);
      if (request.method === 'GET' && artifactRoute) {
        let artifact;
        try {
          artifact = resolveCampaignArtifact(resultsRoot, decodeURIComponent(artifactRoute[1] ?? ''),
            decodeURIComponent(artifactRoute[2] ?? ''));
        } catch {
          return json(response, 404, { error: 'Campaign artifact not found.' });
        }
        const body = readCampaignArtifactBody(artifact);
        const download = url.searchParams.get('download') === '1';
        const type = artifact.kind === 'visual' ? artifact.contentType
          : artifact.kind === 'report' && !download ? 'text/html; charset=utf-8'
            : 'text/plain; charset=utf-8';
        if (artifact.kind === 'report' && !download) {
          response.setHeader('content-security-policy', "sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:");
        }
        response.writeHead(200, { 'content-type': type, 'content-length': body.length,
          'cache-control': 'no-store', 'content-disposition': `${download ? 'attachment' : 'inline'}; filename*=UTF-8''${encodeURIComponent(basename(artifact.path))}` });
        response.end(body);
        return;
      }
      const campaignRoute = url.pathname.match(/^\/api\/campaigns\/([^/]+)(?:\/(.*))?$/);
      if (request.method === 'GET' && campaignRoute) {
        const key = decodeURIComponent(campaignRoute[1] ?? '');
        const rest = campaignRoute[2] ?? '';
        if (!SAFE_RESULT_NAME.test(key)) {
          return json(response, 400, { error: 'The campaign name is invalid.' });
        }
        if (!rest && /^job-[a-f0-9]{64}$/.test(key)
          && !existsSync(join(campaignsRoot, key, 'state.json'))
          && existsSync(join(resultsRoot, 'jobs', key.slice(4), 'job.json'))) {
          const pendingJob = readExecutionJob(resultsRoot, key.slice(4));
          const operation = feed.list().find(op => op.outputName === key);
          return json(response, 200, { pendingJob, dispatchError: operation?.status === 'failed' ? operation.error ?? 'Worker exited before campaign startup.' : null });
        }
        if (!existsSync(contained(campaignsRoot, key, 'campaign'))) {
          return json(response, 404, { error: 'Not found' });
        }
        const attemptRoute = rest.match(/^attempts\/([^/]+)\/(checks|package|log|transcript)$/);
        const attemptId = attemptRoute ? decodeURIComponent(attemptRoute[1] ?? '') : '';
        if (attemptRoute && !SAFE_RESULT_NAME.test(attemptId)) {
          return json(response, 400, { error: 'The attempt name is invalid.' });
        }
        const from = url.searchParams.get('from') ?? '0';
        if (attemptRoute?.[2] === 'log' && (!/^\d+$/.test(from) || !Number.isSafeInteger(Number(from)))) {
          return json(response, 400, { error: 'The log offset must be a whole number of bytes.' });
        }
        try {
          if (!rest) return json(response, 200, await reader.read('campaignLiveSheet', resultsRoot, key));
          if (rest === 'live') return json(response, 200, await reader.read('campaignLiveUpdate', resultsRoot, key));
          if (rest === 'progression') {
            const progression = await reader.read('campaignProgression', resultsRoot, key);
            return progression
              ? json(response, 200, progression)
              : json(response, 404, { error: 'Progression is recorded for dependency campaigns only.' });
          }
          if (attemptRoute?.[2] === 'transcript') {
            const before = url.searchParams.get('before');
            if (before !== null && (!/^\d+$/.test(before) || !Number.isSafeInteger(Number(before)))) {
              return json(response, 400, { error: 'Invalid transcript offset' });
            }
            return json(response, 200, await reader.read('attemptTranscript', resultsRoot, key, attemptId,
              url.searchParams.get('session') ?? '', before === null ? undefined : Number(before)));
          }
          if (attemptRoute?.[2] === 'checks') {
            return json(response, 200, await reader.read('attemptChecks', resultsRoot, key, attemptId));
          }
          if (attemptRoute?.[2] === 'package') {
            return json(response, 200, await reader.read('attemptPackage', resultsRoot, key, attemptId));
          }
          if (attemptRoute) {
            const slice = await reader.read('attemptLogSlice', resultsRoot, key, attemptId, Number(from));
            const text = Buffer.from(slice.text);
            response.writeHead(200, { 'content-type': 'text/plain; charset=utf-8',
              'content-length': text.length, 'cache-control': 'no-store',
              'x-stack-bench-log-offset': String(slice.offset) });
            response.end(text);
            return;
          }
        } catch (error) {
          if (error instanceof Error && error.message === 'campaign attempt does not exist') {
            return json(response, 404, { error: 'Not found' });
          }
          return json(response, 422, { error: `Cannot read campaign evidence: ${errorMessage(error)}` });
        }
        return json(response, 404, { error: 'Not found' });
      }
      return json(response, 404, { error: 'Not found' });
    } catch (error) {
      const clientError = error instanceof RequestBodyError || error instanceof URIError;
      return json(response, clientError ? 400 : 500, { error: errorMessage(error) });
    }
  });
  // An open event stream is not an idle connection: the watchers stop and the
  // streams end as the server closes, not once it has.
  const closeServer = server.close.bind(server);
  server.close = ((callback?: (error?: Error) => void) => {
    reader.close();
    stopEvents();
    for (const listener of listeners) listener.end();
    listeners.clear();
    return closeServer(callback);
  }) as typeof server.close;
  return { server, token, allowLaunch };
}

async function main() {
  const args = parseDashboardArgs(process.argv);
  const { server, allowLaunch } = createDashboardServer(args);
  await new Promise<void>((resolveListen, reject) => {
    server.once('error', reject);
    server.listen(args.port, args.host, resolveListen);
  });
  console.log(`StackBench dashboard: http://${args.host}:${args.port} (${allowLaunch ? 'controller' : 'read-only'})`);
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) {
  main().catch(error => { console.error(`stack-bench-dashboard: ${errorMessage(error)}`); process.exitCode = 2; });
}
