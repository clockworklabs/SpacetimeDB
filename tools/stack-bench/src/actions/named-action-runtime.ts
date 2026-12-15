import { fail, inconclusive } from './actor-action-runtime.js';
import type { Actor, HeaderRecord } from './actor-action-runtime.js';
import { STACK_ADAPTER_REGISTRY } from '../stacks/stack-adapters.js';
import type { NamedAction } from '../composition/tracks.js';
import type { SpacetimeTarget } from '../stacks/stack-grading-operations.js';
import { classifyConvexFunctionResponse } from '../stacks/backends/convex-protocol.js';
import { leaseFromEnv } from '../runtime/backend-lease.js';
import { evidenceNowMs } from '../evidence/evidence-timing.js';
import { convexSessionBinding } from '../stacks/backends/convex-browser-session.js';

interface StorageLike {
  readonly length: number;
  getItem(key: string): string | null;
  key(index: number): string | null;
}

declare const localStorage: StorageLike;
declare const sessionStorage: StorageLike;
declare const window: { getSessionToken?: () => unknown };

export type { NamedAction } from '../composition/tracks.js';

export type ResponseContract = 'http' | 'spacetime-reducer' | 'convex-mutation' | 'convex-query' | 'convex-action';
export type RefusalKind = 'access' | 'validation' | 'application' | 'business' | 'not-found' | null;
export interface NamedActionResponse {
  readonly ok: boolean;
  readonly applicationRejected: boolean;
  readonly refusalKind: RefusalKind;
  readonly responseContract: ResponseContract;
  readonly complete: boolean;
}

export interface NamedActionRequest {
  readonly applicationOrigin?: string;
  readonly responseContract?: ResponseContract;
  readonly applicationRejectionStatuses?: readonly number[];
  readonly body?: string | null;
  // Headers the platform requires on every call. Caller credentials replace any of the same name.
  readonly headers?: Readonly<Record<string, string>>;
  readonly method?: string;
  readonly url?: string | null;
}

export interface ConcurrentCallOutcome {
  readonly action?: string;
  readonly values?: Readonly<Record<string, unknown>>;
  readonly requestIndex?: number;
  readonly startedAtMs?: number;
  readonly completedAtMs?: number;
  readonly durationMs?: number;
  readonly transport?: 'response' | 'error' | 'timeout' | 'cancelled';
  readonly applicationRejected?: boolean;
  readonly refusalKind?: RefusalKind;
  readonly responseContract?: ResponseContract;
  readonly complete?: boolean;
  readonly name: string;
  readonly ok: boolean;
  readonly status: number;
  readonly text: string;
}

export interface ConcurrentCallResult {
  readonly action: string;
  readonly fired: number;
  readonly ms: number;
  readonly outcomes: readonly ConcurrentCallOutcome[];
}

export interface NamedActionsCapability {
  readonly spacetime?: SpacetimeTarget | null;
  // Endpoints outside the page origin that receive the application's own writes.
  readonly applicationWriteEndpoints?: readonly string[];
  classifyResponse?(request: Omit<NamedActionRequest, 'body'>, response: {status: number; text: string}): NamedActionResponse;
  readonly lastCalls: {
    get(): ConcurrentCallResult | null;
    set(result: ConcurrentCallResult): void;
  };
  fetch(url: string, options: {
    readonly body?: string | null;
    readonly headers?: HeaderRecord;
    readonly method?: string;
    readonly signal?: AbortSignal;
  }): Promise<{
    readonly ok: boolean;
    readonly status: number;
    text(): Promise<string>;
  }>;
  now(): number;
  request(action: NamedAction, input: unknown): NamedActionRequest | null;
  resolve(id: string): NamedAction | null;
  sleep(milliseconds: number, signal: AbortSignal): Promise<void>;
}

// Only complete response bodies enter this classifier. Network/body failures remain unknown.
export function classifyNamedActionResponse(named: Pick<NamedActionsCapability, 'classifyResponse'>,
  request: Omit<NamedActionRequest, 'body'>, response: { status: number; text: string }): NamedActionResponse {
  if (named.classifyResponse) return named.classifyResponse(request, response);
  return classifyResponseContract(request, response);
}

export function classifyResponseContract(request: Omit<NamedActionRequest, 'body'>,
  response: { status: number; text: string }): NamedActionResponse {
  const responseContract = request.responseContract ?? (request.applicationRejectionStatuses ? 'spacetime-reducer' : 'http');
  if (responseContract.startsWith('convex-')) {
    const result = classifyConvexFunctionResponse(response.status, response.text);
    // The interface names ConvexError for access and input errors only, so a mutation may
    // return a business refusal, such as out of stock, as a value that says it failed. Its
    // writes still commit, so permission and input checks must not take it as a refusal.
    const value = result.kind === 'accepted' ? result.value as { ok?: unknown; success?: unknown } | null : null;
    const business = value?.ok === false || value?.success === false;
    return { ok: result.kind === 'accepted' && !business, applicationRejected: result.kind === 'application-error',
      refusalKind: [401, 403].includes(response.status) ? 'access' : business ? 'business'
        : result.kind === 'application-error' ? 'application' : result.kind === 'validation-error' ? 'validation' : null,
      responseContract, complete: response.status !== 0 };
  }
  // A Spacetime reducer's crash shares the refusal status but never its message: the
  // host replaces it with a fixed fatal-error or memory-budget text, so a crash is
  // not a refusal, as an untyped Convex error and an HTTP 500 are not.
  const crashed = responseContract === 'spacetime-reducer'
    && /^(?:The (?:module )?instance encountered a fatal error|Database resident memory budget exceeded)/.test(response.text);
  const applicationRejected = !crashed && (request.applicationRejectionStatuses ?? []).includes(response.status);
  return { ok: response.status >= 200 && response.status < 300, applicationRejected,
    refusalKind: applicationRejected ? 'application' : [401, 403].includes(response.status) ? 'access'
      : [400, 409, 422].includes(response.status) ? 'validation' : response.status === 404 ? 'not-found' : null,
    responseContract, complete: response.status !== 0 };
}

function errorField(error: unknown, field: string): unknown {
  return typeof error === 'object' && error !== null
    ? (error as Record<string, unknown>)[field]
    : undefined;
}

export function namedActionRequest(named: NamedActionsCapability, action: NamedAction,
  input: unknown): NamedActionRequest | null {
  try { return named.request(action, input); }
  catch (error) {
    if (errorField(error, 'code') === 'invalid_named_action_input') {
      fail('interface-invalid', { action: action.id ?? '', attribute: 'input',
        detail: String(errorField(error, 'message') ?? 'invalid named action input') });
    }
    throw error;
  }
}

const AUTH_HEADER = /^(authorization|x-auth-token|x-session|x-token|x-user)$/i;

// Bind once to the observed current session. Deliberate token tampering then
// changes its value, not its transport, for the request's negative control.
export function bindBrowserRequest(actor: Actor, request: NamedActionRequest, credentials: HeaderRecord) {
  const entry = Object.entries(credentials).find(([key]) => /^authorization$/i.test(key));
  const token = entry?.[1].match(/^Bearer (.+)$/i)?.[1];
  let binding: ReturnType<typeof convexSessionBinding> = null;
  if (request.responseContract?.startsWith('convex-') && token && request.url) {
    binding = convexSessionBinding(actor.page, request.url, token, request.applicationOrigin);
    if (!binding && actor.writes.some(write => new URL(write.url).origin === new URL(request.url!).origin
      && Object.entries(write.headers).some(([key, value]) => /^authorization$/i.test(key) && value === `Bearer ${token}`))) {
      binding = { argument: undefined, bearer: true };
    }
    if (!binding) inconclusive('replay-unavailable', { actor: actor.name,
      detail: 'the current Convex credential transport was not observed unambiguously' });
  }
  return (given = credentials) => {
    const headers = { ...Object.fromEntries(Object.entries(request.headers ?? {}).filter(([key]) =>
      !Object.keys(given).some(name => name.toLowerCase() === key.toLowerCase()))), ...given };
    if (!binding?.argument) return { headers, body: request.body };
    const current = Object.entries(headers).find(([key]) => /^authorization$/i.test(key))?.[1].match(/^Bearer (.+)$/i)?.[1];
    if (!current) inconclusive('replay-unavailable', { actor: actor.name, detail: 'the bound Convex session is missing' });
    const body = JSON.parse(request.body ?? '{}');
    const args = Array.isArray(body.args) && body.args.length === 1 ? body.args[0] : body.args;
    if (!args || typeof args !== 'object' || Array.isArray(args)) {
      inconclusive('replay-unavailable', { actor: actor.name, detail: 'Convex arguments are not an object' });
    }
    Object.defineProperty(args, binding.argument, { value: current, enumerable: true, configurable: true, writable: true });
    return { body: JSON.stringify(body),
      headers: Object.fromEntries(Object.entries(headers).filter(([key]) => !/^authorization$/i.test(key))) };
  };
}
export const REQUEST_CONTEXT_HEADER = /^(authorization|cookie|x-auth-token|x-session|x-token|x-user|x-csrf-token|x-xsrf-token|csrf-token|origin|referer)$/i;

// Do not strip secondary credentials or alter CSRF state to force a result.
export function tamperedSessionCredentials(headers: HeaderRecord, actor: string): HeaderRecord {
  const auth = Object.entries(headers).filter(([key]) => AUTH_HEADER.test(key) || /^cookie$/i.test(key));
  const [key, value] = auth[0] ?? [];
  const bearer = key?.toLowerCase() === 'authorization' && /^Bearer [A-Za-z0-9._~-]+$/i.test(value ?? '');
  // RFC 6265 token name and unquoted cookie-octets; no separators or empty credential.
  const cookie = key?.toLowerCase() === 'cookie' && /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+=[\x21\x23-\x2B\x2D-\x3A\x3C-\x5B\x5D-\x7E]+$/.test(value ?? '')
    && !Object.keys(headers).some(name => /csrf|xsrf/i.test(name)) && !/csrf|xsrf/i.test(value!.split('=')[0]!);
  if (auth.length !== 1 || (!bearer && !cookie)) {
    inconclusive('replay-unavailable', { actor, detail: 'tampering requires one bearer token or one session cookie without CSRF ambiguity' });
  }
  const prefix = bearer ? 7 : value!.indexOf('=') + 1;
  const token = value!.slice(prefix), parts = token.split('.');
  const offset = parts.length === 3 && parts.every(part => /^[A-Za-z0-9_-]+$/.test(part))
    ? parts[0]!.length + parts[1]!.length + 2 : 0;
  // Change the first signature character of a JWT, not its padding bits or claims.
  const original = token[offset]!;
  const replacement = /[0-9]/.test(original) ? (original === '0' ? '1' : '0')
    : /[a-z]/.test(original) ? (original === 'a' ? 'b' : 'a') : (original === 'A' ? 'B' : 'A');
  return { ...headers, [key!]: `${value!.slice(0, prefix)}${token.slice(0, offset)}${replacement}${token.slice(offset + 1)}` };
}

function capturedCredentials(actor: Actor, targetUrl: string): HeaderRecord {
  const target = new URL(targetUrl);
  for (const write of [...(actor.writes ?? [])].reverse()) {
    if (new URL(write.url).origin !== target.origin) continue;
    const headers = Object.entries(write.headers ?? {})
      // Cookies come from the current browser jar, with domain/path matching.
      .filter(([key, value]) => key.toLowerCase() !== 'cookie' && REQUEST_CONTEXT_HEADER.test(key) && value)
      .map(([key, value]) => [key.toLowerCase(), value]);
    if (headers.length) return Object.fromEntries(headers);
  }
  return {};
}

export async function browserCredentials(actor: Actor, targetUrl: string, allowAnonymous = false): Promise<HeaderRecord | null> {
  const headers = capturedCredentials(actor, targetUrl);
  const cookies = await actor.context.cookies(targetUrl);
  if (cookies.length) headers.Cookie = cookies.map(cookie => `${cookie.name}=${cookie.value}`).join('; ');
  const hasCapturedAuth = Object.keys(headers).some(key => AUTH_HEADER.test(key));
  const tokens = await actor.page.evaluate(() => {
    try {
      const getToken = typeof window === 'undefined' ? undefined : window.getSessionToken;
      if (getToken !== undefined) {
        if (typeof getToken !== 'function') return { unavailable: 'getSessionToken is not a function' };
        const token = getToken.call(window);
        if (token === null) return { signedOut: true };
        return typeof token === 'string' && token.trim() && !/[\r\n]/.test(token) ? { currentToken: token }
          : { unavailable: 'getSessionToken did not return a nonempty, valid bearer token or null' };
      }
    } catch { return { unavailable: 'getSessionToken could not be read' }; }
    const credentialKey = /(?:^|[_-])(auth|jwt|session|token)(?:$|[_-])|(?:auth|jwt|session|token)$/i;
    const excludedKey = /(?:csrf|refresh)/i;
    const usable = (value: unknown): value is string =>
      typeof value === 'string' && value.trim().length >= 8;
    const found = new Set<string>();
    const fromObject = (value: unknown): void => {
      if (!value || typeof value !== 'object') return;
      for (const [key, nested] of Object.entries(value)) {
        if (!excludedKey.test(key) && credentialKey.test(key) && usable(nested)) {
          found.add(nested.trim());
        }
      }
    };
    for (const storage of [localStorage, sessionStorage]) {
      for (let index = 0; index < storage.length; index++) {
        const key = storage.key(index) ?? '';
        const value = storage.getItem(key) ?? '';
        if (!excludedKey.test(key) && credentialKey.test(key) && usable(value)) {
          found.add(value.trim());
        }
        try { fromObject(JSON.parse(value)); } catch { /* not JSON */ }
      }
    }
    return [...found];
  });
  // A live bearer hook supersedes captured credentials after logout or account changes.
  if (tokens && !Array.isArray(tokens)) {
    const own = headers.authorization ? undefined
      : Object.keys(headers).find(key => AUTH_HEADER.test(key) && key !== 'x-user');
    for (const key of Object.keys(headers)) if (AUTH_HEADER.test(key)) delete headers[key];
    if ('currentToken' in tokens) {
      // The app's own requests show which header carries its token.
      if (own) headers[own] = tokens.currentToken!;
      else headers.Authorization = `Bearer ${tokens.currentToken}`;
      return headers;
    }
  } else if (hasCapturedAuth) return headers;
  if (tokens && !Array.isArray(tokens) && 'signedOut' in tokens) {
    if (!cookies.length && !allowAnonymous) {
      inconclusive('replay-unavailable', { actor: actor.name, detail: 'getSessionToken returned no active session token' });
    }
    return cookies.length || allowAnonymous ? headers : null;
  }
  if (tokens && !Array.isArray(tokens) && !cookies.length) {
    inconclusive('replay-unavailable', { actor: actor.name, detail: tokens.unavailable });
  }
  if (allowAnonymous && Array.isArray(tokens) && tokens.length > 1 && !cookies.length) {
    inconclusive('replay-unavailable', { actor: actor.name, detail: 'multiple session tokens without an unambiguous credential hook' });
  }
  if (Array.isArray(tokens) && tokens.length === 1) headers.Authorization = `Bearer ${tokens[0]}`;
  return allowAnonymous || cookies.length || Object.keys(headers).some(key => AUTH_HEADER.test(key)) ? headers : null;
}

// URL prefixes outside the page origin where a stack's platform receives the
// application's own writes, as its adapter declares them for the leased run.
export function applicationWrites(backend: string, env: NodeJS.ProcessEnv = process.env): readonly string[] {
  if (!backend) return [];
  const { writeEndpoints } = STACK_ADAPTER_REGISTRY.get(backend).grading;
  return writeEndpoints ? writeEndpoints(leaseFromEnv(env, { backend, active: true }).lease) : [];
}

type NamedFetch = NamedActionsCapability['fetch'];
const defaultFetch: NamedFetch = (url, options) => fetch(url, options);

export function createNamedActionsCapability({
  actions,
  backend,
  url,
  spacetime,
  lastCalls,
  sleep,
  fetchImpl = defaultFetch,
  now = evidenceNowMs,
  applicationWriteEndpoints = applicationWrites(backend),
}: {
  readonly actions?: readonly NamedAction[];
  readonly backend: string;
  readonly url?: string | null;
  readonly spacetime?: SpacetimeTarget | null;
  readonly lastCalls: {
    get(): ConcurrentCallResult | null;
    set(result: ConcurrentCallResult): void;
  };
  readonly sleep: NamedActionsCapability['sleep'];
  readonly fetchImpl?: NamedFetch;
  readonly now?: () => number;
  readonly applicationWriteEndpoints?: readonly string[];
}): NamedActionsCapability {
  const adapter = STACK_ADAPTER_REGISTRY.ids.includes(backend) ? STACK_ADAPTER_REGISTRY.get(backend).namedAction : null;
  const nativeOrigin = backend === 'convex'
    ? new URL(leaseFromEnv(process.env, { backend: 'convex', active: true }).lease.resources.serverUri!).origin : null;
  return Object.freeze({
    classifyResponse(request: Omit<NamedActionRequest, 'body'>, response: { status: number; text: string }) {
      let responseContract = request.responseContract;
      if (nativeOrigin && request.url) {
        const endpoint = new URL(request.url);
        const kind = /^\/api\/(mutation|query|action)$/.exec(endpoint.pathname)?.[1];
        if (endpoint.origin === nativeOrigin && kind && (request.method ?? 'POST').toUpperCase() === 'POST') {
          responseContract = `convex-${kind}` as ResponseContract;
        }
      }
      const classified = classifyResponseContract({ ...request, ...(responseContract ? { responseContract } : {}) }, response);
      // A platform can refuse arguments that match no declared signature before the application runs.
      return adapter && 'signatureRefusal' in adapter && adapter.signatureRefusal(request, response)
        ? { ...classified, refusalKind: 'validation' as const } : classified;
    },
    spacetime,
    applicationWriteEndpoints,
    resolve: (id: string) => (actions ?? []).find(action => action.id === id) ?? null,
    request(action: NamedAction, input: unknown) {
      return STACK_ADAPTER_REGISTRY.get(backend).namedAction.request(
        { action, input, spacetime, url }) as NamedActionRequest | null;
    },
    fetch: adapter && 'fetch' in adapter ? adapter.fetch(fetchImpl, spacetime) : fetchImpl,
    lastCalls: Object.freeze({ get: lastCalls.get, set: lastCalls.set }),
    now,
    sleep,
  });
}
