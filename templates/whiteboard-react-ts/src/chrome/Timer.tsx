import { useEffect, useState } from 'react';
import { useSession } from '../board/session.ts';
import { TIMER_MINUTES } from '../config.ts';
import { useStore } from '../util/store.ts';
import { Icon, ICONS } from './Icon.tsx';

const TICK_MS = 250;

const clock = (ms: number) => {
  const seconds = Math.ceil(Math.max(0, ms) / 1000);
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, '0')}`;
};

const useTimer = () => {
  const s = useSession();
  return useStore(s.data, d => d.timers.values().next().value);
};

export const TimerButton = () => {
  const s = useSession();
  const open = useStore(s.ui, u => u.tray === 'timer');
  const online = useStore(s.online);
  return (
    <button
      className={open ? 'icon-button on' : 'icon-button'}
      aria-label="Timer"
      aria-expanded={open}
      data-tip="Timer"
      disabled={!online}
      onClick={() => s.ui.patch({ tray: open ? undefined : 'timer' })}
    >
      <Icon d={ICONS.timer} size={20} />
    </button>
  );
};

export const TimerMenu = () => {
  const s = useSession();
  const start = (minutes: number) => {
    s.ui.patch({ tray: undefined });
    void s.call('startTimer', { seconds: minutes * 60 });
  };
  return (
    <div className="panel top-menu" role="menu" aria-label="Timer">
      {TIMER_MINUTES.map(minutes => (
        <button
          key={minutes}
          className="text-button"
          role="menuitem"
          onClick={() => start(minutes)}
        >
          {minutes} min
        </button>
      ))}
    </div>
  );
};

/** The board's countdown. The server says when it is done; the clock only counts. */
export const TimerPill = () => {
  const s = useSession();
  const timer = useTimer();
  const online = useStore(s.online);
  const [now, setNow] = useState(Date.now);
  const running = !!timer && !timer.done;
  useEffect(() => {
    if (!running) return;
    setNow(Date.now());
    const tick = setInterval(() => setNow(Date.now()), TICK_MS);
    return () => clearInterval(tick);
  }, [running]);
  if (!timer) return null;
  const left = timer.done ? 0 : timer.endsAt.toDate().getTime() - now;
  return (
    <div
      className="panel pill"
      role="timer"
      data-done={timer.done || undefined}
    >
      <Icon d={ICONS.timer} size={18} />
      <span className="pill-value">{clock(left)}</span>
      <button
        className="text-button"
        aria-label="Add a minute"
        data-tip="Add a minute"
        disabled={!online}
        onClick={() => void s.call('extendTimer', {})}
      >
        +1
      </button>
      <button
        className="icon-button"
        aria-label="Stop timer"
        data-tip="Stop timer"
        disabled={!online}
        onClick={() => void s.call('stopTimer', {})}
      >
        <Icon d={ICONS.stop} size={18} />
      </button>
    </div>
  );
};
