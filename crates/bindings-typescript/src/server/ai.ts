import type { JsonObject, JsonValue } from '../lib/reducers.ts';
import { TimeDuration } from '../lib/time_duration.ts';
import { errors } from './errors.ts';
import type { HttpClient } from './http_internal.ts';

export type ChatRequest = {
  model: string;
  messages: ChatMessage[];
  temperature?: number;
  max_completion_tokens?: number;
  stop?: string[];
  seed?: number;
  tools?: Tool[];
  tool_choice?: 'auto' | 'none' | 'required' | { name: string };
  response_format?: JsonValue;
  /** Any other field the provider accepts, sent as is. */
  extra?: JsonObject;
};

export type ChatMessage = {
  role: 'system' | 'user' | 'assistant' | 'tool';
  /** Text, or a list of content parts such as images. */
  content: string | JsonValue[] | null;
  tool_calls?: ToolCall[];
  tool_call_id?: string;
};

export type Tool = {
  name: string;
  description?: string;
  parameters: JsonObject;
};
export type ToolCall = { id: string; name: string; arguments: string };

export type ChatReply = {
  text: string | null;
  tool_calls: ToolCall[];
  finish_reason: string;
  usage: { prompt_tokens: number; completion_tokens: number };
  /** The provider's whole reply. */
  body: JsonValue;
};

export type EmbedRequest = {
  model: string;
  input: string[];
  dimensions?: number;
  extra?: JsonObject;
};
export type EmbedReply = {
  embeddings: number[][];
  usage: { prompt_tokens: number };
  body: JsonValue;
};

/** Sends the call straight to a provider with the developer's own key, instead of through the gateway.
 *  `model` must then be the provider's own model name. */
export type OwnKey = { baseURL: string; apiKey: string };

/** A refused or failed call. */
export class AiError extends Error {
  constructor(
    readonly code: string,
    message: string
  ) {
    super(message);
  }
  get name(): string {
    return 'AiError';
  }
}

export interface Ai {
  chat(req: ChatRequest, key?: OwnKey): ChatReply;
  embed(req: EmbedRequest, key?: OwnKey): EmbedReply;
}

const GATEWAY_BASE_URL = 'https://ai.spacetime.internal/v1';
const MAX_RETRIES = 2;
/** Longer than any ceiling; the host clamps it to its request-timeout ceiling. */
const REQUEST_TIMEOUT = TimeDuration.fromMillis(24 * 60 * 60 * 1000);
const KNOWN_CODES = new Set([
  'not_enabled',
  'insufficient_quota',
  'rate_limit_exceeded',
  'invalid_request',
  'timeout',
  'upstream_error',
]);

function errorFromReply(status: number, reply: any): AiError {
  // Google's compatibility endpoint wraps the error in a one-element array.
  if (Array.isArray(reply) && reply.length === 1) reply = reply[0];
  const message = reply?.error?.message ?? 'The call failed.';
  const given = reply?.error?.code;
  const code =
    typeof given === 'string' && KNOWN_CODES.has(given)
      ? given
      : status === 402
        ? 'insufficient_quota'
        : status === 408
          ? 'timeout'
          : status === 400 || status === 404 || status === 413 || status === 422
            ? 'invalid_request'
            : status === 429
              ? 'rate_limit_exceeded'
              : 'upstream_error';
  return new AiError(code, message);
}

/** Like the OpenAI library: retry 408, 409, 429 and 5xx. Unlike it, don't retry `timeout`,
 *  because a call that used the whole ceiling would likely time out again,
 *  or `insufficient_quota`, which OpenAI sends with status 429. */
function isRetryable(status: number, err: AiError): boolean {
  const retryableStatus =
    status === 408 || status === 409 || status === 429 || status >= 500;
  return (
    retryableStatus &&
    err.code !== 'timeout' &&
    err.code !== 'insufficient_quota'
  );
}

function toWire(m: ChatMessage): JsonValue {
  const out: JsonObject = { role: m.role, content: m.content };
  if (m.tool_calls?.length) {
    out.tool_calls = m.tool_calls.map(c => ({
      id: c.id,
      type: 'function',
      function: { name: c.name, arguments: c.arguments },
    }));
  }
  if (m.tool_call_id !== undefined) out.tool_call_id = m.tool_call_id;
  return out;
}

function chatBody(req: ChatRequest): JsonValue {
  const { extra, tools, tool_choice, messages, ...named } = req;
  const body: JsonObject = {};
  for (const [k, v] of Object.entries(named)) {
    if (v !== undefined) body[k] = v as JsonValue;
  }
  body.messages = messages.map(toWire);
  if (tools) {
    body.tools = tools.map(t => ({
      type: 'function',
      function: {
        name: t.name,
        ...(t.description !== undefined ? { description: t.description } : {}),
        parameters: t.parameters,
      },
    }));
  }
  if (tool_choice !== undefined) {
    body.tool_choice =
      typeof tool_choice === 'string'
        ? tool_choice
        : { type: 'function', function: { name: tool_choice.name } };
  }
  return { ...body, ...extra };
}

function parseChatReply(body: any): ChatReply {
  const choice = body?.choices?.[0];
  if (!choice?.message) {
    throw new AiError(
      'upstream_error',
      "The provider's reply could not be read: no choices."
    );
  }
  const message = choice.message;
  return {
    text: typeof message.content === 'string' ? message.content : null,
    tool_calls: (message.tool_calls ?? []).map((c: any) => ({
      id: c.id ?? '',
      name: c.function?.name ?? '',
      arguments: c.function?.arguments ?? '',
    })),
    finish_reason: choice.finish_reason ?? '',
    usage: {
      prompt_tokens: body.usage?.prompt_tokens ?? 0,
      completion_tokens: body.usage?.completion_tokens ?? 0,
    },
    body,
  };
}

export function makeAi(
  http: HttpClient,
  sleep: (duration: TimeDuration) => void
): Ai {
  function call(path: string, body: JsonValue, key?: OwnKey): any {
    const base = key ? key.baseURL.replace(/\/+$/, '') : GATEWAY_BASE_URL;
    const headers: Record<string, string> = {
      'content-type': 'application/json',
    };
    if (key) headers.authorization = `Bearer ${key.apiKey}`;
    const text = JSON.stringify(body);
    for (let attempt = 0; ; attempt++) {
      let err: AiError;
      let retryable: boolean;
      let retryAfter: number | undefined;
      try {
        const response = http.fetch(base + path, {
          method: 'POST',
          headers,
          body: text,
          timeout: REQUEST_TIMEOUT,
        });
        let reply: any = null;
        try {
          reply = response.json();
        } catch {
          reply = null;
        }
        if (response.ok) return reply;
        err = errorFromReply(response.status, reply);
        retryable = isRetryable(response.status, err);
        const ra = Number(response.headers.get('retry-after'));
        retryAfter = Number.isFinite(ra) && ra > 0 ? ra : undefined;
      } catch (e) {
        // Only a failed request is the provider's problem. Other host errors,
        // such as calling inside a transaction, are the module's and pass through.
        if (!(e instanceof errors.HttpError)) throw e;
        err = new AiError('upstream_error', (e as Error).message);
        retryable = true;
      }
      if (attempt >= MAX_RETRIES || !retryable) throw err;
      const waitMs = Math.min(
        retryAfter !== undefined ? retryAfter * 1000 : 500 * 2 ** attempt,
        8000
      );
      try {
        sleep(TimeDuration.fromMillis(waitMs));
      } catch {
        // The TypeScript host runtime has no sleep yet, so a retry can't wait. Report the failure.
        throw err;
      }
    }
  }

  return Object.freeze({
    chat(req: ChatRequest, key?: OwnKey): ChatReply {
      return parseChatReply(call('/chat/completions', chatBody(req), key));
    },
    embed(req: EmbedRequest, key?: OwnKey): EmbedReply {
      const { extra, ...named } = req;
      const body: JsonObject = {};
      for (const [k, v] of Object.entries(named)) {
        if (v !== undefined) body[k] = v as JsonValue;
      }
      const reply = call('/embeddings', { ...body, ...extra }, key);
      if (!Array.isArray(reply?.data)) {
        throw new AiError(
          'upstream_error',
          "The provider's reply could not be read: no data."
        );
      }
      return {
        embeddings: reply.data.map((d: any) => d.embedding),
        usage: { prompt_tokens: reply.usage?.prompt_tokens ?? 0 },
        body: reply,
      };
    },
  });
}
