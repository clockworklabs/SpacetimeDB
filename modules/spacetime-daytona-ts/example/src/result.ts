import type { RunStatus } from './module_bindings/app/types';

export function resultLabel(
  run: RunStatus | undefined,
  truncated: boolean
): string {
  if (!run) return '';
  if (run.state.tag === 'Unknown')
    return 'Outcome unknown. Check the sandbox in Daytona.';
  const error =
    run.error === 'daytona.command_timeout' ? 'Timed out' : run.error;
  let status = '';
  if (!run.finished) {
    status = run.cancelRequested
      ? 'Stopping'
      : run.state.tag === 'Queued'
        ? 'Queued'
        : 'Running';
    if (error) status += `: ${error}`;
  } else if (run.state.tag !== 'Succeeded') {
    status =
      error ??
      (run.exitCode === undefined
        ? run.state.tag
        : `Exit code ${run.exitCode}`);
  }
  if (!truncated) return status;
  return status ? `${status}, output shortened` : 'Output shortened';
}
