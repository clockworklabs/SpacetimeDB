import { TimeDuration } from 'spacetimedb';
import { errors } from './errors.js';

export interface Http {
  fetch(
    url: string,
    options?: {
      method?: string;
      headers?: Record<string, string>;
      body?: string;
      timeout?: TimeDuration;
    }
  ): { status: number; json(): unknown };
}

export class ProviderError extends Error {
  constructor(
    code: string,
    readonly status?: number
  ) {
    super(code);
  }
}

function object(value: unknown): Record<string, unknown> {
  if (value === null || typeof value !== 'object' || Array.isArray(value)) {
    throw new ProviderError(errors.invalidResponse);
  }
  return value as Record<string, unknown>;
}

function text(value: unknown, maxLength = 4096): string {
  if (
    typeof value !== 'string' ||
    value.length === 0 ||
    value.length > maxLength
  ) {
    throw new ProviderError(errors.invalidResponse);
  }
  return value;
}

export interface RemoteSandbox {
  id: string;
  state: string;
  labels: Record<string, string>;
  toolboxProxyUrl?: string;
  expiresAt?: string;
}

function processRecord(value: unknown, tag: string) {
  const row = object(value);
  if (row.tag !== tag) throw new ProviderError(errors.executionUnknown);
  const state = text(row.state);
  const exitCode = row.exitCode ?? undefined;
  if (
    exitCode !== undefined &&
    (typeof exitCode !== 'number' ||
      !Number.isInteger(exitCode) ||
      exitCode < -2147483648 ||
      exitCode > 2147483647)
  )
    throw new ProviderError(errors.invalidResponse);
  return {
    id: text(row.id),
    terminal: state === 'terminal',
    exitCode,
    reason: row.reason,
    signal: row.signal,
  };
}

export function api(http: Http, key: string, toolboxOrigins?: string[]) {
  if (!key.trim()) throw new ProviderError(errors.missingApiKey);
  const control = 'https://api.daytona.com/sandboxes';
  function request(
    url: string,
    method = 'GET',
    body?: object
  ): Record<string, unknown> {
    let response: ReturnType<Http['fetch']>;
    try {
      response = http.fetch(url, {
        method,
        headers: {
          Authorization: `Bearer ${key}`,
          Accept: 'application/json',
          'Content-Type': 'application/json',
        },
        body: body === undefined ? undefined : JSON.stringify(body),
        timeout: new TimeDuration(10_000_000n),
      });
    } catch {
      throw new ProviderError(errors.transport);
    }
    if (response.status < 200 || response.status >= 300)
      throw new ProviderError(
        `daytona.http_${response.status}`,
        response.status
      );
    if (method === 'DELETE' || response.status === 204) return {};
    try {
      return object(response.json());
    } catch {
      throw new ProviderError(errors.invalidResponse);
    }
  }
  function sandbox(id: string): RemoteSandbox {
    const row = request(`${control}/${encodeURIComponent(id)}`);
    const labels: Record<string, string> = {};
    for (const [name, value] of Object.entries(object(row.labels)))
      labels[name] = text(value);
    const expiry = object(row.lifecycle_policy).timeout_at;
    return {
      id: text(row.id),
      state: text(row.status),
      labels,
      toolboxProxyUrl:
        row.toolbox_proxy_url == null ? undefined : text(row.toolbox_proxy_url),
      expiresAt: expiry == null ? undefined : text(expiry),
    };
  }
  return {
    create(
      name: string,
      labels: Record<string, string>,
      image: string,
      ttlMinutes: number
    ) {
      return text(
        request(control, 'POST', {
          name,
          labels,
          image,
          idempotency_key: name,
          persistent: false,
          network_policy: { block_all: true },
          lifecycle_policy: {
            timeout_seconds: ttlMinutes * 60,
            on_timeout: 'delete',
          },
          wait_seconds: 0,
        }).id
      );
    },
    sandbox,
    find(labels: Record<string, string>) {
      const { sandboxes, next_cursor } = request(
        `${control}/search?labels=${encodeURIComponent(JSON.stringify(labels))}&limit=2`
      );
      if (!Array.isArray(sandboxes) || next_cursor || sandboxes.length > 1)
        throw new ProviderError(errors.ambiguousSandbox);
      if (!sandboxes.length)
        throw new ProviderError(errors.sandboxMissing, 404);
      const match = object(sandboxes[0]);
      if (match.name !== labels.request)
        throw new ProviderError(errors.ownershipMismatch);
      return sandbox(text(match.id));
    },
    delete(id: string) {
      request(`${control}/${encodeURIComponent(id)}`, 'DELETE');
    },
    toolbox(row: RemoteSandbox) {
      const origin = /^(https:\/\/[a-z0-9.-]+(?::[0-9]+)?)\/toolbox\/?$/.exec(
        row.toolboxProxyUrl ?? ''
      )?.[1];
      if (
        !origin ||
        !(toolboxOrigins
          ? toolboxOrigins.includes(origin)
          : /^https:\/\/proxy\.[a-z0-9-]+\.[a-z0-9-]+\.daytona\.app$/.test(
              origin
            ))
      )
        throw new ProviderError(errors.untrustedToolbox);
      return `${origin}/toolbox/${encodeURIComponent(row.id)}`;
    },
    submit(
      base: string,
      tag: string,
      command: string,
      python: boolean,
      timeoutMs: number
    ) {
      const row = request(base + '/processes', 'POST', {
        kind: 'exec',
        tag,
        timeoutMs,
        keepLogs: 'until_cleanup',
        ...(python
          ? { argv: ['python3', '-c', command] }
          : { shellCommand: command }),
      });
      return processRecord(row, tag);
    },
    command(base: string, tag: string, id?: string) {
      if (id) {
        const row = processRecord(
          request(base + '/processes/' + encodeURIComponent(id)),
          tag
        );
        if (row.id !== id) throw new ProviderError(errors.executionUnknown);
        return row;
      }
      const { items } = request(
        base + '/processes?tag=' + encodeURIComponent(tag)
      );
      if (!Array.isArray(items) || items.length !== 1)
        throw new ProviderError(errors.executionUnknown);
      return processRecord(items[0], tag);
    },
    cancel(base: string, tag: string, id: string) {
      const { processIds } = request(base + '/processes:kill', 'POST', {
        tag,
        timeoutMs: 5000,
      });
      if (!Array.isArray(processIds))
        throw new ProviderError(errors.invalidResponse);
      return processIds.includes(id);
    },
    output(base: string, id: string) {
      const url =
        base + '/processes/' + encodeURIComponent(id) + '/logs?limit=8';
      let output = '',
        cursor = '',
        truncated = false;
      for (let i = 0; i < 8; i++) {
        const page = request(
          cursor ? url + '&cursor=' + encodeURIComponent(cursor) : url
        );
        if (
          !Array.isArray(page.frames) ||
          typeof page.eof !== 'boolean' ||
          typeof page.truncatedHead !== 'boolean'
        )
          throw new ProviderError(errors.invalidResponse);
        truncated ||= page.truncatedHead;
        for (const frame of page.frames) {
          const { data } = object(frame);
          if (typeof data !== 'string')
            throw new ProviderError(errors.invalidResponse);
          output += data;
          if (output.length > 16384)
            return {
              output: output.slice(0, 16384).replace(/[\uD800-\uDBFF]$/, ''),
              truncated: true,
            };
        }
        if (page.eof) return { output, truncated };
        cursor = text(page.nextCursor);
      }
      return { output, truncated: true };
    },
  };
}
