import { spawn } from 'node:child_process';
import { chmodSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { STACK_BENCH_ROOT } from '../src/package-root.js';
import { forwardControllerSignals } from './controller.js';
import { prepareStateVolume } from './state-volume.js';

export const OPERATOR_ENVIRONMENT = '/state/controller-home/operator.env';

export function startConfiguration(setup: string, source: NodeJS.ProcessEnv = process.env) {
  const prepared: NodeJS.ProcessEnv = {};
  for (const line of setup.split('\n').filter(Boolean)) {
    const separator = line.indexOf('=');
    if (separator < 1) throw new Error('Invalid setup environment');
    prepared[line.slice(0, separator)] = line.slice(separator + 1);
  }
  return { env: { ...source, ...prepared },
    dashboard: ['compose', '-f', join(STACK_BENCH_ROOT, 'appliance/docker-compose.yaml'), '--profile', 'dashboard', 'up', '-d', 'dashboard'],
    savedEnvironment: Object.entries(prepared).map(([key, value]) => `${key}=${value ?? ''}`).join('\n') + '\n' };
}

async function docker(args: string[], env: NodeJS.ProcessEnv): Promise<void> {
  const child = spawn('docker', args, { env, stdio: 'inherit' });
  const stopForwarding = forwardControllerSignals(child);
  try {
    await new Promise<void>((resolve, reject) => {
      child.once('error', reject);
      child.once('exit', (code, signal) => code === 0 ? resolve()
        : reject(new Error(`Docker command failed (${signal ?? code})`)));
    });
  } finally { stopForwarding(); }
}

// Sets up the state volume and starts the dashboard. Safe to run again after a restart or an upgrade.
export async function startCommand(args: string[]): Promise<void> {
  if (args.length) throw new Error('start accepts no arguments; set image references through the environment');
  const config = startConfiguration(prepareStateVolume());
  writeFileSync(OPERATOR_ENVIRONMENT, config.savedEnvironment, { mode: 0o600 });
  chmodSync(OPERATOR_ENVIRONMENT, 0o600);
  await docker(config.dashboard, config.env);
  console.log('StackBench dashboard: http://localhost:7331');
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  startCommand(process.argv.slice(2)).catch((error: unknown) => {
    console.error(error instanceof Error ? error.message : String(error));
    process.exitCode = 1;
  });
}
