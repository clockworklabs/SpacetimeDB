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
  /** Other fields to send. Overrides the fields above. */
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
export type ToolCall = {
  id: string;
  name: string;
  /** JSON text. */
  arguments: string;
};

export type ChatReply = {
  text: string | null;
  tool_calls: ToolCall[];
  finish_reason: string;
  usage: {
    prompt_tokens: number;
    completion_tokens: number;
    energy_tev: number;
  };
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
  usage: { prompt_tokens: number; energy_tev: number };
  body: JsonValue;
};

export class AiError extends Error {
  constructor(
    /**
     * `not_enabled`, `insufficient_quota`, `rate_limit_exceeded`, `invalid_request`, `timeout`
     * or `upstream_error`. With your own OpenRouter key, also `invalid_key`.
     */
    readonly code: string,
    message: string
  ) {
    super(message);
  }
  get name(): string {
    return 'AiError';
  }
}

/** Throws {@link AiError}. */
export interface Ai {
  chat(req: ChatRequest): ChatReply;
  embed(req: EmbedRequest): EmbedReply;
  /** Calls OpenRouter directly with your own key. These calls cost no energy. */
  openrouter(apiKey: string): Ai;
}

/** The longest that `ctx.http` allows. */
const OPENROUTER_TIMEOUT = TimeDuration.fromMillis(180_000);

function chatBody(req: ChatRequest) {
  const { extra, messages, tools, tool_choice, ...fields } = req;
  return {
    ...fields,
    messages: messages.map(({ tool_calls, ...message }) => ({
      ...message,
      // OpenAI refuses an empty list.
      tool_calls: tool_calls?.length
        ? tool_calls.map(({ id, ...call }) => ({
            id,
            type: 'function',
            function: call,
          }))
        : undefined,
    })),
    tools: tools?.map(tool => ({ type: 'function', function: tool })),
    tool_choice:
      typeof tool_choice === 'object'
        ? { type: 'function', function: tool_choice }
        : tool_choice,
    ...extra,
  };
}

const string = (value: unknown) => (typeof value === 'string' ? value : '');
const number = (value: unknown) =>
  typeof value === 'number' && Number.isFinite(value) ? value : 0;

function openrouterErrorCode(status: number): string {
  switch (status) {
    case 400:
    case 404:
    case 413:
    case 422:
      return 'invalid_request';
    case 401:
      return 'invalid_key';
    case 402:
      return 'insufficient_quota';
    case 408:
    case 504:
      return 'timeout';
    case 429:
      return 'rate_limit_exceeded';
    default:
      return 'upstream_error';
  }
}

export function makeAi(http: HttpClient, openrouterKey?: string): Ai {
  function post(path: string, body: object): any {
    const request = { method: 'POST', body: JSON.stringify(body) };
    let response;
    try {
      response =
        openrouterKey === undefined
          ? http.fetch(`https://ai.spacetime.internal/v1/${path}`, request)
          : http.fetch(`https://openrouter.ai/api/v1/${path}`, {
              ...request,
              headers: {
                authorization: `Bearer ${openrouterKey}`,
                'content-type': 'application/json',
              },
              timeout: OPENROUTER_TIMEOUT,
            });
    } catch (e) {
      // Anything else is a mistake in the module, such as a call inside a transaction.
      if (!(e instanceof errors.HttpError)) throw e;
      throw new AiError('upstream_error', e.message);
    }
    let reply: any;
    try {
      reply = response.json();
    } catch {
      reply = undefined;
    }
    const error = reply?.error;
    if (response.ok && !error) return reply;
    const message = string(error?.message) || 'The AI call failed.';
    if (openrouterKey !== undefined) {
      // OpenRouter can report an error in a 200 reply. Its code is then the real status.
      const status = number(error?.code) || response.status;
      throw new AiError(openrouterErrorCode(status), `OpenRouter: ${message}`);
    }
    throw new AiError(string(error?.code) || 'upstream_error', message);
  }

  return Object.freeze({
    chat(req: ChatRequest): ChatReply {
      const body = post('chat/completions', chatBody(req));
      const choice = body?.choices?.[0];
      if (typeof choice?.message !== 'object' || choice.message === null) {
        throw new AiError(
          'upstream_error',
          'The provider returned no message.'
        );
      }
      const { content, tool_calls } = choice.message;
      return {
        text: typeof content === 'string' ? content : null,
        tool_calls: (Array.isArray(tool_calls) ? tool_calls : []).map(
          (call: any) => ({
            id: string(call?.id),
            name: string(call?.function?.name),
            arguments: string(call?.function?.arguments),
          })
        ),
        finish_reason: string(choice.finish_reason),
        usage: {
          prompt_tokens: number(body.usage?.prompt_tokens),
          completion_tokens: number(body.usage?.completion_tokens),
          energy_tev: number(body.usage?.energy_tev),
        },
        body,
      };
    },
    embed({ extra, ...fields }: EmbedRequest): EmbedReply {
      const body = post('embeddings', { ...fields, ...extra });
      const data = body?.data;
      const embeddings = Array.isArray(data)
        ? data.map((item: any) => item?.embedding)
        : undefined;
      const isVector = (v: unknown) =>
        Array.isArray(v) && v.every(x => typeof x === 'number');
      if (!embeddings?.every(isVector)) {
        throw new AiError(
          'upstream_error',
          'The provider returned no embeddings.'
        );
      }
      return {
        embeddings,
        usage: {
          prompt_tokens: number(body.usage?.prompt_tokens),
          energy_tev: number(body.usage?.energy_tev),
        },
        body,
      };
    },
    // An unset key must not send the call to the gateway, which charges energy.
    openrouter: (apiKey: string) => makeAi(http, apiKey ?? ''),
  });
}
