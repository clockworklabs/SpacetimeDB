import type { VariantsObj } from 'spacetimedb/server';
import type {
  Defined,
  WorkflowOptions,
  WorkflowRetry,
  WorkflowStepOptions,
} from './types.js';

export const ONE_SECOND_MICROS = 1_000_000n;
const MAX_ATTEMPTS = 10;
const MAX_BACKOFF_SECONDS = 3600;
const MAX_STEP_TIMEOUT_SECONDS = 86_400;
export const DEFAULT_STEP_TIMEOUT_SECONDS = 300;
export const MAX_EVENT_LENGTH = 128;
export const NO_RETRY: WorkflowRetry = { maxAttempts: 1, backoffSeconds: 1 };

function validateRetry(
  retry: WorkflowRetry | undefined,
  fail: (detail: string) => never
): WorkflowRetry {
  const { maxAttempts, backoffSeconds } = retry ?? NO_RETRY;
  if (
    !Number.isInteger(maxAttempts) ||
    maxAttempts < 1 ||
    maxAttempts > MAX_ATTEMPTS
  ) {
    fail('max_attempts');
  }
  if (
    !Number.isInteger(backoffSeconds) ||
    backoffSeconds < 1 ||
    backoffSeconds > MAX_BACKOFF_SECONDS
  ) {
    fail('backoff_seconds');
  }
  return { maxAttempts, backoffSeconds };
}

export function stepRetry(
  workflow: Defined,
  step: string,
  options: WorkflowStepOptions | undefined
): WorkflowRetry {
  return validateRetry(options?.retry ?? workflow.options.retry, detail => {
    throw new Error(`workflow.invalid_step_options:${step}:${detail}`);
  });
}

export function validate(
  name: string,
  def: WorkflowOptions<VariantsObj[string]>,
  taken: boolean
): void {
  const fail = (detail: string): never => {
    throw new Error(`workflow.invalid_definition:${name}:${detail}`);
  };
  if (name.length === 0 || name.length > MAX_EVENT_LENGTH) fail('name');
  if (taken) fail('duplicate_name');
  validateRetry(def.retry, fail);
  const timeout = def.stepTimeoutSeconds ?? DEFAULT_STEP_TIMEOUT_SECONDS;
  if (
    !Number.isInteger(timeout) ||
    timeout < 1 ||
    timeout > MAX_STEP_TIMEOUT_SECONDS
  ) {
    fail('step_timeout_seconds');
  }
}

export function retryDelayMicros(
  retry: WorkflowRetry,
  attempt: number
): bigint {
  return (
    BigInt(retry.backoffSeconds) *
    (1n << BigInt(attempt - 1)) *
    ONE_SECOND_MICROS
  );
}
