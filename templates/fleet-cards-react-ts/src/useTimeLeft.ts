import { useEffect, useState } from 'react';
import type { Timestamp } from 'spacetimedb';

// Milliseconds until a server deadline, refreshed four times a second.
export function useTimeLeft(deadline: Timestamp) {
  const [timeLeft, setTimeLeft] = useState(
    deadline.toDate().getTime() - Date.now()
  );

  useEffect(() => {
    const update = () => setTimeLeft(deadline.toDate().getTime() - Date.now());
    update();
    const timer = window.setInterval(update, 250);
    return () => window.clearInterval(timer);
  }, [deadline]);

  return Math.max(0, timeLeft);
}
