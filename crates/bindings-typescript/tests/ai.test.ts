import fixtures from '../../bindings/tests/chat-stream.json';
import { expect, test, vi } from 'vitest';

vi.mock('../src/server/runtime', () => ({ sys: {} }));

import type { JsonObject } from '../src/lib/reducers';
import { AiError, makeAi } from '../src/server/ai';
import type { HttpClient } from '../src/server/http_internal';
import { SyncResponse, Headers } from '../src/server/http_shared';

const user = { role: 'user', content: 'hi' } as const;

function aiWithReply(reply: unknown, status = 200) {
  const body = typeof reply === 'string' ? reply : JSON.stringify(reply);
  const fetch = vi.fn<HttpClient['fetch']>(
    () => new SyncResponse(body, { status })
  );
  const sent = () => JSON.parse(fetch.mock.lastCall![1]!.body as string);
  return { ai: makeAi({ fetch, fetchStreaming: vi.fn() }), fetch, sent };
}

test('chat sends only the fields given', () => {
  const { ai, fetch, sent } = aiWithReply({
    choices: [{ message: { content: 'hello' }, finish_reason: 'stop' }],
    usage: { prompt_tokens: 3, completion_tokens: 4, energy_tev: 0.25 },
  });
  const reply = ai.chat({
    model: 'a/b',
    messages: [user],
    seed: 7,
    extra: { top_p: 0.5, seed: 8 },
  });
  expect(fetch.mock.lastCall![0]).toBe(
    'https://ai.spacetime.internal/v1/chat/completions'
  );
  expect(sent()).toEqual({
    model: 'a/b',
    messages: [user],
    seed: 8,
    top_p: 0.5,
  });
  expect(reply).toMatchObject({
    text: 'hello',
    tool_calls: [],
    finish_reason: 'stop',
    usage: { prompt_tokens: 3, completion_tokens: 4, energy_tev: 0.25 },
  });
});

test('rejects unsafe seeds before sending a rounded value', () => {
  const { ai, fetch } = aiWithReply({});
  const request = { model: 'a/b', messages: [user] };
  const seed = Number.MAX_SAFE_INTEGER + 1;
  expect(() => ai.chat({ ...request, seed })).toThrow('safe integer');
  expect(() => ai.chat({ ...request, extra: { seed } })).toThrow(
    'safe integer'
  );
  expect(fetch).not.toHaveBeenCalled();
});

test('tool calls go back into the conversation', () => {
  const message = {
    role: 'assistant',
    content: null,
    tool_calls: [
      { id: 'c1', type: 'function', function: { name: 'f', arguments: '{}' } },
    ],
  };
  const { ai, sent } = aiWithReply({ choices: [{ message }] });
  const f = { name: 'f', parameters: { type: 'object' } };
  const { text, tool_calls } = ai.chat({
    model: 'a/b',
    messages: [user],
    tools: [f],
    tool_choice: { name: 'f' },
  });
  expect(sent()).toMatchObject({
    tools: [{ type: 'function', function: f }],
    tool_choice: { type: 'function', function: { name: 'f' } },
  });

  const result = { role: 'tool', content: '{}', tool_call_id: 'c1' } as const;
  ai.chat({
    model: 'a/b',
    messages: [{ role: 'assistant', content: text, tool_calls }, result],
  });
  expect(sent().messages).toEqual([message, result]);
});

test('embed reads the vectors', () => {
  const { ai, fetch, sent } = aiWithReply({
    data: [{ embedding: [0.5, 1] }],
    usage: { prompt_tokens: 2, energy_tev: 0.01 },
  });
  const request = { model: 'e/m', input: ['a'], dimensions: 2 };
  expect(ai.embed(request)).toMatchObject({
    embeddings: [[0.5, 1]],
    usage: { prompt_tokens: 2, energy_tev: 0.01 },
  });
  expect(sent()).toEqual(request);
  expect(fetch.mock.lastCall![0]).toBe(
    'https://ai.spacetime.internal/v1/embeddings'
  );
});

const failed = 'The AI call failed.';
test.each([
  [
    402,
    { error: { code: 'insufficient_quota', message: 'over' } },
    'insufficient_quota',
    'over',
  ],
  [429, { error: { code: 429, message: {} } }, 'upstream_error', failed],
  [502, '<html>', 'upstream_error', failed],
  [200, { choices: [{ message: {} }], data: [] }, 'upstream_error', undefined],
  [
    200,
    {
      choices: [{ message: { content: 'partial' }, finish_reason: 'error' }],
      data: [{ embedding: [] }],
    },
    'upstream_error',
    undefined,
  ],
  [200, {}, 'upstream_error', undefined],
  [200, { choices: [{ message: 'x' }], data: {} }, 'upstream_error', undefined],
  [200, { data: [{ embedding: [0.5, null] }] }, 'upstream_error', undefined],
])('status %i with reply %j is an AiError', (status, reply, code, message) => {
  const { ai } = aiWithReply(reply, status);
  for (const call of [
    () => ai.chat({ model: 'm', messages: [user] }),
    () => ai.embed({ model: 'm', input: ['a'] }),
  ]) {
    let error: unknown;
    try {
      call();
    } catch (e) {
      error = e;
    }
    expect(error).toBeInstanceOf(AiError);
    expect(error).toMatchObject(message ? { code, message } : { code });
  }
});

test('your own key goes to OpenRouter', () => {
  const { ai, fetch, sent } = aiWithReply({
    choices: [{ message: { content: 'hello' } }],
  });
  const request = { model: 'a/b', messages: [user] };
  expect(ai.openrouter('my-key').chat(request).text).toBe('hello');
  expect(sent()).toEqual(request);
  const [url, init] = fetch.mock.lastCall!;
  expect(url).toBe('https://openrouter.ai/api/v1/chat/completions');
  expect(init!.headers).toEqual({
    authorization: 'Bearer my-key',
    'content-type': 'application/json',
  });
  expect(init!.timeout!.millis).toBe(180_000);

  const unset = undefined as unknown as string;
  ai.openrouter(unset).chat(request);
  expect(fetch.mock.lastCall![0]).toBe(url);
});

test.each([
  [401, { error: { code: 401, message: 'no' } }, 'invalid_key', 'no'],
  [402, { error: { code: 402, message: 'x' } }, 'insufficient_quota', 'x'],
  [200, { error: { code: 429, message: 'x' } }, 'rate_limit_exceeded', 'x'],
  [504, '<html>', 'timeout', failed],
])(
  'OpenRouter status %i with reply %j is an AiError',
  (status, reply, code, message) => {
    const ai = aiWithReply(reply, status).ai.openrouter('my-key');
    let error: unknown;
    try {
      ai.chat({ model: 'm', messages: [user] });
    } catch (e) {
      error = e;
    }
    expect(error).toBeInstanceOf(AiError);
    expect(error).toMatchObject({ code, message: `OpenRouter: ${message}` });
  }
);

function streamAi(
  input: string | Uint8Array,
  contentType = 'text/event-stream'
) {
  const close = vi.fn();
  const fetchStreaming = vi.fn(() => ({
    ok: true,
    status: 200,
    statusText: 'OK',
    headers: new Headers({ 'content-type': contentType }),
    close,
    *[Symbol.iterator]() {
      try {
        if (typeof input !== 'string') {
          for (let i = 0; i < input.length; i += 1024)
            yield input.subarray(i, i + 1024);
          return;
        }
        for (const byte of new TextEncoder().encode(input))
          yield Uint8Array.of(byte);
      } finally {
        close();
      }
    },
  }));
  return {
    ai: makeAi({ fetch: vi.fn(), fetchStreaming }),
    fetchStreaming,
    close,
  };
}

test('chatStream decodes split characters and assembles tool calls and usage', () => {
  const { ai, close, fetchStreaming } = streamAi(
    [
      ': ping',
      'data: {"choices":[{"delta":{"content":"🌍"}}]}',
      'data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"test","arguments":"{"}}]}}]}',
      'data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"}"}}]},"finish_reason":"tool_calls"}]}',
      'data: {"choices":[],"usage":{"billing_pending":true}}',
      'data: [DONE]',
      '',
    ].join('\r\n\r\n')
  );
  const stream = ai.chatStream({ model: 'a/b', messages: [user] });
  expect(stream[Symbol.iterator]().next().value).toBe('🌍');
  expect(close).not.toHaveBeenCalled();
  expect(stream.reply()).toMatchObject({
    text: '🌍',
    tool_calls: [{ id: 'a', name: 'test', arguments: '{}' }],
    finish_reason: 'tool_calls',
    usage: { billing_pending: true },
  });
  expect(close).toHaveBeenCalledOnce();
  expect(fetchStreaming).toHaveBeenCalledWith(
    'https://ai.spacetime.internal/v1/chat/completions',
    expect.objectContaining({ body: expect.stringContaining('"stream":true') })
  );
});

test('a finish reason without [DONE] leaves the stream incomplete', () => {
  const { ai } = streamAi('data: {"choices":[{"finish_reason":"stop"}]}\n\n');
  expect(() =>
    ai.chatStream({ model: 'a/b', messages: [user] }).reply()
  ).toThrow('Incomplete');
});

test('direct streams use the developer key and release the body on break', () => {
  const { ai, close, fetchStreaming } = streamAi(
    'data: {"choices":[{"delta":{"content":"hi"}}]}\n\n'
  );
  const stream = ai
    .openrouter('mine')
    .chatStream({ model: 'a/b', messages: [user] });
  for (const text of stream) {
    expect(text).toBe('hi');
    break;
  }
  expect(close).toHaveBeenCalledOnce();
  expect(() => stream.reply()).toThrow('Incomplete');
  expect(fetchStreaming).toHaveBeenCalledWith(
    'https://openrouter.ai/api/v1/chat/completions',
    expect.objectContaining({
      headers: expect.objectContaining({ authorization: 'Bearer mine' }),
    })
  );
});

test('chatStream preserves a JSON error returned with HTTP 200', () => {
  const { ai } = streamAi(
    '{"error":{"code":429,"message":"slow down"}}',
    'Application/JSON; charset=utf-8'
  );
  expect(() =>
    ai.openrouter('mine').chatStream({ model: 'a/b', messages: [user] })
  ).toThrow(
    expect.objectContaining({
      code: 'rate_limit_exceeded',
      message: 'OpenRouter: slow down',
    })
  );
});

test.each<JsonObject>([
  { stream: true },
  { n: 2 },
  { tool_choice: 'required', tools: [] },
  {
    tool_choice: { type: 'function', function: { name: 'set' } },
    tools: [{ type: 'function', function: { name: 'get' } }],
  },
])('rejects conflicting options before sending chat (%j)', extra => {
  const { ai, fetch } = aiWithReply({});
  const req = { model: 'm', messages: [], extra };
  expect(() => ai.chat(req)).toThrow(AiError);
  expect(fetch).not.toHaveBeenCalled();
  const stream = streamAi('');
  expect(() => stream.ai.openrouter('mine').chatStream(req)).toThrow(
    expect.objectContaining({ code: 'invalid_request' })
  );
  expect(stream.fetchStreaming).not.toHaveBeenCalled();
});
test.each(fixtures)('chat stream fixture %#', fixture => {
  const { ai, close } = streamAi(
    ': ping\r\n\r\n' +
      fixture.events.map(x => 'data: ' + x + '\r\n\r\n').join('')
  );
  const stream = ai.chatStream({ model: 'm', messages: [] });
  if (fixture.error) {
    expect(() => stream.reply()).toThrow(
      expect.objectContaining({ code: fixture.error })
    );
  } else {
    const reply = stream.reply();
    if (fixture.text) {
      expect(reply.text).toBe(fixture.text);
      expect(reply.tool_calls).toEqual([
        { id: 'a', name: 'get', arguments: '{}' },
      ]);
      expect(reply.usage.energy_tev).toBe(fixture.energy);
      expect(reply.usage).toMatchObject({
        prompt_tokens: 3,
        completion_tokens: 4,
      });
    } else expect(reply.usage.billing_pending).toBe(true);
  }
  expect(close).toHaveBeenCalledOnce();
});

test('direct chat rejects oversized replies', () => {
  const { ai } = aiWithReply({
    choices: [{ message: { content: 'x'.repeat(8 * 1024 * 1024) } }],
  });
  expect(() =>
    ai.openrouter('mine').chat({ model: 'm', messages: [user] })
  ).toThrow(expect.objectContaining({ code: 'upstream_error' }));
});

test('rejects base64 before sending', () => {
  const { ai, fetch } = aiWithReply({});
  expect(() =>
    ai.embed({
      model: 'm',
      input: ['hi'],
      extra: { encoding_format: 'base64' },
    })
  ).toThrow(AiError);
  expect(fetch).not.toHaveBeenCalled();
});

test('reports malformed UTF-8 in a JSON error as an AI error', () => {
  const { ai, close } = streamAi(Uint8Array.of(255), 'application/json');
  expect(() => ai.chatStream({ model: 'm', messages: [user] })).toThrow(
    AiError
  );
  expect(close).toHaveBeenCalledOnce();
});
test.each([
  ['', 0],
  ['', 1],
  ['界', 0],
  ['界', 1],
] as const)(
  'counts text %s and tool calls at the limit plus %i',
  (text, extra) => {
    const encoder = new TextEncoder();
    const json = '{"x":"界"}';
    let events = '';
    for (let index = 0; index < 16; index++) {
      const id = '界' + index;
      const name = 'get';
      const bytes = encoder.encode(text + id + name + json).length;
      const args =
        json + ' '.repeat(512 * 1024 - bytes + (index === 15 ? extra : 0));
      const tool = { index, id, function: { name, arguments: args } };
      const delta = { content: text, tool_calls: [tool] };
      events += 'data: ' + JSON.stringify({ choices: [{ delta }] }) + '\n\n';
    }
    events +=
      'data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"界0","function":{"name":"get"}}]},"finish_reason":"tool_calls"}]}\n\ndata: [DONE]\n\n';
    const { ai, close } = streamAi(encoder.encode(events));
    const stream = ai
      .openrouter('mine')
      .chatStream({ model: 'm', messages: [] });
    if (extra)
      expect(() => stream.reply()).toThrow(
        expect.objectContaining({ code: 'upstream_error' })
      );
    else expect(stream.reply().tool_calls).toHaveLength(16);
    expect(close).toHaveBeenCalledOnce();
  }
);

test.each([0, 1])('counts event bytes at the limit plus %i', extra => {
  const encoder = new TextEncoder();
  const event =
    'data: {"choices":[{"delta":{"content":"🌍"},"finish_reason":"stop"}]}';
  const bytes = encoder.encode(
    event +
      ' '.repeat(1024 * 1024 - encoder.encode(event).length + extra) +
      '\n\ndata: [DONE]\n\n'
  );
  const { ai } = streamAi(bytes);
  const stream = ai.chatStream({ model: 'm', messages: [user] });
  if (extra) expect(() => stream.reply()).toThrow(AiError);
  else expect(stream.reply().text).toBe('🌍');
});
