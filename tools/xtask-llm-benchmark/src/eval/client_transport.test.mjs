import test from 'node:test';
import assert from 'node:assert/strict';
import http from 'node:http';
import { createHash } from 'node:crypto';
import { spawn } from 'node:child_process';
import { chmodSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { SANDBOX, startTransport } from './client_transport.mjs';

test('isolated client can upgrade only its own database WebSocket', async () => {
  const requests = [];
  const server = http.createServer((request, response) => {
    requests.push(request.url);
    if (
      request.url === '/v1/identity/websocket-token' &&
      request.method === 'POST'
    ) {
      assert.equal(request.headers.authorization, 'Bearer test');
      assert.equal(request.headers['content-length'], '0');
      response.end(JSON.stringify({ token: 'short-lived-test-token' }));
      return;
    }
    response.writeHead(403);
    response.end();
  });
  server.on('upgrade', (request, socket) => {
    requests.push(request.url);
    const accept = createHash('sha1')
      .update(
        request.headers['sec-websocket-key'] +
          '258EAFA5-E914-47DA-95CA-C5AB0DC85B11'
      )
      .digest('base64');
    socket.write(
      `HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`
    );
    socket.on('data', () => socket.destroy());
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  let transport;
  try {
    transport = await startTransport(
      `http://127.0.0.1:${server.address().port}`,
      'task-a'
    );
    const source = `
      const assert = require('node:assert/strict');
      const net = require('node:net');
      const fs = require('node:fs');
      assert.deepEqual(fs.readdirSync('/sys/class/net'), ['lo']);
      assert.equal(fs.readFileSync('/proc/net/route', 'utf8').trim().split('\\n').length, 1);
      const handshake = path => 'GET ' + path + ' HTTP/1.1\\r\\nHost: relay\\r\\nConnection: Upgrade\\r\\nUpgrade: websocket\\r\\nSec-WebSocket-Version: 13\\r\\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\\r\\n\\r\\n';
      const rejectRequest = request => new Promise((resolve, reject) => {
        const socket = net.connect(8080, '127.0.0.1', () => socket.write(request));
        let reply = '';
        socket.on('data', data => { reply += data; });
        socket.on('error', reject);
        socket.on('close', () => {
          try { assert.ok(!reply.includes('101 Switching Protocols'), reply); resolve(); }
          catch (error) { reject(error); }
        });
        socket.setTimeout(5000, () => { socket.destroy(); reject(new Error('rejection timeout')); });
      });
      (async () => {
        await rejectRequest('POST /v1/database/task-b/call/add HTTP/1.1\\r\\nHost: relay\\r\\nContent-Length: 3\\r\\n\\r\\n[1]');
        await rejectRequest(handshake('/v1/database/task-b/subscribe'));
        await rejectRequest(handshake('/v1/database/task-a/sql'));
        await rejectRequest(handshake('/v1/database/task-a/subscribe') + 'GET /v1/database/task-b/subscribe HTTP/1.1\\r\\nHost: relay\\r\\n\\r\\n');
        await rejectRequest('POST /v1/identity/websocket-token HTTP/1.1\\r\\nHost: relay\\r\\nAuthorization: Bearer test\\r\\nContent-Length: 3\\r\\n\\r\\n[1]');
        const token = await fetch('http://127.0.0.1:8080/v1/identity/websocket-token', {
          method: 'POST', headers: { Authorization: 'Bearer test' },
        });
        assert.equal(token.status, 200);
        assert.deepEqual(await token.json(), { token: 'short-lived-test-token' });
        await new Promise((resolve, reject) => {
          const ws = new WebSocket('ws://127.0.0.1:8080/v1/database/task-a/subscribe');
          ws.onopen = () => { ws.close(); resolve(); };
          ws.onerror = reject;
        });
        await new Promise((resolve, reject) => {
          const outside = net.connect(80, '1.1.1.1');
          outside.on('connect', () => reject(new Error('external network reachable')));
          outside.on('error', error => {
            try { assert.equal(error.code, 'ENETUNREACH'); resolve(); }
            catch (error) { reject(error); }
          });
          outside.setTimeout(5000, () => { outside.destroy(); reject(new Error('isolation timeout')); });
        });
      })().catch(error => { console.error(error); process.exitCode = 1; });
    `;
    const child = spawn(
      'docker',
      [
        'run',
        ...SANDBOX,
        `--network=container:${transport.name}`,
        'node:22-bookworm-slim',
        'timeout',
        '--kill-after=1',
        '10',
        'node',
        '-e',
        source,
      ],
      { stdio: 'inherit' }
    );
    const code = await new Promise((resolve, reject) => {
      child.once('error', reject);
      child.once('exit', resolve);
    });
    assert.equal(code, 0);
    assert.deepEqual(requests, [
      '/v1/identity/websocket-token',
      '/v1/database/task-a/subscribe',
    ]);
  } finally {
    try {
      transport?.close();
    } finally {
      await new Promise(resolve => server.close(resolve));
    }
  }
});

async function harnessExitCode(respond, client) {
  const server = http.createServer(respond);
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  const project = mkdtempSync(join(tmpdir(), 'llm-client-'));
  try {
    chmodSync(project, 0o755);
    writeFileSync(join(project, 'client.cjs'), client);
    const harness = spawn(
      process.execPath,
      [
        fileURLToPath(new URL('./client_harness.mjs', import.meta.url)),
        `http://127.0.0.1:${server.address().port}`,
        'task-a',
        'typescript',
        project,
      ],
      { stdio: 'ignore' }
    );
    return await new Promise((resolve, reject) => {
      harness.once('error', reject);
      harness.once('exit', resolve);
    });
  } finally {
    rmSync(project, { recursive: true, force: true });
    server.closeAllConnections();
    await new Promise(resolve => server.close(resolve));
  }
}

test('a broken server is a harness failure', async () => {
  const code = await harnessExitCode((request, response) => {
    response.writeHead(500);
    response.end();
  }, '');
  assert.equal(code, 70);
});

test('a server that breaks during the check is a harness failure', async () => {
  const code = await harnessExitCode((request, response) => {
    if (request.url !== '/v1/identity') response.writeHead(500);
    response.end('{"token":"test"}');
  }, 'process.exit(1)');
  assert.equal(code, 70);
});

test('a client that exits with the status Docker uses is a wrong answer', async () => {
  const code = await harnessExitCode((request, response) => {
    response.end(
      request.url === '/v1/identity' ? '{"token":"test"}' : '[{"rows":[[0]]}]'
    );
  }, 'process.exit(125)');
  assert.equal(code, 1);
});

test('a first frame split across TCP chunks arrives whole before replies are held', async () => {
  const text = value => {
    const payload = Buffer.from(value);
    const header =
      payload.length < 126
        ? Buffer.from([0x81, payload.length])
        : Buffer.from([0x81, 126, payload.length >> 8, payload.length & 0xff]);
    return Buffer.concat([header, payload]);
  };
  const server = http.createServer();
  let upstream;
  server.on('upgrade', async (request, socket) => {
    upstream = socket;
    socket.on('error', () => {});
    socket.setNoDelay(true);
    const accept = createHash('sha1')
      .update(
        request.headers['sec-websocket-key'] +
          '258EAFA5-E914-47DA-95CA-C5AB0DC85B11'
      )
      .digest('base64');
    const first = text('first'.padEnd(200, '.'));
    const chunks = [
      Buffer.concat([
        Buffer.from(
          `HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`
        ),
        first.subarray(0, 1),
      ]),
      first.subarray(1, 3),
      first.subarray(3, 50),
      Buffer.concat([first.subarray(50), text('second')]),
    ];
    for (const chunk of chunks) {
      socket.write(chunk);
      await sleep(50);
    }
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  let transport;
  let child;
  try {
    transport = await startTransport(
      `http://127.0.0.1:${server.address().port}`,
      'task-a'
    );
    transport.holdAfterFirstFrame(true);
    const source = `
      const ws = new WebSocket('ws://127.0.0.1:8080/v1/database/task-a/subscribe');
      ws.onmessage = event => {
        console.log(event.data.replaceAll('.', ''));
        if (event.data === 'second') process.exit(0);
      };
      ws.onerror = () => process.exit(1);
    `;
    child = spawn(
      'docker',
      [
        'run',
        ...SANDBOX,
        `--network=container:${transport.name}`,
        'node:22-bookworm-slim',
        'timeout',
        '--kill-after=1',
        '10',
        'node',
        '-e',
        source,
      ],
      { stdio: ['ignore', 'pipe', 'inherit'] }
    );
    let output = '';
    child.stdout.on('data', data => {
      output += data;
    });
    const exited = new Promise((resolve, reject) => {
      child.once('error', reject);
      child.once('close', resolve);
    });
    const deadline = Date.now() + 10000;
    while (output === '' && Date.now() < deadline) await sleep(20);
    await sleep(300);
    assert.equal(output, 'first\n');
    assert.ok(transport.receivedFirstFrame());
    transport.holdAfterFirstFrame(false);
    assert.equal(await exited, 0);
    assert.equal(output, 'first\nsecond\n');
  } finally {
    child?.kill();
    try {
      transport?.close();
    } finally {
      upstream?.destroy();
      await new Promise(resolve => server.close(resolve));
    }
  }
});
