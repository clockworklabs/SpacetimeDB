import assert from 'node:assert/strict';
import test from 'node:test';
import { tmpdir } from 'node:os';
import { mkdtempSync, rmSync } from 'node:fs';
import { join } from 'node:path';
import { createBackendLease, publicBackendLease, readBackendLease, validateBackendLease, writeBackendLease } from '../src/runtime/backend-lease.js';
import { attemptBrowserLaunchOptions } from '../container/browser-pipe.js';

import { attemptNetworkRules, recordAttemptCreation, dockerHostGatewayArguments, dockerHostServiceAddress,
  installAttemptFirewall, createAttemptNetwork, createAttemptContainer, createAttemptService,
  setAttemptFirewallMode, startAttemptContainer } from '../src/runtime/docker-network.js';

test('only the authenticated owned browser uses its private shared memory', () => {
  const root = mkdtempSync(join(tmpdir(), 'browser-shm-'));
  const saved = { lease: process.env.STACK_BENCH_LEASE,
    token: process.env.STACK_BENCH_LEASE_TOKEN, appliance: process.env.STACK_BENCH_APPLIANCE };
  try {
    delete process.env.STACK_BENCH_LEASE;
    delete process.env.STACK_BENCH_APPLIANCE;
    assert.deepEqual(attemptBrowserLaunchOptions(), {});
    const lease = createBackendLease({ backend: 'postgres', track: 'ecommerce', runIndex: 0,
      runId: 'browser-shm', database: 'browser_shm' });
    const anchor = 'b'.repeat(64);
    lease.resources.container = { name: 'anchor', id: anchor, owned: true };
    lease.resources.network = { name: 'attempt', id: 'c'.repeat(64), namespaceContainerId: anchor,
      hostAddresses: ['172.20.0.1'], services: [], firewallSha256: null, firewallInstalledAt: null };
    lease.resources.browserContainer = { name: 'browser', id: 'a'.repeat(64), owned: true,
      image: `sha256:${'d'.repeat(64)}`, networkMode: `container:${anchor}` };
    process.env.STACK_BENCH_LEASE = join(root, 'lease.json');
    process.env.STACK_BENCH_LEASE_TOKEN = lease.ownershipToken;
    writeBackendLease(process.env.STACK_BENCH_LEASE, lease);
    const options = attemptBrowserLaunchOptions();
    assert.match(options.executablePath ?? '', /browser-pipe\.js$/);
    assert.deepEqual(options.ignoreDefaultArgs, ['--disable-dev-shm-usage']);
    process.env.STACK_BENCH_LEASE_TOKEN = 'wrong-token';
    assert.throws(() => attemptBrowserLaunchOptions(), /token/);
  } finally {
    for (const [key, value] of Object.entries({ STACK_BENCH_LEASE: saved.lease,
      STACK_BENCH_LEASE_TOKEN: saved.token, STACK_BENCH_APPLIANCE: saved.appliance })) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
    rmSync(root, { recursive: true, force: true });
  }
});

test('attempt cache attachment preserves the shared gateway and binds only its exact service address', () => {
  const root = mkdtempSync(join(tmpdir(), 'cache-attachment-'));
  const image = process.env.STACK_BENCH_CONTROLLER_IMAGE_ID;
  process.env.STACK_BENCH_CONTROLLER_IMAGE_ID = `sha256:${'f'.repeat(64)}`;
  try {
    const lease = createBackendLease({ backend: 'postgres', track: 'ecommerce', runIndex: 0,
      runId: 'cache-attachment', database: 'cache_attachment' });
    const network = 'a'.repeat(64), cache = 'b'.repeat(64), anchor = 'c'.repeat(64);
    lease.resources.container = { name: 'anchor', id: anchor, owned: true };
    lease.resources.network = { name: 'attempt', id: network, namespaceContainerId: anchor,
      hostAddresses: ['172.20.0.1'], services: [], firewallSha256: null, firewallInstalledAt: null };
    const path = join(root, 'lease.json');
    writeBackendLease(path, lease);
    const commands: string[][] = [];
    const active = installAttemptFirewall(path, lease, (args, input) => {
      commands.push(args);
      if (args[0] === 'inspect') return args[2] === '{{.Id}}' ? cache : JSON.stringify({
        original: { NetworkID: 'd'.repeat(64), IPAddress: '172.31.0.4', GwPriority: 0 },
        attempt: { NetworkID: network, IPAddress: '172.20.0.3', GwPriority: -1 },
      });
      if (args[0] === 'run') assert.match(input ?? '', /ip daddr 172\.20\.0\.3 tcp dport 4873 accept/);
      return '';
    });
    assert.deepEqual(commands.filter(args => args[0] === 'network'),
      [['network', 'connect', '--gw-priority', '-1', network, cache]]);
    assert.equal(active.resources.network?.cacheContainerId, cache);
    assert.deepEqual(active.resources.network?.services, [{ address: '172.20.0.3', port: 4873 }]);
    // Installs reach the cache by name without a lookup.
    assert.deepEqual(commands.find(args => args[0] === 'exec')?.slice(0, 4), ['exec', '--user', '0:0', anchor]);
    const hosts = commands.find(args => args[0] === 'exec')?.slice(8);
    assert.equal(hosts?.[0], '172.20.0.3 stack-bench-npm-cache');
    assert.ok(hosts?.includes('192.0.2.1 cdn.jsdelivr.net'), 'mirror names resolve to a rejected address');

    // Each mode replaces the table in one transaction, and the run's authority is released after.
    const inputs: string[] = [];
    const graded = setAttemptFirewallMode(path, active, 'grading', (args, input) => {
      if (args[0] === 'run') inputs.push(input ?? '');
      return '';
    });
    assert.match(inputs[0] ?? '', /^table inet stack_bench\ndelete table inet stack_bench\ntable inet stack_bench \{/);
    assert.equal(graded.resources.creationIntents?.firewall, undefined);
    assert.notEqual(graded.resources.network?.firewallSha256, active.resources.network?.firewallSha256);
    setAttemptFirewallMode(path, graded, 'coding', (args, input) => {
      if (args[0] === 'run') inputs.push(input ?? '');
      return '';
    });
    assert.equal(inputs.length, 2);
  } finally {
    if (image === undefined) delete process.env.STACK_BENCH_CONTROLLER_IMAGE_ID;
    else process.env.STACK_BENCH_CONTROLLER_IMAGE_ID = image;
    rmSync(root, { recursive: true, force: true });
  }
});

test('lease binds sidecars to the exact backend namespace and excludes creation authority from evidence', () => {
  const lease = createBackendLease({ backend: 'spacetime', track: 'ecommerce', runIndex: 0, runId: 'network-proof',
    serverUri: 'http://127.0.0.1:3210', module: 'proof', dataDir: tmpdir() });
  const anchor = 'a'.repeat(64);
  lease.resources.container = { name: 'anchor', id: anchor, owned: true };
  lease.resources.network = { name: 'attempt', id: 'b'.repeat(64), namespaceContainerId: anchor,
    hostAddresses: ['172.20.0.1'], services: [], firewallSha256: null, firewallInstalledAt: null };
  lease.resources.browserContainer = { name: 'browser', id: 'c'.repeat(64), image: `sha256:${'d'.repeat(64)}`,
    owned: true, networkMode: `container:${anchor}` };
  lease.resources.creationIntents = { browser: { name: 'browser', creationToken: 'e'.repeat(32) } };
  assert.equal(validateBackendLease(lease), lease);
  assert.equal('creationIntents' in publicBackendLease(lease).resources, false);
  assert.equal(lease.resources.creationIntents.browser?.creationToken, 'e'.repeat(32));
  lease.resources.browserContainer.networkMode = `container:${'f'.repeat(64)}`;
  assert.throws(() => validateBackendLease(lease), /outside the leased network namespace/);
});

test('coding reaches the public web except GitHub; grading reaches only the attempt', () => {
  const input = { services: [{ address: '172.20.0.3', port: 4873 }], hostAddresses: ['172.20.0.1'] };
  const coding = attemptNetworkRules(input);
  assert.match(coding, /ip daddr \{[^}]*140\.82\.112\.0\/20[^}]*\} reject\n {4}meta nfproto ipv4 tcp dport \{ 80, 443 \} accept/);
  const grading = attemptNetworkRules({ ...input, mode: 'grading' });
  assert.doesNotMatch(grading, /dport \{ 80, 443 \}/);
  assert.doesNotMatch(grading, /ct state established/);
  // Replies to the grader's connections pass; lookups through Docker's resolver do not.
  assert.match(grading, /ct direction reply accept\n {4}ip daddr 127\.0\.0\.11 reject\n {4}oifname "lo" accept/);
  assert.match(grading, /ip daddr 172\.20\.0\.3 tcp dport 4873 accept\n {4}reject\n/);
});

test('attempt firewall limits private services to their port and rejects unsafe rule inputs', () => {
  attemptNetworkRules({ services: [{ address: '172.20.0.3', port: 5432 }],
    hostAddresses: ['172.20.0.1', '203.1.2.3'] });
  assert.throws(() => attemptNetworkRules({ services: [], hostAddresses: [] }), /host addresses/);
  assert.throws(() => attemptNetworkRules({ services: [{ address: '172.20.0.1', port: 5432 }],
    hostAddresses: ['172.20.0.1'] }), /cannot be a host/);
  for (const address of ['backend', '127.0.0.1; accept', '::1']) {
    assert.throws(() => attemptNetworkRules({ services: [], hostAddresses: [address] }), /literal IPv4/);
  }
  assert.throws(() => attemptNetworkRules({ services: [{ address: '172.20.0.3', port: 0 }],
    hostAddresses: ['172.20.0.1'] }), /port is invalid/);
});

test('host services use the address reachable from the selected network namespace', () => {
  for (const [mode, address, gateway] of [
    ['bridge', 'host.docker.internal', ['--add-host', 'host.docker.internal:host-gateway']],
    ['host', '127.0.0.1', []],
    [`container:${'a'.repeat(64)}`, '127.0.0.1', []],
  ] as const) {
    assert.equal(dockerHostServiceAddress(mode), address);
    assert.deepEqual(dockerHostGatewayArguments(mode), gateway);
  }
  assert.throws(() => dockerHostServiceAddress('ambient'), /unsupported Docker network mode/);
  assert.throws(() => dockerHostGatewayArguments('ambient'), /unsupported Docker network mode/);
});

test('attempt subnets avoid host routes and Docker IPAM, and retry only overlap races', () => {
  const header = 'Iface Destination Gateway Flags RefCnt Use Metric Mask MTU Window IRTT';
  for (const mode of ['race', 'host-route', 'exhausted', 'daemon-error', 'removed-network', 'inspect-error', 'inspect-timeout'] as const) {
    const root = mkdtempSync(join(tmpdir(), 'attempt-subnet-'));
    try {
      const lease = createBackendLease({ backend: 'postgres', track: 'ecommerce', runIndex: 0,
        runId: `subnet-${mode}`, database: 'subnet_test' });
      const path = join(root, 'lease.json');
      writeBackendLease(path, lease);
      const attempts: string[][] = [];
      const route = mode === 'host-route' ? 'eth0 0000000A 00000000 0001 0 0 0 00FFFFFF 0 0 0'
        : 'eth0 00000000 0100000A 0003 0 0 0 00000000 0 0 0';
      const reserved = mode === 'exhausted' ? ['10.0.0.0/8', '172.16.0.0/12', '192.168.0.0/16']
        : [mode === 'host-route' ? '10.0.1.0/29' : '10.0.0.0/29', 'fd00::/64'];
      const id = 'b'.repeat(64);
      const docker = (args: string[]) => {
        if (args[1] === 'ls') return 'existing removed';
        if (args[1] === 'inspect') {
          const output = JSON.stringify([{ IPAM: { Config:
          args[2] === id ? [{ Subnet: attempts.at(-1)![5], Gateway: '10.0.0.17' }]
            : reserved.map(Subnet => ({ Subnet })) } }]);
          if (args[2] !== id && ['removed-network', 'inspect-error', 'inspect-timeout'].includes(mode)) {
            throw Object.assign(new Error('inspect failed'), { stdout: output,
              status: mode === 'inspect-timeout' ? null : 1, signal: mode === 'inspect-timeout' ? 'SIGTERM' : null, stderr:
              `Error response from daemon: network removed not found\n${mode === 'inspect-error' ? 'permission denied\n' : ''}` });
          }
          return output;
        }
        assert.equal(args[1], 'create');
        attempts.push(args);
        if (mode === 'daemon-error') throw Object.assign(new Error('permission denied'), { stderr: 'permission denied' });
        if (mode === 'race' && attempts.length === 1) {
          throw Object.assign(new Error('overlap'), { stderr: 'Error response from daemon: Pool overlaps with other one on this address space' });
        }
        return id;
      };
      const create = () => createAttemptNetwork(path, lease, docker, `${header}\n${route}\n`);
      if (mode === 'exhausted') {
        assert.throws(create, /No unused private IPv4/);
        assert.equal(attempts.length, 0);
      } else if (mode === 'inspect-error' || mode === 'inspect-timeout') {
        assert.throws(create, /inspect failed/);
        assert.equal(attempts.length, 0, 'do not allocate after an unknown inspection error');
      } else if (mode === 'daemon-error') {
        assert.throws(create, /permission denied/);
        assert.equal(attempts.length, 1);
      } else {
        const updated = create();
        assert.equal(updated.resources.network?.id, id);
        assert.deepEqual(attempts.map(args => args[5]), mode === 'race'
          ? ['10.0.0.8/29', '10.0.0.16/29'] : mode === 'removed-network' ? ['10.0.0.8/29'] : ['10.0.1.8/29']);
        assert.ok(attempts.every(args => args[7]!.includes(updated.resources.creationIntents!.network!.creationToken)));
      }
    } finally { rmSync(root, { recursive: true, force: true }); }
  }
});

for (const kind of ['backend', 'browser'] as const) {
  test(`${kind} start failure retains sanitized Docker diagnostics before cleanup`, () => {
    const root = mkdtempSync(join(tmpdir(), 'container-start-failure-'));
    try {
      const lease = createBackendLease({ backend: 'postgres', track: 'ecommerce', runIndex: 0,
        runId: 'container-start-failure', database: 'container_start_failure' });
      const id = 'c'.repeat(64);
      const anchor = 'a'.repeat(64);
      lease.resources.container = { name: 'anchor', id: anchor, owned: true };
      lease.resources.network = { name: 'attempt', id: 'b'.repeat(64), namespaceContainerId: anchor,
        hostAddresses: [], services: [], firewallSha256: null, firewallInstalledAt: null };
      const path = join(root, 'lease.json');
      writeBackendLease(path, lease);
      const commands: string[][] = [];
      assert.throws(() => createAttemptContainer(path, lease, kind,
        `sha256:${'d'.repeat(64)}`, kind === 'backend' ? 'attempt' : `container:${anchor}`, [], args => {
          commands.push(args);
          if (args[0] === 'create') return id;
          if (args[0] === 'start') throw Object.assign(new Error('Command failed: docker start'),
            { status: 1, signal: null, stderr: Buffer.from('password="private value"'), stdout: '' });
          assert.deepEqual(args, ['inspect', '--format', '{{json .State}}', id]);
          return JSON.stringify({ Status: 'created', Error: 'OCI start failed: api_key="private key"',
            ExitCode: 128, OOMKilled: false });
        }), error => {
        const message = String(error);
        assert.match(message, /OCI start failed/);
        assert.match(message, /"status":1/);
        assert.match(message, /"exitCode":128/);
        assert.match(message, /"oomKilled":false/);
        assert.doesNotMatch(message, /private|value|key/);
        return true;
      });
      assert.equal(commands.filter(args => args[0] === 'start').length, 1, 'do not retry activation');
      const retained = readBackendLease(path);
      assert.equal((kind === 'backend' ? retained.resources.container : retained.resources.browserContainer)?.id, id);
    } finally { rmSync(root, { recursive: true, force: true }); }
  });

  test(`${kind} creation enforces its own memory cap without swap`, () => {
    const root = mkdtempSync(join(tmpdir(), 'container-limits-'));
    try {
      const lease = createBackendLease({ backend: 'postgres', track: 'ecommerce', runIndex: 0,
        runId: 'container-limits', database: 'container_limits' });
      const anchor = 'a'.repeat(64);
      lease.resources.container = { name: 'anchor', id: anchor, owned: true };
      lease.resources.network = { name: 'attempt', id: 'b'.repeat(64), namespaceContainerId: anchor,
        hostAddresses: ['172.20.0.1'], services: [], firewallSha256: null, firewallInstalledAt: null };
      const path = join(root, 'lease.json');
      writeBackendLease(path, lease);
      const commands: string[][] = [];
      createAttemptContainer(path, lease, kind, `sha256:${'d'.repeat(64)}`, `container:${anchor}`, [], args => {
        commands.push(args);
        if (args[0] === 'create') return 'c'.repeat(64);
        if (args[0] === 'inspect') return args[2] === '{{json .NetworkSettings.Networks}}' ? '{}' : '2026-09-10T00:00:00Z';
        return '';
      });
      const command = commands.find(args => args[0] === 'create')!;
      const memory = String((kind === 'browser' ? 4 : 2) * 1024 ** 3);
      assert.equal(command[command.indexOf('--memory') + 1], memory);
      assert.equal(command[command.indexOf('--memory-swap') + 1], memory);
      assert.equal(command[command.indexOf('--cpus') + 1], '1');
      assert.equal(command[command.indexOf('--pids-limit') + 1], kind === 'browser' ? '512' : '256');
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
}

test('a released lease cannot authorize new attempt resources', () => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-released-lease-'));
  try {
    const path = join(root, 'lease.json');
    const lease = createBackendLease({ runId: 'released-lease-test', backend: 'mongodb',
      track: 'ecommerce', runIndex: 0, database: 'app_ecom_run0',
      container: { name: 'stack-bench-mongodb', id: 'database-id' } });
    lease.state = 'released';
    writeBackendLease(path, lease);
    assert.throws(() => recordAttemptCreation(path, lease, 'broker'), /released/);
    assert.equal(readBackendLease(path, { token: lease.ownershipToken }).resources.creationIntents?.broker, undefined);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('a platform service joins the exact anchor namespace, capped, with its secrets outside the command line', () => {
  const root = mkdtempSync(join(tmpdir(), 'attempt-service-'));
  try {
    const lease = createBackendLease({ backend: 'supabase', track: 'ecommerce', runIndex: 0,
      runId: 'attempt-service', serverUri: 'http://127.0.0.1:13410', database: 'postgres' });
    const anchor = 'a'.repeat(64), id = 'c'.repeat(64);
    const path = join(root, 'lease.json');
    writeBackendLease(path, lease);
    assert.throws(() => createAttemptService(path, lease, 'auth', `sha256:${'d'.repeat(64)}`,
      { args: [], command: [], limits: { cpuCount: 1, memoryBytes: 1, pids: 1 } }), /no backend namespace/);
    lease.resources.container = { name: 'anchor', id: anchor, owned: true };
    lease.resources.network = { name: 'attempt', id: 'b'.repeat(64), namespaceContainerId: anchor,
      hostAddresses: ['172.20.0.1'], services: [], firewallSha256: null, firewallInstalledAt: null };
    writeBackendLease(path, lease);
    const calls: { args: string[]; environment?: Record<string, string> }[] = [];
    const docker = (args: string[], _input?: string, environment?: Record<string, string>) => {
      calls.push({ args, ...(environment ? { environment } : {}) });
      if (args[0] === 'create') return id;
      if (args[0] === 'start') throw Object.assign(new Error('Command failed: docker start'), { status: 1, signal: null,
        stderr: 'password="private value"', stdout: '' });
      return JSON.stringify({ Status: 'created', Error: 'OCI start failed', ExitCode: 128, OOMKilled: false });
    };
    const container = createAttemptService(path, lease, 'auth', `sha256:${'d'.repeat(64)}`, {
      args: ['-e', 'GOTRUE_API_PORT=9999', '-e', 'GOTRUE_JWT_SECRET'], command: ['auth'],
      limits: { cpuCount: 1, memoryBytes: 128 * 1024 ** 2, pids: 256 },
      environment: { GOTRUE_JWT_SECRET: 'private-jwt-secret' }, docker,
    });
    const create = calls[0]!;
    assert.equal(create.args[create.args.indexOf('--network') + 1], `container:${anchor}`);
    for (const flag of ['--init', 'no-new-privileges:true']) assert(create.args.includes(flag));
    assert.equal(create.args[create.args.indexOf('--cap-drop') + 1], 'ALL');
    assert.equal(create.args[create.args.indexOf('--memory') + 1], String(128 * 1024 ** 2));
    assert.equal(create.args[create.args.indexOf('--memory-swap') + 1], String(128 * 1024 ** 2));
    assert.equal(create.args[create.args.indexOf('--pids-limit') + 1], '256');
    assert.deepEqual(create.args.slice(-2), [`sha256:${'d'.repeat(64)}`, 'auth']);
    assert(!create.args.join(' ').includes('private-jwt-secret'));
    assert.deepEqual(create.environment, { GOTRUE_JWT_SECRET: 'private-jwt-secret' });
    const recorded = readBackendLease(path);
    assert.deepEqual(recorded.resources.serviceContainers?.auth, container);
    assert.equal(container.networkMode, `container:${anchor}`);
    assert.equal(create.args[create.args.indexOf('--name') + 1], recorded.resources.creationIntents?.['service-auth']?.name);
    assert.throws(() => startAttemptContainer(container.id, 'auth service', docker), error => {
      assert.match(String(error), /Docker could not start owned auth service container/);
      assert.match(String(error), /OCI start failed/);
      assert.doesNotMatch(String(error), /private value/);
      return true;
    });
    assert.throws(() => createAttemptService(path, recorded, 'auth', `sha256:${'d'.repeat(64)}`,
      { args: [], command: [], limits: { cpuCount: 1, memoryBytes: 1, pids: 1 }, docker }), /already has creation authority/);
  } finally { rmSync(root, { recursive: true, force: true }); }
});
