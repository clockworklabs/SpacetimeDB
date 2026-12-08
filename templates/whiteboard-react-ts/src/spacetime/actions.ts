import type { DbConnection } from '../module_bindings/index.ts';
import { createStore } from '../util/store.ts';

type Reducers = DbConnection['reducers'];
export type ReducerName = keyof Reducers;
export type ArgsOf<K extends ReducerName> = Parameters<Reducers[K]>[0];

const SMOOTHING = 0.3;

/**
 * Calls reducers. Each call settles to whether it succeeded; a failure is
 * reported through `onError` unless the call is quiet.
 */
export const createActions = (
  conn: DbConnection,
  onError: (message: string) => void
) => {
  /** Smoothed round trip in milliseconds. */
  const latency = createStore<number | undefined>(undefined);

  const call = async <K extends ReducerName>(
    name: K,
    args: ArgsOf<K>,
    { quiet = false } = {}
  ): Promise<boolean> => {
    const start = performance.now();
    try {
      await (conn.reducers[name] as (a: ArgsOf<K>) => Promise<void>)(args);
      const sample = performance.now() - start;
      latency.set(prev =>
        Math.round(
          prev === undefined ? sample : prev + (sample - prev) * SMOOTHING
        )
      );
      return true;
    } catch (error) {
      if (!quiet)
        onError(error instanceof Error ? error.message : String(error));
      return false;
    }
  };

  return { call, latency };
};
