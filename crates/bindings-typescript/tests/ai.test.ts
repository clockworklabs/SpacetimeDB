import { expect, test, vi } from 'vitest';

vi.mock('../src/server/runtime', () => ({ sys: {} }));

import { AiError, makeAi } from '../src/server/ai';
import type { HttpClient } from '../src/server/http_internal';
import { SyncResponse } from '../src/server/http_shared';

const user = { role: 'user', content: 'hi' } as const;

function aiWithReply(reply: unknown, status = 200) {
  const body = typeof reply === 'string' ? reply : JSON.stringify(reply);
  const fetch = vi.fn<HttpClient['fetch']>(
    () => new SyncResponse(body, { status })
  );
  const sent = () => JSON.parse(fetch.mock.lastCall![1]!.body as string);
  return { ai: makeAi({ fetch }), fetch, sent };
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
