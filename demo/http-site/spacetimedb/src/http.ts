import { SyncResponse, type Request } from 'spacetimedb/server';
import type { Html } from './html';

type JsonValue =
  | string
  | number
  | boolean
  | null
  | JsonValue[]
  | { [key: string]: JsonValue };

const CONTENT_SECURITY_POLICY =
  "default-src 'self'; img-src 'self' data:; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

// the sdk builds its decoders with Function()
const SDK_SCRIPT_POLICY = "script-src 'self' 'unsafe-eval'";

// a handler does not know its mount prefix, so links are relative
export function rel(from: string, to: string) {
  const depth = Math.max(from.split('/').length - 2, 0);

  return '../'.repeat(depth) + to.replace(/^\//, '') || './';
}

export function htmlResponse(body: Html, status = 200, script = false) {
  return new SyncResponse(`<!doctype html>\n${body.value}`, {
    status,
    headers: {
      'content-security-policy': `${CONTENT_SECURITY_POLICY}; ${script ? SDK_SCRIPT_POLICY : "script-src 'none'"}`,
      'content-type': 'text/html; charset=utf-8',
      'cache-control': 'no-cache',
      'referrer-policy': 'same-origin',
      'x-content-type-options': 'nosniff',
    },
  });
}

export function jsonResponse(body: JsonValue, status = 200) {
  return new SyncResponse(JSON.stringify(body), {
    status,
    headers: {
      'content-type': 'application/json; charset=utf-8',
      'cache-control': 'no-cache',
      'x-content-type-options': 'nosniff',
    },
  });
}

export function textResponse(status: number, message: string) {
  return new SyncResponse(`${message}\n`, {
    status,
    headers: {
      'content-type': 'text/plain; charset=utf-8',
      'cache-control': 'no-store',
      'x-content-type-options': 'nosniff',
    },
  });
}

// 303 so a refresh does not post the form again
export function seeOther(location: string) {
  return new SyncResponse(null, {
    status: 303,
    headers: { location, 'cache-control': 'no-store' },
  });
}

// req.uri is built from these client headers, a ? in one would move the query
const URI_SOURCE_HEADERS = ['host', 'x-forwarded-host', 'x-forwarded-proto'];

const hasForgedTarget = (req: Request) =>
  URI_SOURCE_HEADERS.some(name => /[/?#]/.test(req.headers.get(name) ?? ''));

// an uncaught error reaches the client with its stack trace
export function guard<Ctx>(handle: (ctx: Ctx, req: Request) => SyncResponse) {
  return (ctx: Ctx, req: Request) => {
    if (hasForgedTarget(req)) {
      return textResponse(400, 'bad request target');
    }

    // %2F is decoded before matching, which breaks relative links
    if (requestTarget(req).pathname.includes('%')) {
      return textResponse(404, 'not found');
    }

    try {
      return handle(ctx, req);
    } catch (error) {
      console.error('http handler failed', error);

      return textResponse(500, 'internal error');
    }
  };
}

// weak and strong etags match
export function etagMatches(ifNoneMatch: string | null, quotedEtag: string) {
  if (ifNoneMatch === null) {
    return false;
  }

  return ifNoneMatch
    .split(',')
    .map(tag => tag.trim().replace(/^W\//, ''))
    .some(tag => tag === '*' || tag === quotedEtag);
}

const decodeFormValue = (text: string) =>
  decodeURIComponent(text.replace(/\+/g, ' '));

// no URLSearchParams in the runtime
// first value wins, undefined on a bad escape
export function parseFormEncoded(text: string) {
  try {
    const pairs = text
      .split('&')
      .filter(pair => pair !== '')
      .map((pair): [string, string] => {
        const [key, ...value] = pair.split('=');

        return [decodeFormValue(key), decodeFormValue(value.join('='))];
      });

    return new Map(pairs.reverse());
  } catch {
    return undefined;
  }
}

export function requestTarget(req: Request) {
  const [beforeQuery, ...query] = req.uri.split('?');

  return {
    pathname: beforeQuery.replace(/^[a-z][a-z0-9+.-]*:\/\/[^/]*/i, ''),
    search: query.join('?'),
  };
}

export const requestQuery = (req: Request) =>
  parseFormEncoded(requestTarget(req).search);

export const formBody = (req: Request) => parseFormEncoded(req.text());
