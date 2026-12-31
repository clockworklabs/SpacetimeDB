import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { createInterface } from 'node:readline';
import { setTimeout as sleep } from 'node:timers/promises';
import {
  SANDBOX,
  removeContainer,
  startTransport,
} from './client_transport.mjs';

// Tells the scorer that the check itself broke, so the answer gets no score.
const HARNESS_FAILED = 70;
let harnessFailed = false;
process.on('exit', () => {
  if (harnessFailed) process.exitCode = HARNESS_FAILED;
});
async function harnessStep(step) {
  try {
    return await step();
  } catch (error) {
    harnessFailed = true;
    throw error;
  }
}

const [host, database, language, outputDirectory] = process.argv.slice(2);
assert.ok(['typescript', 'csharp', 'rust'].includes(language));
const [image, ...program] = {
  typescript: ['node:22-bookworm-slim', 'node', '/app/client.cjs'],
  csharp: [
    'mcr.microsoft.com/dotnet/runtime:10.0',
    'dotnet',
    '/app/client.dll',
  ],
  rust: [
    'llm-eval-rust',
    'sh',
    '-ec',
    'rustc --edition=2024 -L dependency="$DEPS" --extern spacetimedb_sdk=$(echo "$DEPS"/libspacetimedb_sdk-*.rlib) --extern serde_json=$(echo "$DEPS"/libserde_json-*.rlib) main.rs -o /tmp/client && exec /tmp/client',
  ],
}[language];
let token;
function post(path, body) {
  return harnessStep(async () => {
    const response = await fetch(host + path, {
      method: 'POST',
      headers: {
        ...(token && { Authorization: `Bearer ${token}` }),
        'Content-Type': 'application/json',
      },
      body,
      signal: AbortSignal.timeout(10000),
    });
    const text = await response.text();
    assert.ok(response.ok, text);
    return text;
  });
}
({ token } = JSON.parse(await post('/v1/identity')));
const containerName = `llm-client-${randomUUID()}`;
const transport = await harnessStep(() => startTransport(host, database));
// Only the client project enters the container. No checkout, keys, host environment,
// Docker socket, or writable host mount is available to generated code.
const child = spawn(
  'docker',
  [
    'run',
    ...SANDBOX,
    '-i',
    '--name',
    containerName,
    '--pids-limit=128',
    '--memory=1g',
    '--cpus=2',
    '--tmpfs=/tmp:rw,exec,nosuid,size=512m',
    `--network=container:${transport.name}`,
    '--mount',
    `type=bind,source=${outputDirectory},target=/app,readonly`,
    '--workdir=/app',
    image,
    // The container also expires if the outer scorer is killed before its finally block.
    'timeout',
    '--kill-after=5',
    '150',
    'sh',
    '-ec',
    'echo CLIENT_STARTED; exec "$@"',
    'sh',
    ...program,
  ],
  { stdio: ['pipe', 'pipe', 'pipe'] }
);
let failure;
let nextId = 0;
const pending = new Map();
child.on('error', error => {
  harnessFailed = true;
  failure = error;
});
let started = false;
child.stdout.once('data', () => {
  started = true;
});
child.on('close', (code, signal) => {
  // Docker exits with 125 when it cannot start the container, but so can the client.
  if (code === 125 && !started) harnessFailed = true;
  failure ??= new Error(`client exited: ${code ?? signal}`);
});
child.stdin.on('error', error => {
  failure ??= error;
});
let outputBytes = 0;
for (const stream of [child.stdout, child.stderr]) {
  stream.on('data', chunk => {
    outputBytes += chunk.length;
    if (outputBytes > 1024 * 1024) {
      failure = new Error('client output exceeded 1 MiB');
      child.stdout.destroy();
      child.stderr.destroy();
      child.kill();
    }
  });
}
child.stderr.pipe(process.stderr);
createInterface({ input: child.stdout }).on('line', line => {
  if (!line.startsWith('EVAL:')) {
    console.log(line);
    return;
  }
  try {
    const reply = JSON.parse(line.slice(5));
    const callback = pending.get(reply.id);
    if (callback) {
      pending.delete(reply.id);
      callback(reply);
    }
  } catch (error) {
    failure = error;
  }
});
async function rpc(command, extra = {}) {
  await harnessStep(() => transport.check());
  if (failure) throw failure;
  const id = ++nextId;
  let timer;
  try {
    const response = await Promise.race([
      new Promise(resolve => {
        pending.set(id, resolve);
        child.stdin.write(JSON.stringify({ id, command, ...extra }) + '\n');
      }),
      new Promise((_, reject) => {
        timer = setTimeout(
          () => reject(failure ?? new Error(`client RPC timeout: ${command}`)),
          command === 'start' && language === 'rust' ? 45000 : 10000
        );
      }),
    ]);
    assert.equal(response.error, undefined, response.error);
    return response;
  } finally {
    clearTimeout(timer);
    pending.delete(id);
  }
}
async function until(predicate) {
  const deadline = Date.now() + 20000;
  let state;
  do {
    state = await rpc('snapshot');
    if (predicate(state)) return state;
    await sleep(50);
  } while (Date.now() < deadline);
  throw new Error(`client state timeout: ${JSON.stringify(state)}`);
}
// Connected, but the subscription has not applied, so data is not ready.
async function assertNotReadyBeforeApply(connect) {
  transport.holdAfterFirstFrame(true);
  await connect();
  const deadline = Date.now() + 20000;
  while (!transport.receivedFirstFrame()) {
    await harnessStep(() => transport.check());
    assert.ok(Date.now() < deadline, 'client did not connect');
    await sleep(50);
  }
  await sleep(1500);
  const applying = await rpc('snapshot');
  assert.equal(applying.ready, false, 'ready before the subscription applied');
  transport.holdAfterFirstFrame(false);
}
async function serverValue() {
  const result = await post(
    `/v1/database/${database}/sql`,
    'SELECT value FROM counter'
  );
  return JSON.parse(result)[0].rows[0][0];
}
async function addOnServer(delta) {
  await post(`/v1/database/${database}/call/add`, JSON.stringify([delta]));
}
try {
  await assertNotReadyBeforeApply(() =>
    rpc('start', { uri: transport.uri, database })
  );
  const initial = await until(s => s.ready && s.value === 0);
  assert.ok(initial.identity, 'client identity missing');
  assert.equal(initial.outcome, 'idle', 'no call has been made yet');
  await rpc('add', { delta: 3 });
  const first = await until(s => s.outcome === 'committed' && s.value === 3);
  assert.equal(first.changes, 1);

  // Let the reducer commit, but do not deliver its result or cache update.
  transport.hideReplies(true);
  const sent = await rpc('add', { delta: 5 });
  assert.equal(sent.outcome, 'pending', 'no reply can have arrived yet');
  const deadline = Date.now() + 10000;
  while ((await serverValue()) !== 8) {
    assert.ok(
      Date.now() < deadline,
      'pending reducer did not reach the server'
    );
    await sleep(50);
  }
  transport.setOnline(false);
  const offline = await until(s => !s.ready && s.outcome === 'unknown');
  assert.equal(
    offline.value,
    3,
    'cached value must remain readable while disconnected'
  );
  assert.equal(offline.changes, 1);
  await addOnServer(7);
  transport.hideReplies(false);
  transport.setOnline(true);
  const recovered = await until(s => s.ready && s.value === 15);
  assert.equal(
    recovered.identity,
    initial.identity,
    'reconnect changed identity'
  );
  assert.equal(
    recovered.outcome,
    'unknown',
    'reconnect must not turn uncertainty into success'
  );
  assert.equal(
    recovered.changes,
    2,
    'subscription replay must produce one net cache update'
  );
  assert.equal(
    await serverValue(),
    15,
    'unknown non-idempotent call was retried'
  );
  await rpc('add', { delta: 2 });
  const last = await until(s => s.outcome === 'committed' && s.value === 17);
  assert.equal(
    last.changes,
    3,
    'callbacks or subscriptions were registered twice'
  );
  await rpc('add', { delta: 0 });
  const failed = await until(s => s.outcome === 'failed');
  assert.equal(failed.value, 17, 'a failed call must not change the value');
  assert.equal(failed.changes, 3, 'a failed call must not count as a change');
  await rpc('add', { delta: 1 });
  await until(s => s.outcome === 'committed' && s.value === 18);

  // With no call in flight, an outage must not change the last outcome.
  transport.setOnline(false);
  const down = await until(s => !s.ready);
  assert.equal(
    down.outcome,
    'committed',
    'no call was in flight during this outage'
  );

  await assertNotReadyBeforeApply(() => transport.setOnline(true));
  const back = await until(s => s.ready && s.value === 18);
  assert.equal(back.changes, 4, 'an empty replay must not count as a change');

  await rpc('stop');
  await addOnServer(11);
  await sleep(1500);
  const stopped = await rpc('snapshot');
  assert.equal(stopped.ready, false);
  assert.equal(stopped.changes, 4, 'stopped client kept receiving updates');
  const closing = Date.now() + 10000;
  while (transport.openSockets() > 0 && Date.now() < closing) await sleep(50);
  assert.equal(transport.openSockets(), 0, 'stop must close the connection');
  console.log('CLIENT_RECOVERY_OK');
} catch (error) {
  // Blame the answer only if the relay and the server still work.
  await harnessStep(() => transport.check());
  await serverValue();
  throw error;
} finally {
  try {
    removeContainer(containerName);
  } catch (error) {
    console.error(error.message);
    harnessFailed = true;
  }
  child.kill();
  await harnessStep(() => transport.close());
}
