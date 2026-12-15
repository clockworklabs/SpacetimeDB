import { useEffect, useState } from 'react';
import { useProcedure, useSpacetimeDB } from 'spacetimedb/react';
import { procedures } from './module_bindings';

// Server epoch time in milliseconds at performance.now() === 0.
export function useServerClock(timed: boolean) {
  const { isActive } = useSpacetimeDB();
  const serverTime = useProcedure(procedures.serverTime);
  const [origin, setOrigin] = useState<number>();

  useEffect(() => {
    if (!timed || !isActive) return;
    let cancelled = false;
    let retry: number | undefined;
    let pending = false;

    async function sync() {
      if (document.hidden || pending) return;
      window.clearTimeout(retry);
      pending = true;
      const sent = performance.now();
      try {
        const sample = await serverTime();
        // Estimate one-way network delay as half of the round trip.
        const midpoint = (sent + performance.now()) / 2;
        if (!cancelled)
          setOrigin(Number(sample.microsSinceUnixEpoch / 1000n) - midpoint);
      } catch {
        if (!cancelled) retry = window.setTimeout(sync, 5000);
      } finally {
        pending = false;
      }
    }

    void sync();
    document.addEventListener('visibilitychange', sync);
    return () => {
      cancelled = true;
      document.removeEventListener('visibilitychange', sync);
      window.clearTimeout(retry);
    };
  }, [isActive, serverTime, timed]);

  return origin;
}
