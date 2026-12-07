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
  /** `energy_tev` is the energy the call was charged, in TeV. Zero for calls made with the developer's own key. */
  usage: {
    prompt_tokens: number;
    completion_tokens: number;
    energy_tev: number;
  };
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
  /** `energy_tev` is the energy the call was charged, in TeV. Zero for calls made with the developer's own key. */
  usage: { prompt_tokens: number; energy_tev: number };
  body: JsonValue;
};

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

export interface AiCalls {
  chat(req: ChatRequest): ChatReply;
  embed(req: EmbedRequest): EmbedReply;
}

export interface Ai extends AiCalls {
  /** Calls OpenRouter straight with the developer's own key, instead of through the gateway.
   *  Read the key from `ctx.env`. */
  openrouter(apiKey: string): AiCalls;
}

const GATEWAY_BASE_URL = 'https://ai.spacetime.internal/v1';
const OPENROUTER_BASE_URL = 'https://openrouter.ai/api/v1';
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

/** The host and the gateway send string codes. OpenRouter sends a numeric code,
 *  so its errors map by status. */
function errorFromReply(
  status: number,
  reply: any,
  openrouter: boolean
): AiError {
  const message = reply?.error?.message ?? 'The call failed.';
  const given = reply?.error?.code;
  const code =
    typeof given === 'string' && KNOWN_CODES.has(given)
      ? given
      : openrouter && status === 401
        ? 'invalid_key'
        : status === 402
          ? 'insufficient_quota'
          : status === 408
            ? 'timeout'
            : status === 400 ||
                status === 404 ||
                status === 413 ||
                status === 422
              ? 'invalid_request'
              : status === 429
                ? 'rate_limit_exceeded'
                : 'upstream_error';
  return new AiError(code, message);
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
      energy_tev: body.usage?.energy_tev ?? 0,
    },
    body,
  };
}

export function makeAi(http: HttpClient): Ai {
  /** Sends one call, without retrying. With `apiKey`, it goes straight to OpenRouter. */
  function call(path: string, body: JsonValue, apiKey?: string): any {
    const headers: Record<string, string> = {
      'content-type': 'application/json',
    };
    if (apiKey !== undefined) headers.authorization = `Bearer ${apiKey}`;
    const base = apiKey !== undefined ? OPENROUTER_BASE_URL : GATEWAY_BASE_URL;
    let response;
    try {
      response = http.fetch(base + path, {
        method: 'POST',
        headers,
        body: JSON.stringify(body),
        timeout: REQUEST_TIMEOUT,
      });
    } catch (e) {
      // Only a failed request is the provider's problem. Other host errors,
      // such as calling inside a transaction, are the module's and pass through.
      if (!(e instanceof errors.HttpError)) throw e;
      throw new AiError('upstream_error', (e as Error).message);
    }
    let reply: any = null;
    try {
      reply = response.json();
    } catch {
      reply = null;
    }
    if (response.ok) return reply;
    throw errorFromReply(response.status, reply, apiKey !== undefined);
  }

  /** Marks the error, so an empty OpenRouter balance isn't mistaken for a Spacetime cap. */
  function fromOpenRouter<T>(f: () => T): T {
    try {
      return f();
    } catch (e) {
      if (!(e instanceof AiError)) throw e;
      throw new AiError(e.code, `OpenRouter: ${e.message}`);
    }
  }

  function calls(apiKey?: string): AiCalls {
    return Object.freeze({
      chat(req: ChatRequest): ChatReply {
        if (req.extra?.stream === true) {
          throw new AiError(
            'invalid_request',
            "Streamed replies aren't supported."
          );
        }
        return parseChatReply(call('/chat/completions', chatBody(req), apiKey));
      },
      embed(req: EmbedRequest): EmbedReply {
        const { extra, ...named } = req;
        const body: JsonObject = {};
        for (const [k, v] of Object.entries(named)) {
          if (v !== undefined) body[k] = v as JsonValue;
        }
        const reply = call('/embeddings', { ...body, ...extra }, apiKey);
        if (!Array.isArray(reply?.data)) {
          throw new AiError(
            'upstream_error',
            "The provider's reply could not be read: no data."
          );
        }
        return {
          embeddings: reply.data.map((d: any) => {
            const embedding = d?.embedding;
            if (
              !Array.isArray(embedding) ||
              !embedding.every(x => typeof x === 'number')
            ) {
              throw new AiError(
                'upstream_error',
                "The provider's reply could not be read: an embedding is not a list of numbers."
              );
            }
            return embedding;
          }),
          usage: {
            prompt_tokens: reply.usage?.prompt_tokens ?? 0,
            energy_tev: reply.usage?.energy_tev ?? 0,
          },
          body: reply,
        };
      },
    });
  }

  return Object.freeze({
    ...calls(),
    openrouter(apiKey: string): AiCalls {
      // An unset `ctx.env` key must still go to OpenRouter, where it's refused.
      const direct = calls(apiKey ?? '');
      return Object.freeze({
        chat: (req: ChatRequest) => fromOpenRouter(() => direct.chat(req)),
        embed: (req: EmbedRequest) => fromOpenRouter(() => direct.embed(req)),
      });
    },
  });
}
