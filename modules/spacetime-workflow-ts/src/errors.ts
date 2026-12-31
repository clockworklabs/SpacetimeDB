const MAX_ERROR_LENGTH = 2048;

/** Codes a caller can receive as a `SenderError`. */
export const errors = {
  notAuthorized: 'workflow.not_authorized',
  invalidEvent: 'workflow.invalid_event',
  tooManyEvents: 'workflow.too_many_events',
  cannotRemoveLastAdmin: 'workflow.cannot_remove_last_admin',
  unknownStep: 'workflow.unknown_step',
  restartFromRequired: 'workflow.restart_from_required',
} as const;

/** Errors recorded on a run or in its history. */
export const failures = {
  stepLost: 'workflow.step_lost',
  tooManySteps: 'workflow.too_many_steps',
  resultTooLarge: 'workflow.result_too_large',
  asyncStep: 'workflow.async_step',
  nestedStep: 'workflow.nested_step',
  replayMismatch: 'workflow.replay_mismatch',
  tooManyBranches: 'workflow.too_many_branches',
  unsupportedValue: 'workflow.unsupported_value',
  unknownWorkflow: 'workflow.unknown_workflow',
  missingCallback: 'workflow.missing_callback',
} as const;

/** Thrown inside a workflow function when a step gives up. Safe to catch. */
export class WorkflowStepError extends Error {
  constructor(
    readonly step: string,
    message: string
  ) {
    super(message);
    this.name = 'WorkflowStepError';
  }
}

/** Unwinds the workflow function when a run pauses or is no longer current. */
export class WorkflowSuspended extends Error {}

export function errorText(error: unknown): string {
  const text = error instanceof Error ? error.message : String(error);
  return text.slice(0, MAX_ERROR_LENGTH);
}
