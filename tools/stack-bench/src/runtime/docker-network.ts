import type { TextCommandExecutor } from './command-executor.js';
import { isIPv4 } from 'node:net';
import { readFileSync } from 'node:fs';
import { execFileSync } from 'node:child_process';
import { createHash, randomBytes } from 'node:crypto';
import { networkInterfaces } from 'node:os';
import { readBackendLease, updateBackendLease } from './backend-lease.js';
import type { BackendCreationKind, BackendLease, BackendLeaseContainer } from './backend-lease.js';
import { BROWSER_CONTAINER_RESOURCE_LIMITS, SIDECAR_CONTAINER_RESOURCE_LIMITS } from '../composition/product-config.js';
import { ATTEMPT_CREATION_LABEL } from './container-identity.js';
import { redactCredentials } from '../evidence/diagnostic-sanitizer.js';
import { GITHUB_IPV4_RANGES, GITHUB_MIRROR_HOSTS } from './github-addresses.js';
export { ATTEMPT_CREATION_LABEL } from './container-identity.js';

// `environment` supplies values for `-e NAME` arguments, so they never enter the command line.
export function attemptDocker(args: string[], input?: string, environment?: Record<string, string>): string {
  return execFileSync('docker', args, { encoding: 'utf8', stdio: 'pipe', input,
    timeout: 30_000, windowsHide: true, ...(environment ? { env: { ...process.env, ...environment } } : {}) }).trim();
}

interface ContainerLimits { cpuCount: number; memoryBytes: number; pids: number }

export function attemptControllerImage(): string {
  const image = process.env.STACK_BENCH_CONTROLLER_IMAGE_ID;
  if (!image || !/^sha256:[a-f0-9]{64}$/.test(image)) {
    throw new Error('an immutable STACK_BENCH_CONTROLLER_IMAGE_ID is required');
  }
  return image;
}

export function recordAttemptCreation(leasePath: string, lease: BackendLease, kind: BackendCreationKind) {
  const intent = { name: `sb-${createHash('sha256').update(lease.runId).digest('hex').slice(0, 16)}-${kind}`,
    creationToken: randomBytes(16).toString('hex') };
  updateBackendLease(leasePath, { token: lease.ownershipToken }, next => {
    // Teardown never revisits a finished lease, so it cannot own anything new.
    if (['released', 'stopped', 'retained'].includes(next.state)) {
      throw new Error(`lease ${next.runId} is ${next.state} and cannot authorize a new ${kind}`);
    }
    if (next.resources.creationIntents?.[kind]) throw new Error(`${kind} already has creation authority; recover the attempt first`);
    (next.resources.creationIntents ??= {})[kind] = intent;
    return next;
  });
  return intent;
}

type AddressRange = readonly [number, number];

function ipv4Number(address: string): number {
  if (!isIPv4(address)) throw new Error(`invalid IPv4 network address: ${address}`);
  return address.split('.').reduce((value, octet) => value * 256 + Number(octet), 0);
}

function subnetRange(subnet: string): AddressRange {
  const [address, prefix] = subnet.split('/');
  const bits = Number(prefix);
  if (!address || prefix === undefined || !/^\d+$/.test(prefix) || bits < 0 || bits > 32) {
    throw new Error(`invalid IPv4 subnet: ${subnet}`);
  }
  const size = 2 ** (32 - bits);
  const start = Math.floor(ipv4Number(address) / size) * size;
  return [start, start + size - 1];
}

function hostRouteRanges(routes: string): AddressRange[] {
  // The Linux appliance runs in the Docker host's network namespace.
  const lines = routes.trim().split('\n');
  if (!lines.shift()?.includes('Destination')) throw new Error('cannot read Docker host IPv4 routes');
  return lines.filter(line => line.trim()).flatMap(line => {
    const fields = line.trim().split(/\s+/);
    const number = (hex: string | undefined) => {
      if (!hex || !/^[0-9a-f]{8}$/i.test(hex)) throw new Error('invalid Docker host IPv4 route');
      return Number.parseInt(hex.match(/../g)!.reverse().join(''), 16);
    };
    const destination = number(fields[1]), mask = number(fields[7]);
    if (!/^1*0*$/.test(mask.toString(2).padStart(32, '0'))) throw new Error('invalid Docker host route mask');
    if (mask === 0) return []; // The default route does not reserve the entire address space.
    const first = (destination & mask) >>> 0;
    return [[first, first + (0xffffffff - mask)] as AddressRange];
  });
}

function* attemptSubnets(reserved: readonly AddressRange[]): Generator<string> {
  // Six usable addresses cover the namespace anchor and package-cache endpoint.
  // Skip whole occupied ranges rather than probing every address in a large LAN.
  for (const block of ['10.0.0.0/8', '172.16.0.0/12', '192.168.0.0/16']) {
    const [first, last] = subnetRange(block);
    for (let candidate = first; candidate + 7 <= last;) {
      const conflict = reserved.find(([start, end]) => candidate <= end && candidate + 7 >= start);
      if (conflict) { candidate = Math.floor(conflict[1] / 8 + 1) * 8; continue; }
      const address = [24, 16, 8, 0].map(shift => (candidate >>> shift) & 255).join('.');
      yield `${address}/29`;
      candidate += 8;
    }
  }
}

export function createAttemptNetwork(leasePath: string, lease: BackendLease,
  docker: typeof attemptDocker = attemptDocker,
  routes: string = readFileSync('/proc/net/route', 'utf8')): BackendLease {
  const reserved = hostRouteRanges(routes);
  const networks = docker(['network', 'ls', '--quiet']).split(/\s+/).filter(Boolean);
  if (networks.length) {
    let output: string;
    try { output = docker(['network', 'inspect', ...networks]); }
    catch (error) {
      // Other attempts can remove networks after listing. Docker still returns
      // the surviving networks on stdout; IPAM handles new allocation races.
      if (!error || typeof error !== 'object' || !('stderr' in error) || !('stdout' in error)
        || !('status' in error) || error.status !== 1 || !('signal' in error) || error.signal !== null
        || !String(error.stderr).trim().split(/\r?\n/).every(line => {
          const missing = /^Error response from daemon: network (\S+) not found$/.exec(line);
          return missing && networks.includes(missing[1]!);
        })) throw error;
      output = String(error.stdout);
    }
    const inspected = JSON.parse(output);
    for (const network of inspected) {
      for (const config of network.IPAM?.Config ?? []) {
        if (config.Subnet && !config.Subnet.includes(':')) reserved.push(subnetRange(config.Subnet));
      }
    }
  }
  const intent = recordAttemptCreation(leasePath, lease, 'network');
  let id: string | undefined;
  for (const subnet of attemptSubnets(reserved)) {
    try {
      id = docker(['network', 'create', '--driver', 'bridge', '--subnet', subnet,
        '--label', `${ATTEMPT_CREATION_LABEL}=${intent.creationToken}`, intent.name]);
      break;
    } catch (error) {
      // Docker IPAM is the atomic authority when other attempts allocate concurrently.
      const stderr = error && typeof error === 'object' && 'stderr' in error ? String(error.stderr) : '';
      if (!/Pool overlaps with other one on this address space/i.test(stderr)) throw error;
    }
  }
  if (!id) throw new Error('No unused private IPv4 /29 subnet remains for this attempt; Docker networks or host routes occupy the available address space');
  const inspected = JSON.parse(docker(['network', 'inspect', id]))[0];
  const hostAddresses = [...new Set([...Object.values(networkInterfaces()).flatMap(entries =>
    (entries ?? []).filter(value => value.family === 'IPv4').map(value => value.address)),
    ...inspected.IPAM.Config.map((value: { Gateway?: string }) => value.Gateway).filter(Boolean)])] as string[];
  return updateBackendLease(leasePath, { token: lease.ownershipToken }, next => {
    next.resources.network = { name: intent.name, id, namespaceContainerId: null,
      hostAddresses, services: [], firewallSha256: null, firewallInstalledAt: null };
    return next;
  });
}

export function startAttemptContainer(id: string, label: string, docker: typeof attemptDocker = attemptDocker): void {
  try { docker(['start', id]); }
  catch (error) {
    const failure = error as { message?: unknown; status?: unknown; signal?: unknown;
      stderr?: unknown; stdout?: unknown } | null;
    let state: unknown;
    try {
      const inspected = JSON.parse(docker(['inspect', '--format', '{{json .State}}', id]));
      state = { status: inspected.Status, error: redactCredentials(inspected.Error),
        exitCode: inspected.ExitCode, oomKilled: inspected.OOMKilled };
    } catch (inspectionError) {
      state = { inspectionError: redactCredentials(inspectionError instanceof Error ? inspectionError.message : String(inspectionError)) };
    }
    const detail = JSON.stringify({
      state, status: failure?.status, signal: failure?.signal, message: redactCredentials(failure?.message ?? error),
      stderr: redactCredentials(failure?.stderr), stdout: redactCredentials(failure?.stdout),
    });
    throw new Error(`Docker could not start owned ${label} container ${id}\n${detail.slice(0, 8192)}`);
  }
}

// `docker create` for an owned attempt container: recorded, unprivileged and capped.
function hardenedCreateArgs(intent: { name: string; creationToken: string }, networkMode: string,
  limits: ContainerLimits): string[] {
  return ['create', '--name', intent.name,
    '--label', `${ATTEMPT_CREATION_LABEL}=${intent.creationToken}`,
    '--network', networkMode, '--init', '--cap-drop', 'ALL', '--security-opt', 'no-new-privileges:true',
    '--cpus', String(limits.cpuCount),
    '--memory', String(limits.memoryBytes),
    '--memory-swap', String(limits.memoryBytes),
    '--pids-limit', String(limits.pids)];
}

export function createAttemptContainer(leasePath: string, lease: BackendLease, kind: 'backend' | 'browser',
  image: string, networkMode: string, args: string[], docker: typeof attemptDocker = attemptDocker,
  limits: ContainerLimits = kind === 'browser' ? BROWSER_CONTAINER_RESOURCE_LIMITS : SIDECAR_CONTAINER_RESOURCE_LIMITS,
): BackendLeaseContainer {
  const intent = recordAttemptCreation(leasePath, lease, kind);
  const id = docker([...hardenedCreateArgs(intent, networkMode, limits),
    ...args, '--entrypoint', '/bin/sh', image, '-c', 'exec sleep infinity']);
  const container: BackendLeaseContainer = { name: intent.name, id, image, owned: true, networkMode };
  updateBackendLease(leasePath, { token: lease.ownershipToken }, next => {
    if (kind === 'backend') {
      next.resources.container = container;
      next.resources.network!.namespaceContainerId = id;
    } else next.resources.browserContainer = container;
    return next;
  });
  startAttemptContainer(id, kind, docker);
  if (kind === 'backend') {
    // Every container that joins this namespace shares the anchor's address on the
    // attempt network; a coding agent probing its own application there is not
    // reaching another run.
    const joined = JSON.parse(docker(['inspect', '--format', '{{json .NetworkSettings.Networks}}', id]));
    const ownAddresses = Object.values(joined).flatMap((value: unknown) =>
      typeof value === 'object' && value !== null && 'IPAddress' in value
        && typeof value.IPAddress === 'string' && isIPv4(value.IPAddress) ? [value.IPAddress] : []);
    updateBackendLease(leasePath, { token: lease.ownershipToken }, next => {
      next.resources.network!.ownAddresses = ownAddresses;
      return next;
    });
    const startedAt = docker(['inspect', '--format', '{{.State.StartedAt}}', id]);
    updateBackendLease(leasePath, { token: lease.ownershipToken }, next => {
      next.resources.network!.namespaceStartedAt = startedAt;
      return next;
    });
  }
  return container;
}

// A platform service joins the anchor's namespace. It is created stopped, so its
// configuration can be copied in before it is started.
export function createAttemptService(leasePath: string, lease: BackendLease, role: string, image: string,
  { args, command, limits, environment, docker = attemptDocker }: {
    args: string[]; command: string[]; limits: ContainerLimits;
    environment?: Record<string, string>; docker?: typeof attemptDocker;
  }): BackendLeaseContainer {
  const namespace = lease.resources.network?.namespaceContainerId;
  if (!namespace || lease.resources.container?.id !== namespace) throw new Error('attempt has no backend namespace');
  const networkMode = `container:${namespace}`;
  const intent = recordAttemptCreation(leasePath, lease, `service-${role}`);
  const id = docker([...hardenedCreateArgs(intent, networkMode, limits), ...args, image, ...command],
    undefined, environment);
  const container: BackendLeaseContainer = { name: intent.name, id, image, owned: true, networkMode };
  updateBackendLease(leasePath, { token: lease.ownershipToken }, next => {
    (next.resources.serviceContainers ??= {})[role] = container;
    return next;
  });
  return container;
}

export function installAttemptFirewall(leasePath: string, lease: BackendLease,
  docker: typeof attemptDocker = attemptDocker): BackendLease {
  const network = lease.resources.network;
  if (!network?.namespaceContainerId) throw new Error('attempt has no backend namespace');
  const cacheId = docker(['inspect', '--format', '{{.Id}}', 'stack-bench-npm-cache']);
  updateBackendLease(leasePath, { token: lease.ownershipToken }, next => {
    next.resources.network!.cacheContainerId = cacheId;
    return next;
  });
  // Temporary attempt networks must not replace the shared cache's default route.
  docker(['network', 'connect', '--gw-priority', '-1', network.id, cacheId]);
  const connections = JSON.parse(docker(['inspect', '--format', '{{json .NetworkSettings.Networks}}', cacheId]));
  const connection = Object.values(connections).find((value: unknown) =>
    typeof value === 'object' && value !== null && 'NetworkID' in value && value.NetworkID === network.id);
  if (!connection || typeof connection !== 'object' || !('IPAddress' in connection)
    || typeof connection.IPAddress !== 'string') throw new Error('cache did not join the owned network');
  const services = [{ address: connection.IPAddress, port: 4873 }];
  // Every container in the namespace shares the anchor's hosts file. Installs during
  // grading reach the cache by this entry, since grading allows no name lookups. The mirror
  // names get a documentation address, which the firewall rejects.
  docker(['exec', '--user', '0:0', network.namespaceContainerId, 'sh', '-c',
    'printf "%s\\n" "$@" >> /etc/hosts', 'hosts', `${connection.IPAddress} stack-bench-npm-cache`,
    ...GITHUB_MIRROR_HOSTS.map(host => `192.0.2.1 ${host}`)]);
  const withServices = updateBackendLease(leasePath, { token: lease.ownershipToken }, next => {
    next.resources.network!.services = services;
    return next;
  });
  return setAttemptFirewallMode(leasePath, withServices, 'coding', docker);
}

// Coding sessions reach public HTTP and HTTPS except GitHub; its known mirrors are blocked by
// name in the hosts file. Grading reaches nothing outside the attempt, so an application cannot
// send what it recorded of the hidden checks.
export type AttemptFirewallMode = 'coding' | 'grading';

export function setAttemptFirewallMode(leasePath: string, lease: BackendLease, mode: AttemptFirewallMode,
  docker: typeof attemptDocker = attemptDocker): BackendLease {
  const network = lease.resources.network;
  if (!network?.namespaceContainerId) throw new Error('attempt has no backend namespace');
  const rules = attemptNetworkRules({ services: network.services, hostAddresses: network.hostAddresses, mode });
  const intent = recordAttemptCreation(leasePath, lease, 'firewall');
  // One transaction: the old table is removed and the new one added together, or neither.
  docker(['run', '--rm', '-i', '--name', intent.name,
    '--label', `${ATTEMPT_CREATION_LABEL}=${intent.creationToken}`,
    '--network', `container:${network.namespaceContainerId}`, '--cap-drop', 'ALL', '--cap-add', 'NET_ADMIN',
    '--security-opt', 'no-new-privileges:true', '--read-only', '--entrypoint', 'nft',
    attemptControllerImage(), '-f', '-'], `table inet stack_bench\ndelete table inet stack_bench\n${rules}`);
  return updateBackendLease(leasePath, { token: lease.ownershipToken }, next => {
    next.resources.network!.firewallSha256 = createHash('sha256').update(rules).digest('hex');
    next.resources.network!.firewallInstalledAt = new Date().toISOString();
    // The run removed its own container; a later mode change may record a new one.
    delete next.resources.creationIntents?.firewall;
    return next;
  });
}

export function requireAttemptNetwork(lease: BackendLease, exec: TextCommandExecutor = execFileSync,
  container?: Pick<BackendLeaseContainer, 'name' | 'id'>): string {
  const network = lease.resources.network;
  if (!network?.namespaceContainerId || !network.firewallSha256 || !network.firewallInstalledAt) {
    throw new Error('attempt network is not isolated; activation or authenticated recovery is required');
  }
  const inspected = JSON.parse(exec('docker', ['inspect', '--format', container ? '{{json .}}' : '{{json .State}}',
    container?.name ?? network.namespaceContainerId], { encoding: 'utf8', stdio: 'pipe', timeout: 30_000 }));
  if (container && (inspected.Id !== container.id || inspected.Id !== network.namespaceContainerId)) {
    throw new Error(`${container.name} changed after lease creation; refusing native operation`);
  }
  const state = container ? inspected.State : inspected;
  if (!state?.Running || state.StartedAt !== network.namespaceStartedAt) {
    throw new Error('attempt namespace anchor stopped or restarted; recover the entire attempt');
  }
  return `container:${network.namespaceContainerId}`;
}

export function createAttemptBrowser(leasePath: string, lease: BackendLease): void {
  const current = readBackendLease(leasePath, { token: lease.ownershipToken });
  createAttemptContainer(leasePath, current, 'browser', attemptControllerImage(), requireAttemptNetwork(current),
    ['--read-only', '--tmpfs', '/tmp:rw,nosuid,size=512m',
      '--shm-size', String(BROWSER_CONTAINER_RESOURCE_LIMITS.memoryBytes),
      '-e', 'HOME=/tmp', '-e', 'XDG_CONFIG_HOME=/tmp/.config', '-e', 'XDG_CACHE_HOME=/tmp/.cache']);
}

export const DOCKER_HOST_ALIAS = 'host.docker.internal';

// Applied only to the attempt's network namespace, before any untrusted process.
// Public HTTPS/HTTP while coding is intentional: it is internet access, not an offline policy.
export function attemptNetworkRules({ services, hostAddresses, mode = 'coding' }: {
  services: readonly { address: string; port: number }[];
  hostAddresses: readonly string[];
  mode?: AttemptFirewallMode;
}): string {
  const address = (value: string): string => {
    if (!isIPv4(value)) throw new Error('attempt firewall requires literal IPv4 addresses');
    return value;
  };
  const hosts = hostAddresses.map(address);
  if (hosts.length === 0) throw new Error('attempt firewall requires host addresses');
  const allows = services.map(service => {
    address(service.address);
    if (hosts.includes(service.address)) throw new Error('attempt service cannot be a host address');
    if (!Number.isInteger(service.port) || service.port < 1 || service.port > 65535) {
      throw new Error('attempt service port is invalid');
    }
    return `    ip daddr ${service.address} tcp dport ${service.port} accept`;
  });
  const denied = [...new Set([...hosts, '0.0.0.0/8', '10.0.0.0/8', '100.64.0.0/10',
    '127.0.0.0/8', '169.254.0.0/16', '172.16.0.0/12', '192.0.0.0/24', '192.0.2.0/24',
    '192.168.0.0/16', '198.18.0.0/15', '198.51.100.0/24', '203.0.113.0/24',
    '224.0.0.0/4', '240.0.0.0/4'])];
  if (mode === 'grading') {
    return [
      'table inet stack_bench {',
      '  chain output {',
      '    type filter hook output priority -10; policy drop;',
      // Replies to connections made into the attempt, such as the grader's; a connection
      // the application opened earlier is not a reply and is cut.
      '    ct direction reply accept',
      // Docker's resolver forwards lookups out of the attempt.
      '    ip daddr 127.0.0.11 reject',
      '    oifname "lo" accept',
      ...allows,
      '    reject',
      '  }',
      '}',
      '',
    ].join('\n');
  }
  return [
    'table inet stack_bench {',
    '  chain output {',
    '    type filter hook output priority -10; policy drop;',
    '    ct state established,related accept',
    '    oifname "lo" accept',
    ...allows,
    `    ip daddr { ${denied.join(', ')} } reject`,
    `    ip daddr { ${GITHUB_IPV4_RANGES.join(', ')} } reject`,
    '    meta nfproto ipv4 tcp dport { 80, 443 } accept',
    '    reject',
    '  }',
    '}',
    '',
  ].join('\n');
}

export function dockerHostServiceAddress(networkMode: string = 'bridge'): string {
  if (networkMode === 'host' || /^container:[a-f0-9]{64}$/.test(networkMode)) return '127.0.0.1';
  if (networkMode === 'bridge') return DOCKER_HOST_ALIAS;
  throw new Error(`unsupported Docker network mode ${networkMode}`);
}

export function dockerHostGatewayArguments(networkMode: string = 'bridge'): string[] {
  if (networkMode === 'host' || /^container:[a-f0-9]{64}$/.test(networkMode)) return [];
  if (networkMode !== 'bridge') throw new Error(`unsupported Docker network mode ${networkMode}`);
  return ['--add-host', `${DOCKER_HOST_ALIAS}:host-gateway`];
}
