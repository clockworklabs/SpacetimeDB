// Port of `sdks/rust/tests/test-counter`.
//
// Each test registers the results it expects with `addTest`, then waits on all of them
// under one timeout with `waitForAll`. Waiting is driven by the recorded outcomes, not by
// sleeps, so a slow server only lengthens a run and never fails it early.

const TEST_TIMEOUT_MS = 5 * 60 * 1000;

export type Outcome = { ok: true } | { ok: false; error: unknown };

export const OK: Outcome = { ok: true };

export function err(error: unknown): Outcome {
  return { ok: false, error };
}

/** Run `checks`, turning a thrown error into a failed outcome. */
export function check(checks: () => void): Outcome {
  try {
    checks();
    return OK;
  } catch (error) {
    return err(error);
  }
}

export type ResultRecorder = (outcome: Outcome) => void;

function describe(error: unknown): string {
  if (error instanceof Error) {
    return error.stack ?? `${error.name}: ${error.message}`;
  }
  return String(error);
}

/**
 * The SDK catches and logs exceptions thrown by user callbacks, so an assertion that fails
 * inside a callback would otherwise only show up as a timeout. Like a panic in the Rust
 * client, it instead fails the whole client immediately.
 */
export function fatal(error: unknown): never {
  console.log(`FATAL: ${describe(error)}`);
  process.exit(1);
}

/** Wrap an SDK callback so that a thrown error fails the client (see `fatal`). */
export function guard<Args extends unknown[]>(
  callback: (...args: Args) => void
): (...args: Args) => void {
  return (...args: Args) => {
    try {
      callback(...args);
    } catch (error) {
      fatal(error);
    }
  };
}

/** Adapt a one-shot callback; a second invocation fails the client. */
export function once<Args extends unknown[]>(
  callback: (...args: Args) => void
): (...args: Args) => void {
  let called = false;
  return guard((...args: Args) => {
    if (called) {
      throw new Error('one-shot test callback fired twice');
    }
    called = true;
    callback(...args);
  });
}

/**
 * Take the recorder out of `slot` and record `outcome`.
 * Throws if the recorder was already used, which catches duplicate callbacks.
 */
export function putResult(
  slot: { current?: ResultRecorder },
  outcome: Outcome
): void {
  const recorder = slot.current;
  if (!recorder) {
    throw new Error('result recorded twice');
  }
  slot.current = undefined;
  recorder(outcome);
}

export class TestCounter {
  #outcomes = new Map<string, Outcome>();
  #registered = new Set<string>();
  #onProgress: (() => void) | undefined;

  addTest(testName: string): ResultRecorder {
    if (this.#registered.has(testName)) {
      throw new Error(`Duplicate test name: ${testName}`);
    }
    this.#registered.add(testName);
    return (outcome: Outcome) => {
      this.#outcomes.set(testName, outcome);
      this.#onProgress?.();
    };
  }

  #done(): boolean {
    return this.#outcomes.size === this.#registered.size;
  }

  async waitForAll(): Promise<void> {
    const finished = await new Promise<boolean>(resolve => {
      if (this.#done()) {
        resolve(true);
        return;
      }
      const timer = setTimeout(() => {
        this.#onProgress = undefined;
        resolve(false);
      }, TEST_TIMEOUT_MS);
      this.#onProgress = () => {
        if (this.#done()) {
          clearTimeout(timer);
          this.#onProgress = undefined;
          resolve(true);
        }
      };
    });

    let failed = 0;
    let timedOut = 0;
    for (const test of this.#registered) {
      const outcome = this.#outcomes.get(test);
      if (!outcome) {
        timedOut += 1;
        console.log(`TIMEOUT: ${test}`);
      } else if (!outcome.ok) {
        failed += 1;
        console.log(`FAILED:  ${test}:\n\t${describe(outcome.error)}\n`);
      } else {
        console.log(`PASSED:  ${test}`);
      }
    }
    if (!finished) {
      throw new Error(`${timedOut} tests timed out and ${failed} tests failed`);
    }
    if (failed !== 0) {
      throw new Error(`${failed} tests failed`);
    }
    console.log('All tests passed');
  }
}
