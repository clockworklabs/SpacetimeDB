// Lease-authenticated database reset used by the grading orchestrator.

import { leaseFromEnv } from '../runtime/backend-lease.js';
import { STACK_ADAPTER_REGISTRY } from './stack-adapters.js';
import type { TextCommandExecutor } from '../runtime/command-executor.js';

interface BackendResetRequest {
  backend: string;
  exec?: TextCommandExecutor;
}

export function resetBackend({ backend, exec }: BackendResetRequest): unknown {
  const { lease } = leaseFromEnv(process.env, { backend, active: true });
  const adapter = STACK_ADAPTER_REGISTRY.get(backend);
  if (!('run' in adapter.reset)) throw new Error(`stack adapter ${backend} does not support reset`);
  return adapter.reset.run({ lease, ...(exec ? { exec } : {}) });
}
