import { TimeDuration } from 'spacetimedb';

/** The longest timeout the host allows. Its default is 30 seconds. */
export const PROVIDER_TIMEOUT = TimeDuration.fromMillis(180_000);

/** An error a provider reports in a response with a success status. */
export class ProviderResponseError extends Error {
  constructor(readonly status: number) {
    super(`provider error ${status}`);
  }
}
