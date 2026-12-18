import { execFileSync } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { chmodSync, mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { readGrokLogin } from '../src/agents/grok-login.js';
import { readAgyLogin } from '../src/agents/agy-login.js';
import { readCodexLogin } from '../src/agents/codex-login.js';
import { resolveContainerImage } from '../src/runtime/container-image.js';
import { DATABASE_IMAGES } from '../src/stacks/database-containers.js';
import { stackReleaseImages } from '../src/stacks/stack-identities.js';

export const STATE_VOLUME = 'stack-bench-state';
type Docker = (args: readonly string[]) => string;
const docker: Docker = args => execFileSync('docker', [...args], {
  encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: args[0] === 'pull' ? 300_000 : 60_000,
});

// Every controller image gets its own dependency volume. deps-init rebuilds a missing one, and
// Docker refuses to remove one a container holds, so unattached volumes are safe to clear.
function removeUnusedDependencyVolumes(current: string, run: Docker): void {
  for (const volume of run(['volume', 'ls', '-q', '--filter', 'dangling=true']).split('\n')) {
    const name = volume.trim();
    if (!/^stack-bench-release-deps-[0-9a-f]+$/.test(name) || name === current) continue;
    try { run(['volume', 'rm', name]); }
    catch { /* A container claimed it after the listing, so it stays. */ }
  }
}

/** The controller and Docker daemon see one native Linux path on every host OS. */
export function prepareStateVolume(env: NodeJS.ProcessEnv = process.env, run: Docker = docker): string {
  if (run(['version', '--format', '{{.Server.Os}}']).trim() !== 'linux') {
    throw new Error('StackBench requires a Docker daemon running Linux containers');
  }
  const inspect = (_command: string, args: readonly string[]) => run(args);
  const controller = resolveContainerImage(env.STACK_BENCH_CONTROLLER_IMAGE
    ?? 'stack-bench-controller:local', inspect).id;
  const build = resolveContainerImage(env.STACK_BENCH_BUILD_IMAGE
    ?? 'stack-bench-build:local', inspect).id;
  for (const reference of [...Object.values(DATABASE_IMAGES), ...stackReleaseImages().map(image => image.reference)]) {
    try { resolveContainerImage(reference, inspect); }
    catch {
      run(['pull', '--platform', 'linux/amd64', reference]);
      resolveContainerImage(reference, inspect);
    }
  }
  run(['volume', 'create', STATE_VOLUME]);
  const root = run(['volume', 'inspect', '--format', '{{.Mountpoint}}', STATE_VOLUME]).trim();
  if (!/^\/[A-Za-z0-9_./-]+$/.test(root) || root.split('/').includes('..')) {
    throw new Error('Docker state volume has an invalid Linux mountpoint');
  }
  run(['run', '--rm', '--platform', 'linux/amd64', '--network', 'none', '--mount',
    `type=volume,source=${STATE_VOLUME},target=${root}`, '--entrypoint', 'node', controller,
    '/opt/stack-bench/dist/appliance/seed-plans.js', root, controller, build]);
  const dependencyVolume = `stack-bench-release-deps-${controller.replace(/^.*sha256:/, '').slice(0, 12)}`;
  removeUnusedDependencyVolumes(dependencyVolume, run);
  return [
    `STACK_BENCH_STATE_ROOT=${root}`,
    `STACK_BENCH_CONTROLLER_IMAGE=${controller}`,
    `STACK_BENCH_BUILD_IMAGE=${build}`,
    `STACK_BENCH_RELEASE_DEPS_VOLUME=${dependencyVolume}`,
    'STACK_BENCH_RUNNER_CAPACITY=dynamic',
    'STACK_BENCH_AGENT_AUTH=subscription-token',
    `STACK_BENCH_CLAUDE_OAUTH_TOKEN_FILE=${root}/secrets/claude_subscription_token`,
    `STACK_BENCH_ANTHROPIC_API_KEY_FILE=${root}/secrets/anthropic_api_key`,
    `STACK_BENCH_OPENROUTER_API_KEY_FILE=${root}/secrets/openrouter_api_key`,
    `STACK_BENCH_OPENAI_API_KEY_FILE=${root}/secrets/openai_api_key`,
    `STACK_BENCH_CODEX_AUTH_FILE=${root}/secrets/codex_auth`,
    `STACK_BENCH_GROK_AUTH_FILE=${root}/secrets/grok_auth`,
    `STACK_BENCH_GEMINI_API_KEY_FILE=${root}/secrets/gemini_api_key`,
    `STACK_BENCH_AGY_AUTH_FILE=${root}/secrets/agy_auth`,
    'STACK_BENCH_RELEASE_MANIFEST=',
    '',
  ].join('\n');
}

const SECRET_NAMES = ['claude_subscription_token', 'anthropic_api_key', 'openai_api_key', 'openrouter_api_key',
  'codex_auth', 'xai_api_key', 'grok_auth', 'zai_api_key', 'deepseek_api_key', 'moonshot_api_key', 'gemini_api_key',
  'agy_auth'];
function checkSecretName(name: string | undefined): void {
  if (!SECRET_NAMES.includes(name ?? '')) throw new Error(`secret name must be ${SECRET_NAMES.join(', ')}`);
}

/** The value as stored: one line, with account logins compacted from their JSON file. */
export function normalizeStateSecret(name: string | undefined, input: string): string {
  checkSecretName(name);
  let value = input.trim();
  if (name === 'codex_auth' || name === 'grok_auth' || name === 'agy_auth') {
    try { value = JSON.stringify(JSON.parse(value)); }
    catch { throw new Error(`${name} must be valid JSON from the agent's account login`); }
    if (name === 'codex_auth') readCodexLogin(value);
    if (name === 'grok_auth') readGrokLogin(value);
    if (name === 'agy_auth') readAgyLogin(value);
  }
  if (!value || /[\r\n]/.test(value)) {
    throw new Error('secret must be one non-empty line');
  }
  return value;
}

// A reader never sees a half-written file: the value lands in a temporary file that replaces the old one.
export function writeStateFile(path: string, contents: string): void {
  const temporary = `${path}.${process.pid}.${randomUUID()}.tmp`;
  writeFileSync(temporary, contents, { mode: 0o600, flag: 'wx' });
  try { renameSync(temporary, path); }
  catch (error) { rmSync(temporary, { force: true }); throw error; }
}

export function writeStateSecret(name: string | undefined, input: string,
  root = '/state'): void {
  const value = normalizeStateSecret(name, input);
  mkdirSync(join(root, 'secrets'), { recursive: true, mode: 0o700 });
  chmodSync(join(root, 'secrets'), 0o700);
  writeStateFile(join(root, 'secrets', name!), `${value}\n`);
}

// At a terminal, ask for the one line and do not echo it; piped input is read whole.
function readSecretInput(name: string): Promise<string> {
  if (!process.stdin.isTTY) return Promise.resolve(readFileSync(0, 'utf8'));
  process.stderr.write(`Paste the ${name} value and press Enter (it is not shown): `);
  process.stdin.setRawMode(true);
  return new Promise((resolve, reject) => {
    let value = '';
    const finish = (settle: () => void) => {
      process.stdin.setRawMode(false);
      process.stdin.off('data', read).pause();
      process.stderr.write('\n');
      settle();
    };
    const read = (chunk: Buffer) => {
      for (const character of chunk.toString('utf8')) {
        if (character === '\r' || character === '\n') return finish(() => resolve(value));
        if (character === '\u0003') return finish(() => reject(new Error('set-secret cancelled')));
        value = character === '\u007f' || character === '\b' ? value.slice(0, -1) : value + character;
      }
    };
    process.stdin.on('data', read).resume();
  });
}

export async function stateVolumeCommand(command: string, args: string[]): Promise<void> {
  if (command === 'setup') {
    if (args.length) throw new Error('setup accepts no arguments; configure image references through the environment');
    process.stdout.write(prepareStateVolume());
  } else {
    if (args.length !== 1) throw new Error('set-secret requires exactly one secret name, such as set-secret gemini_api_key');
    checkSecretName(args[0]);
    writeStateSecret(args[0], await readSecretInput(args[0]!));
  }
}
