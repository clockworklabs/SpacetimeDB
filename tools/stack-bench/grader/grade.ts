#!/usr/bin/env node
/// <reference lib="dom" />
// Score declared criteria from one observed run in isolated actor contexts.
//
import { chromium } from 'playwright';
import { attemptBrowserLaunchOptions } from '../container/browser-pipe.js';
import type { Browser, BrowserContext, Page, Request, Response } from 'playwright';
import { sanitiseConsoleError } from '../src/evidence/diagnostic-sanitizer.js';
import { inspectSavedDiagnostic } from '../src/runtime/saved-diagnostic.js';
import { randomUUID } from 'node:crypto';
import { readFileSync, mkdirSync } from 'node:fs';
import { basename, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs as parseNodeArgs } from 'node:util';
import { harnessBrowserFailure, harnessProcessFailure,
  runBrowserInfrastructureOperation } from '../src/evidence/harness-errors.js';
import { compileScenarioDefinition } from '../src/composition/definition-compiler.js';
import { materializeScenarioCredentials } from '../src/composition/credential-aliases.js';
import { loadTrack } from '../src/composition/tracks.js';
import { isFinding } from '../src/actions/action-findings.js';
import type { Finding } from '../src/actions/action-findings.js';
import { recipeArtifactIdentities, writeArtifact } from '../src/evidence/artifacts.js';
import { resolveCalibrationForRelease } from '../src/composition/calibration-compiler.js';
import { resolveGradeRecipeArtifactBinding } from '../src/composition/recipe-release.js';
import { resolveBoundRecipeTaskRequest, selectScenarioChecks } from '../src/composition/recipe-selection.js';
import { ACTION_REGISTRY } from '../src/actions/action-catalog.js';
import { ActionApplicationFailure, ActionInconclusive, executeAction } from '../src/actions/action-contract.js';
import { fail, inconclusive } from '../src/actions/actor-action-runtime.js';
import { runApplicationNavigation } from '../src/actions/browser-navigation.js';
import { createCheckEvidence, evidenceIsMeasured, evidencePassed } from '../src/evidence/check-evidence.js';
import { evidenceNowMs } from '../src/evidence/evidence-timing.js';
import { renderEvidenceConsoleLine } from '../src/evidence/evidence-presentation.js';
import { measureGradePackRuntime } from '../src/composition/pack-runtime.js';
import { STACK_ADAPTER_REGISTRY } from '../src/stacks/stack-adapters.js';
import { stackDatabaseRuntime } from '../src/stacks/process-crash.js';
import { stableElementSelector } from '../src/actions/element-selector.js';
import {
  createNamedActionsCapability,
} from '../src/actions/actor-transport-action-executors.js';
import type { ConcurrentCallResult }
  from '../src/actions/actor-transport-action-executors.js';
import {
  createDatabaseWriteCapability,
  createDatabaseReadCapability,
  createLifecycleCapability,
} from '../src/actions/runtime-action-executors.js';
import type { LeasedDatabase } from '../src/stacks/backend-reset-guard.js';
import { createMongoDbOrderDataReader } from '../src/stacks/backends/mongodb-operations.js';
import { createConvexOrderDataReader } from '../src/stacks/backends/convex-operations.js';
import { controlAppServer, controlBackendRuntime, parseRuntimeControlSpec, prepareRuntimeCrash }
  from '../src/runtime/backend-control.js';
import type { RuntimeControlSpec } from '../src/runtime/backend-control.js';
import { leaseFromEnv } from '../src/runtime/backend-lease.js';
import type { LeasedSpacetimeTarget } from '../src/runtime/spacetime-target.js';

import { STACK_BENCH_ROOT as ROOT } from '../src/package-root.js';
import { captureResponses, ReceivedTransport, requestDiagnostic, urlDiagnostic } from './transport-frames.js';
import { installResponseLoss } from './response-loss.js';
import { installAuthWebSocketCapture, type PlatformRequest, type PassiveSocketFrame } from '../src/actions/auth-request-patch.js';
import type { PlatformAuthPatch } from '../src/actions/auth-request-patch.js';
import type { DeliveryMark } from '../src/actions/private-delivery.js';
import { applicationWrites } from '../src/actions/named-action-runtime.js';
import { installSpacetimeWriteCapture } from '../src/stacks/backends/spacetime-browser-session.js';
import { startNetworkInterruption, type NetworkInterruption } from '../src/actions/network-interruption.js';
import { recordConvexSession, recordConvexMutationResult } from '../src/stacks/backends/convex-browser-session.js';
import type { ActionEvidence } from '../src/actions/action-contract.js';
import type { CheckEvidence, CheckEvidenceAttachment, CheckEvidencePhase,
  CheckEvidenceStatus } from '../src/evidence/check-evidence.js';
import type { CompletedGradeFeatureResult, CompletedGradeReport, GradeCleanupFailure }
  from '../src/evidence/grade-report.js';
import type { CompiledFeature, CompiledScenarioDefinition,
  CompiledStep } from '../src/composition/definition-compiler.js';
import type { RecipeCheck, RecipeGradeRelease, RecipeRelease } from '../src/composition/recipe-release.js';
import type { TrackAction } from '../src/composition/tracks.js';
import { errorMessage } from '../src/values.js';

type JsonRecord = Record<string, unknown>;
type ActorWrite = {
  accepted?: boolean;
  confirmed?: boolean;
  url: string;
  method: string;
  headers: Record<string, string>;
  body: JsonRecord | null;
};
type ActorWebSocketWrite = { event: unknown; body: JsonRecord };
type ActorContextEntry = { context: BrowserContext; name: string; page: Page | null; traceStarted?: boolean };
type CleanupBrowserContext = {
  tracing: { stop(options: { path: string }): Promise<void> };
  close(): Promise<void>;
};
type CleanupVideo = { saveAs(path: string): Promise<void>; delete(): Promise<void> };
type CleanupPage = { video(): CleanupVideo | null };
type CleanupActorContextEntry = {
  traceStarted?: boolean;
  context: CleanupBrowserContext;
  name: string;
  page: CleanupPage | null;
};
type FeatureResult = Omit<CompletedGradeFeatureResult, 'setupEvidence'> & {
  setupEvidence?: CheckEvidence;
};
type GradeArgs = {
  url?: string;
  level: number;
  headed: boolean;
  selectedCheckKeys: string[];
  out?: string;
  label?: string;
  feature?: number;
  spec?: string;
  restartSpec?: RuntimeControlSpec;
  backend?: string;
  track?: string;
  recipe?: string;
  recipeTask?: Parameters<typeof resolveBoundRecipeTaskRequest>[1];
  expectedRecipeSha256?: string;
  credentialAliases?: unknown;
  selectionSha256?: string;
  parentAttemptId?: string;
  dbName?: string;
  app?: string;
  media?: string;
  failureMedia?: string;
  trace?: boolean;
  nullControl: boolean;
  diagnostic?: boolean;
  savedDiagnostic?: ReturnType<typeof inspectSavedDiagnostic>;
  browserWsEndpoint?: string;
  timeLimitMs?: number;
};
type GradeRunContext = {
  contractIds?: readonly string[];
  savedReader?: { path: string; sha256: string };
  checkoutActivity?: { unsettled: boolean };
  checkoutSnapshots?: ReturnType<typeof createDatabaseReadCapability>['checkoutSnapshots'];
  mongoOrderReader?: ReturnType<typeof createMongoDbOrderDataReader>;
  convexOrderReader?: ReturnType<typeof createConvexOrderDataReader>;
  authRequestPatch?: PlatformAuthPatch | null;
  authReadEndpoints?: readonly string[];
  passiveSocketFrame?: PassiveSocketFrame;
  platformRequest?: PlatformRequest;
  applicationWriteEndpoints?: readonly string[];
  actionCancellation?: { reason: string | null };
  timeLimit?: { limitMs: number; deadlineAtMs: number };
  runId: string;
  restartSpec?: RuntimeControlSpec;
  url: string;
  backend?: string;
  actions: TrackAction[];
  spacetime: LeasedSpacetimeTarget | null;
  dbName?: string;
  databaseLease?: LeasedDatabase | null;
  appDir?: string;
  scope?: string;
  extraContexts?: ActorContextEntry[];
  interruptions?: NetworkInterruption[];
  privacyActors?: ReadonlySet<string>;
  recorded?: Record<string, unknown>;
  unverified?: string[];
  verified?: string[];
  actionEvidence?: Array<{ actor: string | null; evidence: ActionEvidence }>;
  serverCheck?: string | null;
  lastCalls?: ConcurrentCallResult | null;
  defaultWithin?: number;
  nullControl: boolean;
  // True while a scenario step has stopped the application server and no
  // later step or restore has started it again.
  applicationStopped?: boolean;
  backendRestartedAt?: number;
};
type ActionFailure = Error & { actionEvidence?: ActionEvidence; actionActor?: string | null };
const APPLICATION_RESTORE_SETTLE_MS = 8000;
const APPLICATION_RESTORE_TIMEOUT_MS = 60_000;
// A check still running at the grading time limit has not passed. Recording it keeps
// the rest of the level measured instead of losing the grader process.
function enforceTimeLimit(ctx: GradeRunContext): void {
  if (ctx.timeLimit && Date.now() >= ctx.timeLimit.deadlineAtMs) {
    fail('grading-time-limit', { limitMs: ctx.timeLimit.limitMs });
  }
}
class ApplicationNotRestored extends Error {
  constructor(reason: string) {
    super(`the application server stopped by the harness was not restored: ${reason}`);
  }
}
type CheckFailure = {
  status: CheckEvidenceStatus;
  code: string;
  actor: string | null;
  summary: string | null;
  finding: Finding | null;
  observation: unknown;
  expected: unknown;
  retryable: boolean;
};

function actionFailure(error: unknown): ActionFailure | null {
  return error instanceof Error ? error as ActionFailure : null;
}
// The sentence the coding agent was given for this behaviour travels with the
// grade, so a repair report can repeat it instead of describing the check.
const authored = (criterion: { statedBy?: string }): { statedBy?: string } =>
  criterion.statedBy ? { statedBy: criterion.statedBy } : {};
const DEFAULT_WITHIN = 5000;
const SETUP_WITHIN = 20000;
// Keep the cause when Playwright prefixes it with locator retry details.
function keepReason(detail: unknown, limit = 600): string {
  const s = String(detail ?? '');
  if (s.length <= limit) return s;
  const [head, ...rest] = s.split('\n');
  const reasons = rest
    .map(l => l.trim())
    .filter(l => /^-\s/.test(l))
    .map(l => l.replace(/^-\s*/, ''))
    .filter(l => !/^(waiting for|retrying|attempting|scrolling|done scrolling|locator resolved to|\d+ ×)/i.test(l));
  const kept = [...new Set(reasons)].slice(0, 4);
  const out = kept.length ? `${head}\n  - ${kept.join('\n  - ')}` : s.slice(0, limit);
  return out.length > limit ? out.slice(0, limit) : out;
}

export function parseGradeArgs(argv: readonly string[]): GradeArgs {
  const { values } = parseNodeArgs({ args: [...argv.slice(2)], options: {
    url: { type: 'string' }, level: { type: 'string' }, out: { type: 'string' },
    label: { type: 'string' }, feature: { type: 'string' }, spec: { type: 'string' },
    'restart-spec': { type: 'string' }, backend: { type: 'string' }, track: { type: 'string' },
    recipe: { type: 'string' }, 'expected-recipe-sha256': { type: 'string' },
    'recipe-task-json': { type: 'string' },
    'selected-check': { type: 'string', multiple: true },
    'credential-aliases-json': { type: 'string' }, 'selection-sha256': { type: 'string' },
    'parent-attempt-id': { type: 'string' }, 'db-name': { type: 'string' },
    app: { type: 'string' }, media: { type: 'string' }, 'failure-media': { type: 'string' },
    trace: { type: 'boolean' }, headed: { type: 'boolean' },
    'null-control': { type: 'boolean' },
    diagnostic: { type: 'boolean' },
    'saved-diagnostic': { type: 'string' },
    'browser-ws-endpoint': { type: 'string' },
    'time-limit-ms': { type: 'string' },
  } });
  const args: GradeArgs = { url: values.url, level: values.level === undefined ? 1 : Number(values.level),
    out: values.out, label: values.label,
    feature: values.feature === undefined ? undefined : Number(values.feature), spec: values.spec,
    restartSpec: values['restart-spec'] === undefined ? undefined
      : parseRuntimeControlSpec(JSON.parse(values['restart-spec'])),
    backend: values.backend, track: values.track, recipe: values.recipe,
    recipeTask: values['recipe-task-json'] === undefined ? undefined : JSON.parse(values['recipe-task-json']),
    expectedRecipeSha256: values['expected-recipe-sha256'],
    selectedCheckKeys: values['selected-check'] ?? [],
    credentialAliases: values['credential-aliases-json'] === undefined
      ? undefined : JSON.parse(values['credential-aliases-json']),
    selectionSha256: values['selection-sha256'], parentAttemptId: values['parent-attempt-id'],
    dbName: values['db-name'], app: values.app, media: values.media,
    failureMedia: values['failure-media'], trace: values.trace, headed: values.headed ?? false,
    nullControl: values['null-control'] ?? false,
    diagnostic: values.diagnostic ?? false,
    browserWsEndpoint: values['browser-ws-endpoint'],
    timeLimitMs: values['time-limit-ms'] === undefined ? undefined : Number(values['time-limit-ms']) };
  if (args.timeLimitMs !== undefined && !(Number.isSafeInteger(args.timeLimitMs) && args.timeLimitMs > 0)) {
    throw new Error('--time-limit-ms must be a positive integer');
  }
  if (!args.url || !args.spec) {
    throw new Error('Usage: node dist/grader/grade.js --url <app-url> --spec <scenario.json> '
      + '--level <N> [--out <file>] [--label <s>] [--feature <N>]');
  }
  if (args.diagnostic && (args.recipe || args.recipeTask !== undefined || args.expectedRecipeSha256 || args.selectedCheckKeys.length)) {
    throw new Error('diagnostic grades cannot select a scored recipe or check catalog');
  }
  if (values['saved-diagnostic']) {
    if (!args.diagnostic) throw new Error('saved readers require zero-point diagnostics');
    args.savedDiagnostic = inspectSavedDiagnostic(JSON.parse(values['saved-diagnostic']), process.cwd());
    if (args.backend !== args.savedDiagnostic.backend) throw new Error('saved diagnostic backend mismatch');
  }
  let url: URL;
  try { url = new URL(args.url); }
  catch { throw new Error('--url must be a valid HTTP or HTTPS URL'); }
  if (url.protocol !== 'http:' && url.protocol !== 'https:') {
    throw new Error('--url must use HTTP or HTTPS');
  }
  if (!Number.isInteger(args.level) || args.level < 1) {
    throw new Error('--level must be a positive integer');
  }
  if (args.feature !== undefined && (!Number.isInteger(args.feature) || args.feature < 1)) {
    throw new Error('--feature must be a positive integer');
  }
  if (args.selectionSha256 && !/^[a-f0-9]{64}$/.test(args.selectionSha256)) {
    throw new Error('--selection-sha256 must be 64 lowercase hexadecimal characters');
  }
  if (args.browserWsEndpoint) {
    let endpoint: URL;
    try { endpoint = new URL(args.browserWsEndpoint); }
    catch { throw new Error('--browser-ws-endpoint must be a valid WebSocket URL'); }
    if (!['ws:', 'wss:'].includes(endpoint.protocol)) {
      throw new Error('--browser-ws-endpoint must use ws or wss');
    }
  }
  return args;
}

const tid = stableElementSelector;
const uniq = () => randomUUID().slice(0, 16);
const MAX_CONSOLE_ERRORS = 200;

// Isolated browser actor

// Which requests count as writes worth capturing for replay and forgery. The
// default covers common routes; a scenario spec can widen it for an application
// whose endpoints are named differently (`writeUrlPattern`).
const DEFAULT_WRITE_URL = '\\/api\\/|\\/rooms|\\/messages';
let WRITE_URL_RE = new RegExp(DEFAULT_WRITE_URL);


export class Actor {
  readonly name: string;
  readonly context: BrowserContext;
  page!: Page;
  readonly consoleErrors: string[];
  private readonly transport = new ReceivedTransport();
  private readonly completedTransport = new ReceivedTransport();
  private readonly httpReceipts = new Map<string, { url: string; method: string; status: number; contentType: string }>();
  private serviceWorkerSeen = false;
  private pendingHttp = 0;
  private readonly pendingRequests = new Map<Promise<boolean>, { request: Request; startedAt: number }>();
  readonly ready: Promise<void>;
  get received(): readonly string[] { return this.networkInterruption?.observesHttp
    ? this.completedTransport.chunks : this.transport.chunks; }
  get pendingReceived(): number { return this.transport.pending + this.pendingHttp + this.unobservedRequests().length; }
  get deliveries(): readonly { atMs: number; payload: string | Buffer }[] { return this.transport.deliveries; }
  get deliveriesDropped(): boolean { return this.transport.deliveriesDropped; }
  readonly deliveryMarks = new Map<string, DeliveryMark>();
  lastWrite: ActorWrite | null = null;
  lastWrites: Record<string, ActorWrite> = {};
  writes: ActorWrite[] = [];
  lastWsWrite: ActorWebSocketWrite | null = null;
  annotate = false;
  responseLoss?: Awaited<ReturnType<typeof installResponseLoss>>;
  networkInterruption?: NetworkInterruption;

  constructor(name: string, page: Page, context: BrowserContext, readonly patchAuthentication = false,
    readonly replaySpacetime = false, readonly spacetimeBackend = false,
    // A stack's platform endpoints that receive the application's writes, whatever they are named.
    readonly writeEndpoints: readonly string[] = [], readonly freshResponses = false,
    networkInterruption?: NetworkInterruption, readonly passiveSocketFrame?: PassiveSocketFrame,
    readonly platformRequest?: PlatformRequest) {
    this.name = name;
    this.context = context;
    this.consoleErrors = [];
    this.networkInterruption = networkInterruption;
    this.serviceWorkerSeen = context.serviceWorkers().length > 0;
    context.on('serviceworker', () => { this.serviceWorkerSeen = true; });
    // Test privacy against delivered payloads, not rendered content.
    this.ready = this.attach(page);
  }
  async attach(page: Page): Promise<void> {
    this.page = page;
    if (this.patchAuthentication) await installAuthWebSocketCapture(page, this.passiveSocketFrame, this.platformRequest);
    if (this.replaySpacetime || this.patchAuthentication && this.spacetimeBackend) await installSpacetimeWriteCapture(page);
    // Capture writes so checks can replay them with changed fields or actors.
    this.lastWrite = null;
    this.lastWrites = {};
    this.writes = [];
    this.lastWsWrite = null;
    page.on('dialog', dialog => {
      // Each step performs the action it names, so a confirmation or leave-page warning is accepted.
      void dialog.accept().catch(error => {
        if (page.isClosed()) return;
        this.consoleErrors.push(`dialog handling failed: ${errorMessage(error)}`);
        if (this.consoleErrors.length > MAX_CONSOLE_ERRORS) this.consoleErrors.shift();
      });
    });
    // Capture wire data separately from what the application renders.
    page.on('websocket', ws => {
      ws.on('framesent', f => {
        recordConvexSession(page, ws.url(), f.payload, ws);
        const p = typeof f.payload === 'string' ? f.payload : '';
        const m = p.match(/^\d+(\[.*\])$/s);
        if (!m) return;
        try {
          const [event, arg] = JSON.parse(m[1] as string) as unknown[];
          if (arg && typeof arg === 'object' && !Array.isArray(arg)) {
            this.lastWsWrite = { event, body: arg as JsonRecord };
          }
        } catch { /* not a socket.io event frame */ }
      });
      // Binary frames are decoded as UTF-8 too, after any SpacetimeDB frame
      // compression: a binary wire format still carries message text as
      // inline UTF-8 bytes, so a substring search finds it without the
      // harness knowing the encoding.
      ws.on('framereceived', f => {
        recordConvexMutationResult(page, ws, f.payload);
        this.record(f.payload);
      });
    });
    page.on('request', req => {
      const isWrite = req.method() !== 'GET' && req.method() !== 'OPTIONS';
      // Native EventSource messages have their own continuous capture. Other
      // privacy reads must finish before reload, even before headers arrive.
      if (!isWrite && (!this.freshResponses || req.resourceType() === 'eventsource')) return;
      const completed = req.response().then(async response =>
        response !== null && await response.finished() === null && response.ok()).catch(() => false);
      if (this.freshResponses) {
        this.pendingRequests.set(completed, { request: req, startedAt: Date.now() });
        void completed.finally(() => this.pendingRequests.delete(completed));
      }
      if (!isWrite) return;
      const url = req.url();
      if (!WRITE_URL_RE.test(url) && !this.writeEndpoints.some(endpoint => url.startsWith(endpoint))) return;
      let body: JsonRecord | null = null;
      try {
        const candidate: unknown = JSON.parse(req.postData() ?? '');
        if (candidate && typeof candidate === 'object' && !Array.isArray(candidate)) {
          body = candidate as JsonRecord;
        }
      } catch { /* bodyless, e.g. a DELETE */ }
      // Forging needs a body to tamper with; replaying does not — a privileged
      // action is often a bare DELETE whose meaning is entirely in the URL.
      const write: ActorWrite = { url, method: req.method(), headers: req.headers(), body };
      // Only a fully received successful response can supply bulk setup replay.
      void completed.then(confirmed => { write.confirmed = confirmed; });
      // A success status shows the server accepted the request. A response whose body the
      // page does not read finishes late, and never once the page has been replaced.
      void req.response().then(response => { write.accepted = response?.ok() === true; }).catch(() => {});
      this.writes.push(write);
      if (this.writes.length > 200) this.writes.shift();
      if (body && typeof body === 'object') {
        this.lastWrite = write;
        this.lastWrites[req.method()] = write;
      }
    });
    page.on('console', m => {
      if (m.type() !== 'error') return;
      const text = m.text();
      // Expected 4xx responses are not application console failures.
      if (/Failed to load resource.*status of 4\d\d/.test(text)) return;
      this.consoleErrors.push(text.slice(0, 200));
      if (this.consoleErrors.length > MAX_CONSOLE_ERRORS) this.consoleErrors.shift();
    });
    page.on('pageerror', e => {
      this.consoleErrors.push(`pageerror: ${e.message.slice(0, 200)}`);
      if (this.consoleErrors.length > MAX_CONSOLE_ERRORS) this.consoleErrors.shift();
    });
    await captureResponses(page, this.transport, this.freshResponses, this.networkInterruption?.observesHttp
      ? { covered: response => this.coveredHttpResponse(response), completed: this.completedTransport } : undefined);
  }
  record(payload: string | Buffer): void {
    this.transport.record(payload);
    if (this.networkInterruption?.observesHttp) this.completedTransport.record(payload);
  }
  private unobservedRequests() {
    return [...this.pendingRequests.values()].filter(({ request }) =>
      !this.networkInterruption?.observesHttp || this.serviceWorkerSeen || this.patchAuthentication
        || this.responseLoss || !request.url().startsWith('http:'));
  }
  private async coveredHttpResponse(response: Response): Promise<boolean> {
    if (!response.url().startsWith('http:') || response.fromServiceWorker()) return false;
    const id = response.headers()['x-stack-bench-capture'];
    if (!id || this.httpReceipts.has(id)) return false;
    const address = await response.serverAddr();
    const proxy = new URL(this.networkInterruption!.proxy.server);
    // Synthetic/cache responses cannot borrow an old proxy receipt. The exact
    // request record is checked again at the snapshot boundary.
    if (!address || address.port !== Number(proxy.port)
      || !['127.0.0.1', '::ffff:127.0.0.1'].includes(address.ipAddress)) return false;
    this.httpReceipts.set(id, { url: response.url(), method: response.request().method(),
      status: response.status(), contentType: response.headers()['content-type'] ?? '' });
    return true;
  }
  async syncReceived(): Promise<void> {
    if (!this.networkInterruption?.observesHttp) return;
    try {
      const take = async () => {
        const snapshot = await this.networkInterruption!.httpSnapshot();
        return { snapshot, records: new Map(snapshot.records.map(record => [record.id, record])) };
      };
      // The proxy records a response before the browser sees it, so a receipt missing from a
      // snapshot arrived while that snapshot was in flight. A later snapshot holds it.
      let { snapshot, records } = await take();
      for (let again = 0; again < 3 && [...this.httpReceipts.keys()].some(id => !records.has(id)); again++) {
        ({ snapshot, records } = await take());
      }
      this.pendingHttp = snapshot.pending;
      for (const record of snapshot.records) this.transport.record(record.body, true);
      const unmatched = [...this.httpReceipts].find(([id, expected]) => {
        const actual = records.get(id);
        return !actual || actual.url !== expected.url || actual.method !== expected.method
          || actual.status !== expected.status || actual.contentType !== expected.contentType;
      });
      const reason = snapshot.incomplete ? 'snapshot-incomplete'
        : records.size !== snapshot.records.length ? 'duplicate-records'
          : unmatched ? records.has(unmatched[0]) ? 'receipt-mismatch' : 'receipt-missing' : null;
      if (reason) this.captureIncomplete(reason, unmatched?.[1]);
    } catch {
      this.captureIncomplete('snapshot-failed');
    }
  }
  // Every incomplete capture says why; absence verdicts depend on it.
  private captureIncompleteReports = 0;
  private captureIncomplete(reason: string, receipt?: { url: string; method: string; status: number }): void {
    this.transport.markIncomplete('bodyReadFailures');
    if (this.captureIncompleteReports++ >= 8) return;
    try { process.stderr.write(`transport proxy capture incomplete ${JSON.stringify({ reason,
      ...(receipt ? { ...urlDiagnostic(receipt.url), method: receipt.method, status: receipt.status } : {}),
    })}\n`); } catch { /* Diagnostics must not change the verdict. */ }
  }
  private reportPendingRequests(phase: 'navigation' | 'absence'): void {
    for (const { request, startedAt } of [...this.pendingRequests.values()].slice(0, 8)) {
      try { process.stderr.write(`transport request pending ${JSON.stringify({
        ...requestDiagnostic(request), phase, elapsedMs: Date.now() - startedAt,
      })}\n`); } catch { /* Diagnostics must not change the verdict. */ }
    }
  }
  async prepareNavigation(within: number, signal: AbortSignal): Promise<void> {
    if (!this.freshResponses) return;
    // An ordinary reload must not abort the response this privacy observer is recording.
    // Fault actions navigate directly and deliberately do not use this wait.
    const deadline = Date.now() + within;
    await this.syncReceived();
    while (this.pendingReceived) {
      if (Date.now() >= deadline) {
        // Preserve a captured disclosure; incomplete capture only prevents proving absence.
        this.reportPendingRequests('navigation');
        this.transport.markIncomplete('navigationInterrupted');
        return;
      }
      await abortableSleep(Math.min(25, deadline - Date.now()), signal);
      await this.syncReceived();
    }
  }
  // `settled`: every request of the observation window had finished; one that began later is outside it.
  wasSent(needle: string, requireComplete = true, settled = false): boolean {
    const found = this.transport.contains(needle, requireComplete, settled);
    if (!found && requireComplete && !settled && (this.pendingHttp || this.unobservedRequests().length)) {
      this.reportPendingRequests('absence');
      inconclusive('transport-incomplete', {});
    }
    return found;
  }
  loc(testid: string, { contains, scope, editable }:
    { contains?: string; scope?: { testid: string; contains?: string }; editable?: boolean } = {}) {
    // `scope` narrows the search to inside a specific container (e.g. the badge
    // of one card), so a stale element elsewhere can't satisfy it.
    const root = scope
      ? this.page.locator(tid(scope.testid), { hasText: scope.contains }).filter({ visible: true }).first()
      : this.page;
    const selector = editable ? `:is(${tid(testid)}):is(input, textarea, select, [contenteditable]:not([contenteditable="false"]))`
      : tid(testid);
    // An error line kept on the page while empty reports nothing.
    const text = contains || (testid.endsWith('-error') ? /\S/ : undefined);
    return (text
      ? root.locator(selector, { hasText: text })
      : root.locator(selector)).filter({ visible: true }).first();
  }
}

// Expand scenario aliases to the run-scoped values used by the app.
const expand = (s: unknown, ctx: GradeRunContext): unknown =>
  typeof s === 'string'
    // Keep generated usernames alphanumeric so ordinary validators accept them.
    ? s.replace(/\{user:([^}]+)\}/g, (_, n) => `${n}${ctx.scope}`)
    : s;


// Put test context in recordings without exposing it to scoped app selectors.

const OVERLAY_ID = '__stackbench_overlay';

async function annotate(actor: Actor | undefined, { feature, criterion, step, status }:
  { feature?: string; criterion?: string; step?: string; status?: 'fail' | 'pass' } = {}): Promise<void> {
  if (!actor?.annotate) return;
  await actor.page.evaluate(({ id, feature, criterion, step, status, who }) => {
    let el = document.getElementById(id);
    if (!el) {
      el = document.createElement('div');
      el.id = id;
      el.style.cssText = [
        'position:fixed', 'inset:0 0 auto 0', 'z-index:2147483647',
        'font:12px/1.5 ui-monospace,SFMono-Regular,Menlo,monospace',
        'padding:6px 10px', 'pointer-events:none', 'white-space:pre',
        'background:rgba(12,12,16,.92)', 'color:#e8e8ef',
        'border-bottom:2px solid #4c8dff',
      ].join(';');
      document.documentElement.appendChild(el);
    }
    const colour = status === 'fail' ? '#ff5c5c' : status === 'pass' ? '#3ddc84' : '#4c8dff';
    el.style.borderBottomColor = colour;
    el.textContent = [
      `${who}   ${feature ?? ''}`,
      criterion ? `  ${status === 'fail' ? 'FAILED' : 'checking'}: ${criterion}` : '',
      step ? `  > ${step}` : '',
    ].filter(Boolean).join(String.fromCharCode(10));
  }, { id: OVERLAY_ID, feature, criterion, step, status, who: actor.name }).catch(() => {});
}

// Step execution

function abortableSleep(ms: number, signal: AbortSignal | null = null): Promise<void> {
  if (signal?.aborted) return Promise.reject(signal.reason ?? new Error('action cancelled'));
  return new Promise((resolve, reject) => {
    const timer = setTimeout(done, ms);
    function done() {
      signal?.removeEventListener('abort', cancelled);
      resolve();
    }
    function cancelled() {
      clearTimeout(timer);
      signal?.removeEventListener('abort', cancelled);
      reject(signal?.reason ?? new Error('action cancelled'));
    }
    signal?.addEventListener('abort', cancelled, { once: true });
  });
}

// One accessor per run: per-run action state (such as proven routes) is keyed by it.
const actorAccessors = new WeakMap<Map<string, Actor>, Readonly<{ get(name: string): Actor | undefined }>>();
function actorAccessFor(actors: Map<string, Actor>): Readonly<{ get(name: string): Actor | undefined }> {
  let access = actorAccessors.get(actors);
  if (!access) actorAccessors.set(actors, access = Object.freeze({ get: (name: string) => actors.get(name) }));
  return access;
}

function browserActionCapabilities(actors: Map<string, Actor>, ctx: GradeRunContext): Readonly<Record<string, unknown>> {
  const defaultWithin = ctx.defaultWithin ?? DEFAULT_WITHIN;
  const actorAccess = actorAccessFor(actors);
  const runtimeValues = Object.freeze({
    sequenceScopeFallback: ctx.contractIds?.includes('ecommerce.progression.faceted-search-hooks')
      ? { testid: 'item-name', from: 'item-list', to: 'search-results' } : undefined,
    applicationUrl: ctx.url,
    backendRestartedAt: ctx.backendRestartedAt,
    authRequestPatch: ctx.authRequestPatch ?? null,
    authReadEndpoints: ctx.authReadEndpoints ?? [],
    defaultWithin,
    expand: (value: unknown) => expand(value, ctx),
    hyphenatedScopedUser: (name: string) => `${name}-${ctx.scope}`,
    scopedUser: (name: string) => `${name}${ctx.scope}`,
    recorded: Object.freeze({
      get: (key: string) => ctx.recorded?.[key],
      set: (key: string, value: unknown) => { (ctx.recorded ??= {})[key] = value; },
    }),
    sleep: abortableSleep,
    testId: tid,
    clients: Object.freeze({
      async open(actor: Actor, settleMs: number, signal: AbortSignal) {
        const fresh = await actor.context.newPage();
        if (actor.networkInterruption) await actor.networkInterruption.attach(actor.context, fresh);
        fresh.setDefaultTimeout(defaultWithin);
        await actor.attach(fresh);
        await runApplicationNavigation(() => fresh.goto(ctx.url, { waitUntil: 'domcontentloaded', timeout: 20000 }), fresh);
        await abortableSleep(settleMs, signal);
      },
      async fresh(actor: Actor, sourceName: string, preserveStorage: boolean) {
        const browser = actor.page.context().browser();
        if (!browser) throw new Error('actor browser is unavailable');
        const name = `${sourceName}-fresh`;
        const interruption = ctx.privacyActors?.has(name) ? await startNetworkInterruption(true) : undefined;
        if (interruption) ctx.interruptions?.push(interruption);
        const context = await browser.newContext({
          ...(preserveStorage ? { storageState: await actor.context.storageState({ indexedDB: true }) } : {}),
          ...(interruption ? { proxy: interruption.proxy } : {}),
        });
        // Own cleanup before page creation or navigation can fail.
        const entry: ActorContextEntry = { context, name, page: null };
        ctx.extraContexts?.push(entry);
        const fresh = await context.newPage();
        entry.page = fresh;
        if (interruption) await interruption.attach(context, fresh);
        fresh.setDefaultTimeout(defaultWithin);
        const observer = new Actor(`${actor.name}-fresh`, fresh, context, actor.patchAuthentication, actor.replaySpacetime,
          actor.spacetimeBackend, actor.writeEndpoints, ctx.privacyActors?.has(name), interruption, actor.passiveSocketFrame,
          actor.platformRequest);
        await observer.ready;
        // storageState omits sessionStorage. Seed the first document only;
        // later reloads must retain the application's own storage changes.
        const session = preserveStorage ? await context.newCDPSession(fresh) : null;
        let seed: string | undefined;
        try {
          if (session) {
            await session.send('Page.enable');
            const state = await actor.page.evaluate(() => ({
              origin: location.origin, entries: Object.entries(sessionStorage),
            }));
            const script = await session.send('Page.addScriptToEvaluateOnNewDocument', {
              source: `if (window === window.top && location.origin === ${JSON.stringify(state.origin)}) {
                for (const [key, value] of ${JSON.stringify(state.entries)}) sessionStorage.setItem(key, value);
              }`,
            });
            seed = script.identifier;
          }
          await runApplicationNavigation(() => fresh.goto(ctx.url, { waitUntil: 'domcontentloaded', timeout: 20000 }), fresh);
        } finally {
          if (session) {
            try { if (seed) await session.send('Page.removeScriptToEvaluateOnNewDocument', { identifier: seed }); }
            finally { await session.detach(); }
          }
        }
        observer.annotate = actor.annotate;
        actors.set(name, observer);
        return name;
      },
    }),
  });
  const transportObservation = Object.freeze({
    defaultWithin,
    expand: (value: unknown) => expand(value, ctx),
    sleep: abortableSleep,
    verification: Object.freeze({
      structural(message: string) {
        ctx.verified?.push(message);
        ctx.serverCheck = ctx.serverCheck ?? 'structural';
      },
      unverified(message: string) {
        (ctx.unverified ??= []).push(message);
        ctx.serverCheck = 'unverified';
      },
      verified(message: string) {
        ctx.verified?.push(message);
        ctx.serverCheck = 'verified';
      },
    }),
  });
  const namedActions = createNamedActionsCapability({
    actions: ctx.actions,
    backend: ctx.backend!,
    url: ctx.url,
    spacetime: ctx.spacetime,
    lastCalls: Object.freeze({
      get: () => ctx.lastCalls ?? null,
      set: value => { ctx.lastCalls = value; },
    }),
    sleep: abortableSleep,
    applicationWriteEndpoints: ctx.applicationWriteEndpoints,
  });
  const concurrency = Object.freeze({
    defaultWithin,
    dispatch: (step: CompiledStep, signal: AbortSignal) => runRegisteredAction(step, actors, ctx, signal),
    expand: (value: unknown) => expand(value, ctx),
    sleep: abortableSleep,
    testId: tid,
  });
  return Object.freeze({
    actors: actorAccess,
    'response-loss': Object.freeze({
      async prepare(name: string) {
        const actor = actors.get(name);
        if (!actor || actor.responseLoss) throw new Error('response-loss actor is missing or already prepared');
        actor.responseLoss = await installResponseLoss(actor.context);
        // Existing sockets predate interception. Replace them before setup writes.
        await runApplicationNavigation(() => actor.page.reload({ waitUntil: 'domcontentloaded', timeout: 20000 }), actor.page);
      },
      get(name: string) {
        const gate = actors.get(name)?.responseLoss;
        if (!gate) throw new Error('response loss was not prepared');
        return gate;
      },
    }),
    'application-lifecycle': applicationLifecycle(ctx),
    'backend-lifecycle': createLifecycleCapability({
      restartSpec: ctx.restartSpec,
      target: 'backend-runtime',
      control: async (...args) => {
        await closeOrderReaders(ctx);
        return controlBackendRuntime(...args);
      },
      sleep: abortableSleep,
      onOperated: mode => { if (mode !== 'stop') ctx.backendRestartedAt = Date.now(); },
    }),
    'browser-interaction': runtimeValues,
    'browser-observation': runtimeValues,
    clock: Object.freeze({ sleep: abortableSleep }),
    concurrency,
    'database-read': createDatabaseReadCapability({
      contractIds: ctx.contractIds,
      savedReader: ctx.savedReader,
      checkoutSnapshots: ctx.checkoutSnapshots ??= new Map(),
      checkoutActivity: ctx.checkoutActivity ??= { unsettled: false },
      app: ctx.appDir,
      backend: ctx.backend,
      spacetime: ctx.spacetime,
      databaseLease: ctx.databaseLease,
      skip: ctx.nullControl,
      expand: (value: string) => String(expand(value, ctx)),
      readMongoDbOrders: async input => {
        if (!ctx.databaseLease) throw new Error('MongoDB observation requires an authenticated lease');
        const reader = ctx.mongoOrderReader ??= createMongoDbOrderDataReader({ lease: ctx.databaseLease });
        try { return await reader.read(input); }
        catch (error) {
          await closeOrderReaders(ctx);
          throw error;
        }
      },
      readConvexOrders: input => {
        const reader = ctx.convexOrderReader ??= createConvexOrderDataReader(
          leaseFromEnv(process.env, { backend: 'convex', active: true }));
        return reader.read(input);
      },
    }),
    'database-write': createDatabaseWriteCapability({
      backend: ctx.backend,
      spacetime: ctx.spacetime,
      databaseLease: ctx.databaseLease,
      skip: ctx.nullControl,
      expand: (value: string) => String(expand(value, ctx)),
    }),
    'named-actions': namedActions,
    'process-crash': Object.freeze({ combinedBoundary: !ctx.nullControl
      && Boolean(stackDatabaseRuntime(ctx.restartSpec?.backend ?? '')?.combinedBoundary),
      prepare: async (target: 'application' | 'database') => {
      if (!ctx.restartSpec || ctx.nullControl) throw new Error('process crash requires an owned grading runtime');
      await closeOrderReaders(ctx);
      return prepareRuntimeCrash(ctx.restartSpec, target);
    } }),
    'transport-observation': transportObservation,
  });
}

async function closeOrderReaders(ctx: GradeRunContext): Promise<void> {
  ctx.convexOrderReader?.close();
  delete ctx.convexOrderReader;
  const reader = ctx.mongoOrderReader;
  await reader?.close();
  if (ctx.mongoOrderReader === reader) delete ctx.mongoOrderReader;
}

function applicationLifecycle(ctx: GradeRunContext) {
  return createLifecycleCapability({
    restartSpec: ctx.restartSpec,
    target: 'app-server',
    control: controlAppServer,
    sleep: abortableSleep,
    onOperated: mode => { ctx.applicationStopped = mode === 'stop'; },
  });
}

async function runRegisteredAction(step: CompiledStep, actors: Map<string, Actor>, ctx: GradeRunContext,
  signal: AbortSignal | null = null): Promise<unknown> {
  if (ctx.actionCancellation?.reason) throw new Error(ctx.actionCancellation.reason);
  const actionEvidence = await executeAction(ACTION_REGISTRY, step.do, step,
    {
      capabilities: browserActionCapabilities(actors, ctx),
      signal,
      // Closing this grader's connection cancels pending Playwright calls before
      // the action executor drains them. It does not stop the app or its database.
      onAbort: ACTION_REGISTRY.get(step.do).capabilities.includes('actors')
        ? async () => {
          if (ctx.actionCancellation) ctx.actionCancellation.reason = 'browser session cancelled; no further actions are permitted';
          const browsers = new Set([...actors.values()].map(actor => actor.page.context().browser()));
          await Promise.all([...browsers].map(browser => browser?.close()));
        } : undefined,
    });
  ctx.actionEvidence?.push({ actor: step.actor ?? null, evidence: actionEvidence });
  if (actionEvidence.status === 'passed') return actionEvidence.observation;
  const error = new Error(actionEvidence.summary ?? `${step.do} did not complete`);
  Object.defineProperty(error, 'actionEvidence', { value: actionEvidence });
  Object.defineProperty(error, 'actionActor', { value: step.actor ?? null });
  throw error;
}

function classifyCheckFailure(error: unknown, fallbackActor: string | null = null): CheckFailure {
  const actionError = actionFailure(error);
  const actionEvidence = actionError?.actionEvidence;
  if (actionEvidence) {
    return {
      status: actionEvidence.status,
      code: actionEvidence.code,
      actor: actionError?.actionActor ?? fallbackActor,
      summary: actionEvidence.summary ?? `${actionEvidence.action.id} did not complete`,
      finding: actionEvidence.finding,
      observation: actionEvidence.observation,
      expected: actionEvidence.expected,
      retryable: actionEvidence.retryable,
    };
  }
  if (error instanceof ApplicationNotRestored) {
    return { status: 'harness_failure', code: 'application_not_restored', actor: fallbackActor,
      summary: error.message, finding: null, observation: null, expected: null, retryable: false };
  }
  const processFailure = harnessProcessFailure(error);
  if (processFailure) return { status: 'harness_failure', code: 'process_failure', actor: fallbackActor,
    summary: processFailure, finding: null, observation: null, expected: null, retryable: false };
  const browserFailure = harnessBrowserFailure(error);
  if (browserFailure) return { status: 'harness_failure', code: 'browser_failure', actor: fallbackActor,
    summary: browserFailure, finding: null, observation: null, expected: null, retryable: false };
  if (error instanceof ActionApplicationFailure || error instanceof ActionInconclusive) {
    return { status: error instanceof ActionInconclusive ? 'inconclusive' : 'failed',
      code: error.classification, actor: fallbackActor,
      summary: error.message, finding: isFinding(error.details.finding) ? error.details.finding : null,
      observation: error.details.observation ?? null,
      expected: error.details.expected ?? null, retryable: error.details.retryable === true };
  }
  return { status: 'harness_failure', code: 'unclassified_exception', actor: fallbackActor,
    summary: errorMessage(error ?? 'unknown grader failure'),
    finding: null, observation: null, expected: null, retryable: false };
}

function buildCheckEvidence({ ctx, phase, startedAtMs, failure = null, actor = null, summary = null,
  attachments = [], actions = ctx.actionEvidence ?? [], sensitivity = null }: {
    ctx: GradeRunContext; phase: CheckEvidencePhase; startedAtMs: number; failure?: unknown;
    actor?: string | null; summary?: string | null; attachments?: Array<string | CheckEvidenceAttachment>;
    actions?: Array<{ actor: string | null; evidence: ActionEvidence }>;
    sensitivity?: readonly string[] | null;
  }): CheckEvidence {
  const classified: CheckFailure = failure ? classifyCheckFailure(failure, actor) : {
    status: 'passed', code: 'completed', actor: null, summary: null, finding: null,
    observation: null, expected: null, retryable: false,
  };
  const completedAtMs = Math.max(startedAtMs, evidenceNowMs());
  const evidenceSummary = summary ?? classified.summary;
  return createCheckEvidence({
    ...classified,
    phase,
    summary: evidenceSummary == null ? null : keepReason(evidenceSummary),
    startedAtMs,
    completedAtMs,
    actions,
    attachments: attachments.map(attachment => typeof attachment === 'string'
      ? { kind: 'screenshot', ref: basename(attachment) } : attachment),
    sensitivity: sensitivity ?? actions.flatMap(entry => entry.evidence?.sensitivity ?? []),
  });
}

async function runStep(step: CompiledStep, actors: Map<string, Actor>, ctx: GradeRunContext): Promise<unknown> {
  return runRegisteredAction(step, actors, ctx);
}

export async function closeActorContexts(entries: readonly CleanupActorContextEntry[], {
  trace = false, media = null, slug = 'grade',
}: { trace?: boolean; media?: string | null; slug?: string } = {}): Promise<GradeCleanupFailure[]> {
  const failures: GradeCleanupFailure[] = [];
  const record = (name: string, stage: string, error: unknown): void => { failures.push({
    actor: name,
    stage,
    reason: keepReason(errorMessage(error)),
  }); };
  for (const { context, name, page, traceStarted } of entries) {
    if (trace && traceStarted) {
      try {
        await context.tracing.stop({ path: join(media ?? '.', `${slug}-${name}.trace.zip`) });
      } catch (error) { record(name, 'trace', error); }
    }
    let video = null;
    if (media && page) {
      try { video = page.video(); }
      catch (error) { record(name, 'video-handle', error); }
    }
    try { await context.close(); }
    catch (error) { record(name, 'context-close', error); }
    if (video) {
      try { await video.saveAs(join(media!, `${slug}-${name}.webm`)); }
      catch (error) { record(name, 'video-save', error); }
      try { await video.delete(); }
      catch (error) { record(name, 'video-delete', error); }
    }
  }
  return failures;
}

// Feature grading

function completedFeatureResult(result: FeatureResult): CompletedGradeFeatureResult {
  if (!result.setupEvidence) {
    throw new Error(`feature ${result.id} completed without setup evidence`);
  }
  return { ...result, setupEvidence: result.setupEvidence };
}

export async function gradeFeature(browser: Browser, feature: CompiledFeature, args: GradeArgs,
  runCtx: GradeRunContext): Promise<CompletedGradeFeatureResult> {
  // Features share the app's DATABASE even though each gets fresh browser
  // contexts, so user names are scoped per feature — otherwise a
  // defect in one feature (e.g. a hijacked account) corrupts later setups.
  const scope = `${runCtx.runId}f${feature.id}`;
  runCtx.checkoutActivity ??= { unsettled: false };
  const extraContexts: ActorContextEntry[] = [];
  const ctx: GradeRunContext = { ...runCtx, scope, extraContexts, recorded: {}, checkoutSnapshots: new Map(),
    unverified: [], verified: [], actionEvidence: [] };
  const actors = new Map();
  const contexts: ActorContextEntry[] = [];
  const interruptions: NetworkInterruption[] = [];
  ctx.interruptions = interruptions;
  const slug = `${args.label ?? 'run'}-f${feature.id}`;

  // A feature is worth what its criteria are worth. An explicit `max` is only
  // a consistency check enforced by check-scenarios, never a top-up.
  const featureMax = feature.criteria.reduce((n, c) => n + (c.points ?? 1), 0);
  const result: FeatureResult = {
    id: feature.id, name: feature.name, score: 0, max: featureMax,
    criteria: [], consoleErrors: [],
  };
  const restoreFailures: GradeCleanupFailure[] = [];
  const closeAll = async () => {
    try { await closeOrderReaders(ctx); }
    catch (error) { restoreFailures.push({ actor: null, stage: 'database-reader-close', reason: keepReason(errorMessage(error)) }); }
    // Interruption proxies run where the browser runs; close them even after cancellation closed the browser.
    await Promise.all(interruptions.splice(0).map(async interruption => {
      try { await interruption.dispose(); }
      catch (error) { restoreFailures.push({ actor: null, stage: 'network-interruption-close',
        reason: keepReason(errorMessage(error)) }); }
    }));
    for (const actor of actors.values()) {
      for (const message of actor.consoleErrors) {
        result.consoleErrors.push(`[${actor.name}] ${sanitiseConsoleError(message)}`);
      }
    }
    // The abort hook already closed this connection, or reported that closure
    // could not be confirmed. Do not hang again while collecting browser media.
    if (ctx.actionCancellation?.reason) {
      const failures = [...restoreFailures, { actor: null, stage: 'browser-cancel', reason: ctx.actionCancellation.reason }];
      result.cleanupEvidence = { status: 'harness_failure', failures };
      return failures;
    }
    const failures = [...restoreFailures, ...await closeActorContexts([...contexts, ...extraContexts], {
      trace: args.trace, media: args.media, slug,
    })];
    if (failures.length) result.cleanupEvidence = { status: 'harness_failure', failures };
    return failures;
  };
  // A criterion that stops the application server owns it only for its own
  // steps. Whatever the outcome, the server is running again before the next
  // criterion; a restore the harness cannot complete is the harness's failure
  // and every later criterion in the feature is unmeasured, not failed.
  const restoreApplicationServer = async () => {
    if (!ctx.applicationStopped || restoreFailures.length) return;
    try {
      await applicationLifecycle(ctx)
        .operate('start', APPLICATION_RESTORE_SETTLE_MS, AbortSignal.timeout(APPLICATION_RESTORE_TIMEOUT_MS));
    } catch (error) {
      restoreFailures.push({ actor: null, stage: 'application-restore',
        reason: keepReason(errorMessage(error)) });
    }
  };
  const initializationStartedAtMs = evidenceNowMs();
  try {
    if (ctx.actionCancellation?.reason) throw new Error(ctx.actionCancellation.reason);
    // Actors this feature takes offline send their traffic through a harness proxy.
    const steps = [...feature.setup ?? [], ...feature.criteria.flatMap(criterion => criterion.steps)];
    const offlineActors = new Set(steps
      .filter(step => step.do === 'setOffline').map(step => step.actor));
    // Routing replaces native WebSocket delivery. Credential probes and explicit write completion need it;
    // passive transport observation must not pay for forwarding every live update.
    const needsAuthPatch = (step: CompiledStep): boolean => step.requestPatch !== undefined || step.do === 'probeSignupClaims' || step.awaitWrites === true
      || Boolean(step.branches?.some(branch => branch.some(needsAuthPatch)));
    const patchAuthentication = steps.some(needsAuthPatch);
    const privacyActors = new Set<string>();
    const collectPrivacyActors = (step: CompiledStep): void => {
      if ((step.do === 'expectNotReceived' || step.do === 'expectNotDelivered') && step.actor) privacyActors.add(step.actor);
      step.branches?.forEach(branch => branch.forEach(collectPrivacyActors));
    };
    steps.forEach(collectPrivacyActors);
    ctx.privacyActors = privacyActors;
    const replayActors = new Set<string>();
    const collectReplayActors = (step: CompiledStep): void => {
      if (step.do === 'repeatFormWrite' && step.actor) replayActors.add(step.actor);
      step.branches?.forEach(branch => branch.forEach(collectReplayActors));
    };
    if (args.backend === 'spacetime') steps.forEach(collectReplayActors);
    for (const name of feature.actors!) {
      // Isolated storage per actor. Video is per-context, so each actor gets its
      // own recording — you can watch what every participant saw, side by side.
      const networkInterruption = offlineActors.has(name) || privacyActors.has(name)
        ? await runBrowserInfrastructureOperation('browser proxy start', () => startNetworkInterruption(privacyActors.has(name)))
        : undefined;
      if (networkInterruption) interruptions.push(networkInterruption);
      const context = await runBrowserInfrastructureOperation('context creation', () =>
        browser.newContext({
          ...(args.media ? { recordVideo: { dir: args.media, size: { width: 1280, height: 800 } } } : {}),
          ...(networkInterruption ? { proxy: networkInterruption.proxy } : {}),
        }));
      contexts.push({ context, name, page: null });
      if (args.trace) {
        await runBrowserInfrastructureOperation('trace start', () =>
          context.tracing.start({ screenshots: true, snapshots: true }));
        contexts[contexts.length - 1]!.traceStarted = true;
      }
      const page = await runBrowserInfrastructureOperation('page creation', () => context.newPage());
      contexts[contexts.length - 1]!.page = page;
      if (networkInterruption) await runBrowserInfrastructureOperation('network interruption attach', () =>
        networkInterruption.attach(context, page));
      page.setDefaultTimeout(SETUP_WITHIN);
      const actor = new Actor(name, page, context, patchAuthentication, replayActors.has(name), args.backend === 'spacetime',
        ctx.applicationWriteEndpoints, privacyActors.has(name), networkInterruption, ctx.passiveSocketFrame, ctx.platformRequest);
      await actor.ready;
      actor.annotate = Boolean(args.media);
      actors.set(name, actor);
      await runApplicationNavigation(() => page.goto(args.url!, { waitUntil: 'domcontentloaded', timeout: 20000 }), page);
    }
  } catch (error) {
    const classified = classifyCheckFailure(error);
    const reason = keepReason((classified.summary ?? '').trim());
    result.setupEvidence = buildCheckEvidence({ ctx, phase: 'setup', startedAtMs: initializationStartedAtMs,
      failure: error, summary: reason });
    for (const criterion of feature.criteria) {
      const points = criterion.points ?? 1;
      const evidence = buildCheckEvidence({ ctx, phase: 'setup', startedAtMs: initializationStartedAtMs,
        failure: error, summary: `browser setup failed: ${reason}`, actions: [] });
      if (evidence.status === 'failed') evidence.status = 'blocked';
      result.criteria.push({ id: criterion.id, desc: criterion.desc, points, evidence,
        ...authored(criterion) });
      if (!evidenceIsMeasured(evidence)) result.inconclusive = [...(result.inconclusive ?? []),
        { id: criterion.id, points, status: evidence.status, code: evidence.code,
          phase: evidence.phase, summary: evidence.summary }];
    }
    await closeAll();
    return completedFeatureResult(result);
  }

  const captureFailureScreenshots = async (label: string): Promise<string[]> => {
    if (ctx.actionCancellation?.reason || !args.failureMedia) return [];
    mkdirSync(args.failureMedia, { recursive: true });
    const captured: string[] = [];
    for (const { name, page } of [...contexts, ...extraContexts]) {
      if (!page) continue;
      const path = join(args.failureMedia, `${slug}-${label}-${name}.png`);
      const ok = await page.screenshot({ path, fullPage: true, timeout: 5000 })
        .then(() => true, () => false);
      if (ok) captured.push(path);
    }
    return captured;
  };

  const setupStartedAtMs = evidenceNowMs();
  ctx.defaultWithin = SETUP_WITHIN;
  ctx.actionEvidence = [];
  try {
    // Setup is not scored, but a failure makes the feature untestable (0).
    for (const step of feature.setup) {
      if (ctx.actionCancellation?.reason) throw new Error(ctx.actionCancellation.reason);
      enforceTimeLimit(ctx);
      await annotate(actors.get(step.actor), { feature: feature.name, criterion: 'setup', step: step.do });
      await runStep(step, actors, ctx);
    }
  } catch (err) {
    // Preserve the typed setup failure on every affected criterion.
    const classified = classifyCheckFailure(err);
    const why = keepReason((classified.summary ?? '').trim());
    const screenshots = await captureFailureScreenshots('setup');
    result.setupEvidence = buildCheckEvidence({ ctx, phase: 'setup', startedAtMs: setupStartedAtMs,
      failure: err, summary: why, attachments: screenshots });
    for (const c of feature.criteria) {
      const base = why ? `Blocked by a failed prerequisite: ${why}` : 'Blocked by a failed prerequisite';
      const points = c.points ?? 1;
      const evidence = buildCheckEvidence({ ctx, phase: 'setup', startedAtMs: setupStartedAtMs,
        failure: err, summary: base, actions: [], sensitivity: result.setupEvidence.sensitivity,
        attachments: [{ kind: 'check-evidence', ref: 'feature.setupEvidence' }, ...screenshots] });
      if (evidence.status === 'failed') evidence.status = 'blocked';
      const recorded = { id: c.id, desc: c.desc, points, evidence, ...authored(c) };
      result.criteria.push(recorded);
      if (!evidenceIsMeasured(evidence)) {
        result.inconclusive = [...(result.inconclusive ?? []),
          { id: c.id, points, status: evidence.status, code: evidence.code,
            phase: evidence.phase, summary: evidence.summary }];
      }
    }
    if (screenshots.length) result.screenshots = screenshots;
    await closeAll();
    return completedFeatureResult(result);
  }
  result.setupEvidence = buildCheckEvidence({ ctx, phase: 'setup', startedAtMs: setupStartedAtMs });
  ctx.defaultWithin = DEFAULT_WITHIN;
  for (const actor of actors.values()) actor.page.setDefaultTimeout(DEFAULT_WITHIN);

  for (const criterion of feature.criteria) {
    let failure: unknown = null, detail: string | null = null, activeActor: string | null = null;
    let criterionScreenshots: string[] = [];
    const criterionStartedAtMs = evidenceNowMs();
    ctx.actionEvidence = [];
    ctx.serverCheck = null;
    try {
      if (restoreFailures.length) throw new ApplicationNotRestored(restoreFailures[0]!.reason);
      for (const step of criterion.steps) {
        if (ctx.actionCancellation?.reason) throw new Error(ctx.actionCancellation.reason);
        enforceTimeLimit(ctx);
        activeActor = step.actor ?? activeActor;
        await annotate(actors.get(step.actor) ?? actors.values().next().value,
          { feature: feature.name, criterion: criterion.id, step: step.do });
        await runStep(step, actors, ctx);
      }
      for (const a of actors.values()) {
        if (ctx.actionCancellation?.reason) throw new Error(ctx.actionCancellation.reason);
        await annotate(a, { feature: feature.name, criterion: criterion.id, step: 'passed', status: 'pass' });
      }
    } catch (err) {
      failure = err;
      const classified = classifyCheckFailure(err, activeActor);
      detail = classified.summary;
      // captureFailureScreenshots also refuses a cancelled session.
      if (!ctx.actionCancellation?.reason && args.media) {
        for (const a of actors.values()) {
          await annotate(a, { feature: feature.name, criterion: criterion.id,
            step: errorMessage(err).slice(0, 120), status: 'fail' });
        }
        const shotActor = actors.get(criterion.steps[criterion.steps.length - 1]?.actor) ?? actors.values().next().value;
        const shot = join(args.media, `${slug}-${criterion.id}.png`);
        const captured = await shotActor.page.screenshot({ path: shot, fullPage: true })
          .then(() => true, () => false);
        if (captured) criterionScreenshots.push(shot);
      } else {
        criterionScreenshots = await captureFailureScreenshots(criterion.id);
      }
      if (criterionScreenshots.length) {
        result.screenshots = [...(result.screenshots ?? []), ...criterionScreenshots];
      }
    }
    await restoreApplicationServer();
    const evidence = buildCheckEvidence({ ctx, phase: 'assertion', startedAtMs: criterionStartedAtMs,
      failure, actor: activeActor, summary: detail, attachments: criterionScreenshots });
    result.criteria.push({ id: criterion.id, desc: criterion.desc, points: criterion.points,
      evidence, ...authored(criterion),
      ...(ctx.serverCheck ? { serverCheck: ctx.serverCheck } : {}) });
    if (evidencePassed(evidence)) result.score += criterion.points;
    else if (!evidenceIsMeasured(evidence)) {
      result.inconclusive = [...(result.inconclusive ?? []),
        { id: criterion.id, points: criterion.points, status: evidence.status, code: evidence.code,
          phase: evidence.phase, summary: evidence.summary }];
    }
  }

  // Retain diagnostics for server-side checks that could not execute. The
  // action executor marks those criteria inconclusive, so they cannot score.
  if (ctx.unverified?.length) result.unverified = ctx.unverified;
  if (ctx.verified?.length) result.verified = ctx.verified;

  await closeAll();
  if (args.media) result.videos = contexts.map(c => join(args.media!, `${slug}-${c.name}.webm`));
  return completedFeatureResult(result);
}

// Main

export function gradeDatabaseLease(backend?: string, env: NodeJS.ProcessEnv = process.env): LeasedDatabase | null {
  if (!backend || !(env.STACK_BENCH_LEASE || env.STACK_BENCH_LEASE_TOKEN)) return null;
  // A stack whose observers read and write a leased database container declares how.
  const { databaseLease } = STACK_ADAPTER_REGISTRY.get(backend).grading;
  return databaseLease ? databaseLease(leaseFromEnv(env, { backend, active: true }).lease) : null;
}

// A platform that serves accounts itself supplies how its own password requests are changed.
function platformAuthPatch(backend: string): PlatformAuthPatch | null {
  const { authRequestPatch } = STACK_ADAPTER_REGISTRY.get(backend).grading;
  return authRequestPatch ? authRequestPatch(leaseFromEnv(process.env, { backend, active: true }).lease) : null;
}

async function main(): Promise<void> {
  const startedAt = new Date().toISOString();
  const args = parseGradeArgs(process.argv);
  const specPath = args.spec!;
  let spec: CompiledScenarioDefinition;
  try {
    const compiled = compileScenarioDefinition(JSON.parse(readFileSync(specPath, 'utf8')),
      { source: specPath });
    spec = materializeScenarioCredentials(compiled, args.credentialAliases);
  } catch (error) {
    throw new Error(`cannot compile scenario ${specPath}: ${errorMessage(error)}`, { cause: error });
  }

  if (typeof spec.writeUrlPattern === 'string' && spec.writeUrlPattern) {
    WRITE_URL_RE = new RegExp(spec.writeUrlPattern);
  }

  const candidateFeatures = args.feature ? spec.features.filter(f => f.id === args.feature) : spec.features;
  if (args.diagnostic && candidateFeatures.some(feature => feature.criteria.some(check => check.points !== 0))) {
    throw new Error('diagnostic grades require zero-point checks');
  }
  if (args.feature && candidateFeatures.length === 0) {
    throw new Error(`scenario ${specPath} has no feature ${args.feature}`);
  }
  const runId = uniq();
  // Where the named actions live. The track declares their names; the
  // authenticated backend lease—not generated application config—selects the
  // SpacetimeDB host, module and exact build container used for direct SQL.
  let actions: TrackAction[] = [], spacetime: LeasedSpacetimeTarget | null = null,
    selectedTask: ReturnType<typeof resolveBoundRecipeTaskRequest> | null = null,
    recipeRelease: RecipeGradeRelease | null = null,
    recipeIdentityRelease: RecipeRelease | null = null,
    calibration: ReturnType<typeof resolveCalibrationForRelease> | null = null;
  if (args.track) {
    const track = loadTrack(args.track);
    actions = track.actions;
    const binding = args.diagnostic ? null : resolveGradeRecipeArtifactBinding(track, args.level, specPath,
      args.feature ?? null, args.recipe);
    recipeRelease = binding?.release ?? null;
    recipeIdentityRelease = binding?.sourceRelease ?? null;
    if (args.recipeTask !== undefined) {
      if (!binding) throw new Error('recipe task requires a bound grade recipe');
      selectedTask = resolveBoundRecipeTaskRequest(binding.binding, args.recipeTask);
    }
  }
  if (args.recipeTask !== undefined && !selectedTask) throw new Error('recipe task requires a bound grade recipe');
  if (args.expectedRecipeSha256
    && recipeRelease?.contentSha256 !== args.expectedRecipeSha256) {
    throw new Error(`recipe changed before grading: expected ${args.expectedRecipeSha256}, ` +
      `resolved ${recipeRelease?.contentSha256 ?? 'no recipe'}`);
  }
  const selectedScenario = selectScenarioChecks(
    { ...spec, features: candidateFeatures }, recipeRelease, args.selectedCheckKeys);
  const features = selectedScenario.features;
  const selectedChecks = selectedScenario.checks;
  if (!features.length) throw new Error(`scenario ${specPath} has no selected checks`);
  if (args.track) {
    const track = loadTrack(args.track);
    calibration = resolveCalibrationForRelease(recipeIdentityRelease, {
      trackRoot: track.dir,
      stackBenchRoot: ROOT,
      alias: `L${args.level}`,
    });
  }
  spacetime = args.backend
    ? STACK_ADAPTER_REGISTRY.get(args.backend).grading.context({ requireBuildContainer: true })
    : null;
  const databaseLease = gradeDatabaseLease(args.backend);

  const ctx: GradeRunContext = { actionCancellation: { reason: null },
    ...(args.timeLimitMs === undefined ? {} : { timeLimit: { limitMs: args.timeLimitMs, deadlineAtMs: Date.now() + args.timeLimitMs } }),
    runId,
    restartSpec: args.restartSpec, url: args.url!,
    backend: args.backend, actions, spacetime, dbName: args.dbName,
    databaseLease, authRequestPatch: args.backend ? platformAuthPatch(args.backend) : null,
    authReadEndpoints: args.backend && STACK_ADAPTER_REGISTRY.get(args.backend).grading.authReadEndpoints
      ? STACK_ADAPTER_REGISTRY.get(args.backend).grading.authReadEndpoints!(leaseFromEnv(process.env, { backend: args.backend, active: true }).lease) : [],
    passiveSocketFrame: args.backend ? STACK_ADAPTER_REGISTRY.get(args.backend).grading.passiveSocketFrame
      ?.(leaseFromEnv(process.env, { backend: args.backend, active: true }).lease) : undefined,
    platformRequest: args.backend ? STACK_ADAPTER_REGISTRY.get(args.backend).grading.platformRequest
      ?.(leaseFromEnv(process.env, { backend: args.backend, active: true }).lease) : undefined,
    applicationWriteEndpoints: args.backend ? applicationWrites(args.backend) : [],
    nullControl: args.nullControl,
    contractIds: selectedTask?.task.contractIds,
    appDir: args.app, savedReader: args.savedDiagnostic?.reader };

  const browser = args.browserWsEndpoint
    ? await chromium.connect(args.browserWsEndpoint)
    : await chromium.launch({ headless: !args.headed, ...attemptBrowserLaunchOptions() });
  const report: JsonRecord & CompletedGradeReport & {
    inconclusive?: Array<JsonRecord>;
    cleanupEvidence?: { status: 'harness_failure'; failures: GradeCleanupFailure[] };
  } = {
    definitionSchemaVersion: spec.schemaVersion,
    recipeRelease,
    ...(selectedTask ? { recipeTask: selectedTask.request } : {}),
    label: args.label ?? null, url: args.url, level: args.level, runId,
    total: 0, max: features.reduce((n, f) => n + f.criteria.reduce((m, c) => m + (c.points ?? 1), 0), 0), features: [],
    selection: recipeRelease ? {
      ...(args.selectionSha256 ? { sha256: args.selectionSha256 } : {}),
      checks: selectedChecks.map(({ stableKey, packId, checkGroupId, featureId, criterionId,
        description, points }) => {
        if (!packId) throw new Error(`selected check ${stableKey} has no pack id`);
        return { stableKey, packId, checkGroupId, featureId, criterionId, description, points };
      }),
    } : null,
  };
  const checkByCriterion = new Map<string, RecipeCheck>(selectedChecks.map(check => [
    `${String(check.featureId)}\0${String(check.criterionId)}`, check,
  ]));

  try {
    for (const feature of features) {
      process.stdout.write(`Feature ${feature.id}: ${feature.name} ... `);
      const r = await gradeFeature(browser, feature, args, ctx);
      if (recipeRelease) {
        for (const criterion of r.criteria) {
          const check = checkByCriterion.get(`${String(feature.id)}\0${String(criterion.id)}`);
          if (!check) throw new Error(`graded criterion ${feature.id}/${criterion.id} has no recipe check`);
          criterion.stableKey = check.stableKey;
        }
      }
      report.features.push(r);
      report.total += r.score;
      // The recipe owns the denominator. An unmeasured criterion earns zero and
      // remains explicitly inconclusive; it must never change the contract.
      if (r.inconclusive?.length) {
        report.inconclusive = [...(report.inconclusive ?? []),
          ...r.inconclusive.map(c => ({ feature: r.id, ...c }))];
      }
      console.log(`${r.score}/${r.max}`);
      for (const c of r.criteria.filter(c => !evidencePassed(c.evidence))) {
        console.log(`    ${renderEvidenceConsoleLine(c.evidence, c.id)}`);
      }
    }
  } finally {
    try { if (!ctx.actionCancellation?.reason) await browser.close(); }
    catch (error) {
      report.cleanupEvidence = { status: 'harness_failure', failures: [{
        actor: null, stage: 'browser-close', reason: keepReason(errorMessage(error)),
      }] };
    }
  }

  if (recipeRelease) report.packRuntime = measureGradePackRuntime(report);

  console.log(`\nTOTAL ${report.total}/${report.max}`);
  if (args.out) {
    const artifactId = `grade-${runId}`;
    writeArtifact(args.out, {
      kind: 'grade',
      id: artifactId,
      attempt: { id: artifactId, parentId: args.parentAttemptId ?? null },
      timestamps: { startedAt, completedAt: new Date().toISOString() },
      identities: recipeArtifactIdentities(recipeIdentityRelease, {
        calibration: calibration ? { id: calibration.id,
          sha256: calibration.contentSha256 } : null,
        stackAdapter: args.backend ? { id: args.backend } : null,
      }),
      payload: report,
    });
    console.log(`Report written to ${args.out}`);
  }
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  main().catch(error => {
    console.error(error instanceof Error ? (error.stack ?? error.message) : String(error));
    process.exitCode = 2;
  });
}
