import type { JsonObject, JsonValue } from '../lib/reducers.ts';
import { TimeDuration } from '../lib/time_duration.ts';
import { errors } from './errors.ts';
import type {
  FetchStreaming,
  HttpClient,
  StreamingResponse,
} from './http_internal.ts';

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
    billing_pending?: boolean;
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
  usage: {
    prompt_tokens: number;
    energy_tev: number;
    billing_pending?: boolean;
  };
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
const MAX_REPLY_BYTES = 8 * 1024 * 1024;

function chatBody(req: ChatRequest) {
  const { extra, messages, tools, tool_choice, ...fields } = req;
  const body: Record<string, unknown> = {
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
  if (body.seed != null && !Number.isSafeInteger(body.seed)) {
    throw new AiError('invalid_request', 'The seed must be a safe integer.');
  }
  if ('stream' in body || (body.n != null && body.n !== 1)) {
    throw new AiError(
      'invalid_request',
      'Use chatStream for streaming and request one choice.'
    );
  }
  const choice = body.tool_choice;
  if (choice === 'required' || (choice && typeof choice === 'object')) {
    const name =
      choice === 'required'
        ? undefined
        : (choice as { function?: Tool }).function?.name;
    if (
      !Array.isArray(body.tools) ||
      !body.tools.some(tool => {
        const declared = string(tool?.function?.name);
        return declared.trim() && (choice === 'required' || declared === name);
      })
    )
      throw new AiError(
        'invalid_request',
        'Tool choice requires a matching tool.'
      );
  }
  return body;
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

export function makeAi(
  http: HttpClient & { fetchStreaming?: FetchStreaming },
  openrouterKey?: string
): Ai {
  function request(
    path: string,
    body: object
  ): Parameters<HttpClient['fetch']> {
    const request = { method: 'POST', body: JSON.stringify(body) };
    if (openrouterKey === undefined) {
      return [`https://ai.spacetime.internal/v1/${path}`, request] as const;
    }
    return [
      `https://openrouter.ai/api/v1/${path}`,
      {
        ...request,
        headers: {
          authorization: `Bearer ${openrouterKey}`,
          'content-type': 'application/json',
        },
        timeout: OPENROUTER_TIMEOUT,
      },
    ] as const;
  }

  function post(path: string, body: object): any {
    let response;
    try {
      response = http.fetch(...request(path, body));
    } catch (e) {
      // Anything else is a mistake in the module, such as a call inside a transaction.
      if (!(e instanceof errors.HttpError)) throw e;
      throw new AiError('upstream_error', e.message);
    }
    if (
      openrouterKey !== undefined &&
      response.bytes().byteLength > MAX_REPLY_BYTES
    )
      throw new AiError('upstream_error', 'Response too large.');
    let reply: any;
    try {
      reply = response.json();
    } catch {
      reply = undefined;
    }
    const error = reply?.error;
    if (response.ok && !error) return reply;
    throw replyError(error, response.status, openrouterKey !== undefined);
  }

  return Object.freeze({
    chat(req: ChatRequest): ChatReply {
      const body = post('chat/completions', chatBody(req));
      return chatReply(body);
    },
    chatStream(req: ChatRequest): ChatStream {
      if (!http.fetchStreaming)
        throw new AiError(
          'invalid_request',
          "Import 'spacetimedb/server/streaming' to use chatStream."
        );
      const args = request('chat/completions', {
        ...chatBody(req),
        stream: true,
      });
      try {
        return readChat(
          http.fetchStreaming(...args),
          openrouterKey !== undefined
        );
      } catch (err) {
        if (err instanceof errors.HttpError)
          throw new AiError('upstream_error', err.message);
        throw err;
      }
    },
    embed({ extra, ...fields }: EmbedRequest): EmbedReply {
      if (extra?.encoding_format != null && extra.encoding_format !== 'float')
        throw new AiError(
          'invalid_request',
          'Only float embeddings are supported.'
        );
      const body = post('embeddings', { ...fields, ...extra });
      const data = body?.data;
      const embeddings = Array.isArray(data)
        ? data.map((item: any) => item?.embedding)
        : undefined;
      const isVector = (v: unknown) =>
        Array.isArray(v) && v.length > 0 && v.every(Number.isFinite);
      if (!embeddings?.length || !embeddings.every(isVector)) {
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
          ...(body.usage?.billing_pending === true && {
            billing_pending: true,
          }),
        },
        body,
      };
    },
    // An unset key must not send the call to the gateway, which charges energy.
    openrouter: (apiKey: string) => makeAi(http, apiKey ?? ''),
  });
}

function replyError(error: any, status: number, direct: boolean) {
  const message = string(error?.message) || 'The AI call failed.';
  if (direct) {
    return new AiError(
      openrouterErrorCode(number(error?.code) || status),
      'OpenRouter: ' + message
    );
  }
  return new AiError(string(error?.code) || 'upstream_error', message);
}

function hasOutput(text: string | null, tools: ToolCall[]) {
  return (
    (!!text || tools.length > 0) &&
    tools.every(t => t.id && t.name && t.arguments)
  );
}

function chatReply(body: any): ChatReply {
  const choice = body?.choices?.[0];
  const message = choice?.message;
  const text = typeof message?.content === 'string' ? message.content : null;
  const tools = (
    Array.isArray(message?.tool_calls) ? message.tool_calls : []
  ).map((call: any) => ({
    id: string(call?.id),
    name: string(call?.function?.name),
    arguments: string(call?.function?.arguments),
  }));
  if (
    !Array.isArray(body?.choices) ||
    body.choices.length !== 1 ||
    (choice?.index !== undefined && choice.index !== 0) ||
    (choice?.finish_reason != null &&
      (!string(choice.finish_reason).trim() ||
        choice.finish_reason === 'error')) ||
    !hasOutput(text, tools)
  ) {
    throw new AiError('upstream_error', 'Invalid chat reply.');
  }
  return {
    text,
    tool_calls: tools,
    finish_reason: string(choice.finish_reason),
    usage: chatUsage(body.usage),
    body,
  };
}

export interface ChatStream extends Iterable<string> {
  /** Read the rest of the stream and return the assembled reply. */
  reply(): ChatReply;
  /** A loop break also closes the response. The gateway can still charge for a completed call. */
  close(): void;
}

function readChat(response: StreamingResponse, direct: boolean): ChatStream {
  const decoder = new TextDecoder('utf-8', { fatal: true });
  const type = response.headers
    .get('content-type')
    ?.split(';', 1)[0]
    .trim()
    .toLowerCase();
  if (!response.ok || type === 'application/json') {
    let body = '';
    let size = 0;
    let error;
    try {
      for (const chunk of response) {
        size += chunk.byteLength;
        if (size > 1024 * 1024)
          throw new AiError('upstream_error', 'Response too large.');
        body += decoder.decode(chunk, { stream: true });
      }
      error = JSON.parse(body + decoder.decode())?.error;
    } catch (cause) {
      if (cause instanceof AiError) throw cause;
      // A proxy may return an HTML error page or invalid UTF-8.
    }
    throw replyError(error, response.status, direct);
  }

  let reply: ChatReply | undefined;
  function* read() {
    let pending = '';
    let size = 0;
    let separator = '';
    const encoder = new TextEncoder();
    let text: string | null = null;
    let reason = '';
    const tools: ToolCall[] = [];
    let outputBytes = 0;
    let usage = {};
    let last;
    try {
      for (const bytes of response) {
        // Only a partial blank line can join the next chunk to form a separator.
        const parts = (
          separator + decoder.decode(bytes, { stream: true })
        ).split(/\r?\n\r?\n/);
        for (let i = 0; i < parts.length; i++) {
          let part = parts[i];
          const partial = i === parts.length - 1;
          if (partial) {
            separator = part.match(/(?:\r?\n)?\r?$/)![0];
            part = part.slice(0, part.length - separator.length);
          }
          size += encoder.encode(part).byteLength;
          if (size > 1024 * 1024) {
            throw new AiError('upstream_error', 'Chat event too large.');
          }
          pending += part;
          if (partial) {
            break;
          }
          const event = pending;
          pending = '';
          size = 0;
          const data = event
            .split(/\r?\n/)
            .filter(line => line.startsWith('data:'))
            .map(line => line.slice(5).trimStart())
            .join('\n');
          if (!data) continue;
          if (data === '[DONE]') {
            if (!reason || !hasOutput(text, tools))
              throw new AiError('upstream_error', 'Incomplete chat stream.');
            reply = {
              text,
              finish_reason: reason,
              tool_calls: tools,
              usage: chatUsage(usage),
              body: last,
            };
            return;
          }
          last = JSON.parse(data);
          const choice = last.choices?.[0];
          if (last.error || choice?.finish_reason === 'error') {
            throw replyError(last.error, 502, direct);
          }
          if (
            !Array.isArray(last.choices) ||
            last.choices.length > 1 ||
            (last.choices.length &&
              (!choice ||
                typeof choice !== 'object' ||
                Array.isArray(choice) ||
                (choice.index !== undefined && choice.index !== 0))) ||
            (choice?.finish_reason != null &&
              !string(choice.finish_reason).trim())
          )
            throw new AiError('upstream_error', 'Invalid chat choice.');
          const delta = choice?.delta;
          // OpenRouter repeats the finish reason in its final usage event.
          if (
            choice &&
            reason &&
            (choice.finish_reason !== reason ||
              !(
                typeof last.usage?.cost === 'number' ||
                typeof last.usage?.prompt_tokens === 'number' ||
                typeof last.usage?.completion_tokens === 'number'
              ) ||
              delta?.content !== '' ||
              Object.keys(delta).some(
                key => key !== 'content' && key !== 'role'
              ))
          )
            throw new AiError(
              'upstream_error',
              'Unexpected choice after finish.'
            );
          if (last.usage) usage = { ...usage, ...last.usage };
          reason = string(choice?.finish_reason) || reason;
          for (const part of delta?.tool_calls ?? []) {
            const index = part.index;
            if (!Number.isInteger(index) || index < 0 || index > tools.length) {
              throw new AiError('upstream_error', 'Invalid tool call index.');
            }
            const call = (tools[index] ??= { id: '', name: '', arguments: '' });
            const id = string(part.id);
            const name = string(part.function?.name);
            if (
              (id && call.id && id !== call.id) ||
              (name && call.name && name !== call.name)
            )
              throw new AiError(
                'upstream_error',
                'Tool call ID or name changed.'
              );
            if (id && !call.id) {
              outputBytes += encoder.encode(id).byteLength;
              call.id = id;
            }
            if (name && !call.name) {
              outputBytes += encoder.encode(name).byteLength;
              call.name = name;
            }
            const args = string(part.function?.arguments);
            outputBytes += encoder.encode(args).byteLength;
            call.arguments += args;
          }
          const content = string(delta?.content);
          if (content) outputBytes += encoder.encode(content).byteLength;
          if (outputBytes > MAX_REPLY_BYTES)
            throw new AiError('upstream_error', 'Chat output too large.');
          if (content) {
            text = (text ?? '') + content;
            yield content;
          }
        }
      }
      throw new AiError('upstream_error', 'Incomplete chat stream.');
    } catch (error) {
      if (error instanceof AiError) throw error;
      throw new AiError('upstream_error', 'The chat stream failed.');
    }
  }
  const iterator = read();
  return {
    [Symbol.iterator]: () => iterator,
    close() {
      iterator.return();
      response.close();
    },
    reply() {
      while (!iterator.next().done) {
        /* drain */
      }
      if (!reply)
        throw new AiError('upstream_error', 'Incomplete chat stream.');
      return reply;
    },
  };
}

function chatUsage(usage: any): ChatReply['usage'] {
  return {
    prompt_tokens: number(usage?.prompt_tokens),
    completion_tokens: number(usage?.completion_tokens),
    energy_tev: number(usage?.energy_tev),
    ...(usage?.billing_pending === true && { billing_pending: true }),
  };
}
