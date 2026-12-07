import { useEffect, useState } from 'react';
import type { Timestamp } from 'spacetimedb';

const msUntil = (micros: bigint) => Number(micros / 1000n) - Date.now();

export function useTimeLeft(deadline: Timestamp) {
  const { microsSinceUnixEpoch } = deadline;
  const [timeLeft, setTimeLeft] = useState(() => msUntil(microsSinceUnixEpoch));

  useEffect(() => {
    const update = () => setTimeLeft(msUntil(microsSinceUnixEpoch));
    update();
    const timer = window.setInterval(update, 250);
    return () => window.clearInterval(timer);
  }, [microsSinceUnixEpoch]);

  return Math.max(0, timeLeft);
}
