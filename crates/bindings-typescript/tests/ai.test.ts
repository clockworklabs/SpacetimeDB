import { describe, expect, test, vi } from 'vitest';

vi.mock('../src/server/runtime', () => ({ sys: {} }));

import { AiError, makeAi } from '../src/server/ai';
import type { HttpClient } from '../src/server/http_internal';

type Sent = {
  url: string;
  init: { method: string; headers: Record<string, string>; body: string };
};

/** An HTTP client that records each request and answers with `status` and `reply`. */
function fakeHttp(status: number, reply: unknown) {
  const sent: Sent[] = [];
  const http = {
    fetch(url: string, init: Sent['init']) {
      sent.push({ url, init });
      return {
        ok: status >= 200 && status < 300,
        status,
        json: () => reply,
      };
    },
  } as unknown as HttpClient;
  return { http, sent, body: (i = 0) => JSON.parse(sent[i].init.body) };
}

function thrown(f: () => unknown): AiError {
  try {
    f();
  } catch (e) {
    if (e instanceof AiError) return e;
    throw e;
  }
  throw new Error('did not throw');
}

const echo = {
  choices: [{ message: { content: 'hi' }, finish_reason: 'stop' }],
  usage: { prompt_tokens: 3, completion_tokens: 4, energy_tev: 0.25 },
};

describe('ctx.ai.chat', () => {
  test('sends one request to the reserved address with only the fields given', () => {
    const { http, sent, body } = fakeHttp(200, echo);
    const reply = makeAi(http).chat({
      model: 'a/b',
      messages: [{ role: 'user', content: 'u' }],
      temperature: 0.2,
      extra: { top_p: 0.5 },
    });
    expect(sent).toHaveLength(1);
    expect(sent[0].url).toBe(
      'https://ai.spacetime.internal/v1/chat/completions'
    );
    expect(sent[0].init.headers).toEqual({
      'content-type': 'application/json',
    });
    expect(body()).toEqual({
      model: 'a/b',
      temperature: 0.2,
      messages: [{ role: 'user', content: 'u' }],
      top_p: 0.5,
    });
    expect(reply).toMatchObject({
      text: 'hi',
      tool_calls: [],
      finish_reason: 'stop',
      usage: { prompt_tokens: 3, completion_tokens: 4, energy_tev: 0.25 },
    });
  });

  test('sends tools and reads tool calls back into the conversation', () => {
    const { http, body } = fakeHttp(200, {
      choices: [
        {
          message: {
            content: null,
            tool_calls: [
              {
                id: 'c1',
                type: 'function',
                function: { name: 'f', arguments: '{}' },
              },
            ],
          },
          finish_reason: 'tool_calls',
        },
      ],
    });
    const ai = makeAi(http);
    const reply = ai.chat({
      model: 'a/b',
      messages: [{ role: 'user', content: 'u' }],
      tools: [{ name: 'f', parameters: { type: 'object' } }],
      tool_choice: { name: 'f' },
    });
    expect(body().tools).toEqual([
      {
        type: 'function',
        function: { name: 'f', parameters: { type: 'object' } },
      },
    ]);
    expect(body().tool_choice).toEqual({
      type: 'function',
      function: { name: 'f' },
    });
    expect(reply.text).toBeNull();
    expect(reply.tool_calls).toEqual([
      { id: 'c1', name: 'f', arguments: '{}' },
    ]);
    expect(reply.usage.energy_tev).toBe(0);

    ai.chat({
      model: 'a/b',
      messages: [
        { role: 'assistant', content: null, tool_calls: reply.tool_calls },
        { role: 'tool', content: '{}', tool_call_id: 'c1' },
      ],
    });
    expect(body(1).messages).toEqual([
      {
        role: 'assistant',
        content: null,
        tool_calls: [
          {
            id: 'c1',
            type: 'function',
            function: { name: 'f', arguments: '{}' },
          },
        ],
      },
      { role: 'tool', content: '{}', tool_call_id: 'c1' },
    ]);
  });

  test('sends an own-key call straight to the provider', () => {
    const { http, sent } = fakeHttp(200, echo);
    makeAi(http).chat(
      { model: 'm', messages: [] },
      { baseURL: 'https://api.example.com/v1/', apiKey: 'k' }
    );
    expect(sent[0].url).toBe('https://api.example.com/v1/chat/completions');
    expect(sent[0].init.headers.authorization).toBe('Bearer k');
  });

  test('throws AiError once, without retrying', () => {
    for (const [status, reply, code] of [
      [
        503,
        { error: { code: 'upstream_error', message: 'down' } },
        'upstream_error',
      ],
      [429, { error: { code: 429, message: 'slow' } }, 'rate_limit_exceeded'],
      [402, null, 'insufficient_quota'],
      [400, [{ error: { code: 400, message: 'bad' } }], 'invalid_request'],
      [408, null, 'timeout'],
    ] as const) {
      const { http, sent } = fakeHttp(status, reply);
      const error = thrown(() =>
        makeAi(http).chat({ model: 'm', messages: [] })
      );
      expect(error.code).toBe(code);
      expect(sent).toHaveLength(1);
    }
  });

  test('reports an unreadable reply as upstream_error', () => {
    const { http } = fakeHttp(200, {});
    expect(
      thrown(() => makeAi(http).chat({ model: 'm', messages: [] })).code
    ).toBe('upstream_error');
  });
});

describe('ctx.ai.embed', () => {
  test('sends the inputs and reads the vectors and energy', () => {
    const { http, sent, body } = fakeHttp(200, {
      data: [{ embedding: [0.5, 1] }, { embedding: [0, -1] }],
      usage: { prompt_tokens: 2, energy_tev: 0.01 },
    });
    const reply = makeAi(http).embed({
      model: 'e/m',
      input: ['a', 'b'],
      dimensions: 2,
    });
    expect(sent[0].url).toBe('https://ai.spacetime.internal/v1/embeddings');
    expect(body()).toEqual({ model: 'e/m', input: ['a', 'b'], dimensions: 2 });
    expect(reply.embeddings).toEqual([
      [0.5, 1],
      [0, -1],
    ]);
    expect(reply.usage).toEqual({ prompt_tokens: 2, energy_tev: 0.01 });
  });
});
