import assert from 'node:assert/strict';
import test from 'node:test';
import { api, type Http } from '../src/api.js';

const base = 'https://proxy.ric-1.us-east.daytona.app/toolbox/sbx_test';
const response = (body: unknown, status = 200) => ({
  status,
  json: () => body,
});

test('read log pages in order and report missing output', () => {
  const pages = [
    {
      frames: [{ data: '42\n' }],
      nextCursor: 'next',
      eof: false,
      truncatedHead: false,
    },
    { frames: [{ data: 'error' }], eof: true, truncatedHead: false },
    { frames: [], eof: true, truncatedHead: true },
    {
      frames: [{ data: 'x'.repeat(16383) + '🌍' }],
      eof: true,
      truncatedHead: false,
    },
  ];
  const urls: string[] = [];
  const service = api(
    {
      fetch(url) {
        urls.push(url);
        return response(pages.shift());
      },
    },
    'key'
  );
  const logs = () => service.output(base, 'cmd');
  assert.deepEqual(logs(), { output: '42\nerror', truncated: false });
  assert.match(urls[1], /cursor=next/);
  assert.deepEqual(logs(), { output: '', truncated: true });
  assert.deepEqual(logs(), { output: 'x'.repeat(16383), truncated: true });
});

test('create an isolated sandbox with a fixed lifetime and request key', () => {
  let body;
  const service = api(
    {
      fetch(_url, options) {
        body = JSON.parse(options!.body!);
        return response({ id: 'sandbox' }, 201);
      },
    },
    'key'
  );
  assert.equal(
    service.create('test', { request: 'test' }, 'daytona-base', 10),
    'sandbox'
  );
  assert.deepEqual(body, {
    name: 'test',
    labels: { request: 'test' },
    image: 'daytona-base',
    idempotency_key: 'test',
    persistent: false,
    lifecycle_policy: { timeout_seconds: 600, on_timeout: 'delete' },
    network_policy: { block_all: true },
    wait_seconds: 0,
  });
});

test('provider errors exclude credentials and response text', () => {
  const http: Http = { fetch: () => response({ message: 'secret' }, 429) };
  assert.throws(() => api(http, 'private-key').sandbox('id'), {
    message: 'daytona.http_429',
  });
});

test('only the trusted Daytona proxy can receive the credential', () => {
  const service = api({ fetch: () => assert.fail('unexpected HTTP') }, 'key');
  for (const url of [
    'https://example.com/toolbox',
    'http://proxy.ric-1.us-east.daytona.app/toolbox',
    'https://proxy.ric-1.us-east.daytona.app.example.org/toolbox',
    'https://proxy.ric-1.us-east.daytona.app/other',
  ]) {
    assert.throws(
      () =>
        service.toolbox({
          id: 'id',
          toolboxProxyUrl: url,
          state: 'running',
          labels: {},
        }),
      /daytona.untrusted_toolbox/
    );
  }
});

test('Python source reaches the interpreter as a single argument', () => {
  let body;
  const code = 'print(\'$HOME\', "hello")';
  const service = api(
    {
      fetch(_url, opts) {
        body = JSON.parse(opts!.body!);
        return response({ id: 'p', tag: 'exec', state: 'running' });
      },
    },
    'key'
  );
  service.submit(base, 'exec', code, true, 1500);
  assert.deepEqual(body, {
    kind: 'exec',
    argv: ['python3', '-c', code],
    tag: 'exec',
    timeoutMs: 1500,
    keepLogs: 'until_cleanup',
  });
});
