import { useEffect, useState } from 'react';
import {
  ChartColumn,
  CircleCheck,
  Clock,
  Radio,
  UsersRound,
} from 'lucide-react';
import { useSpacetimeDB } from 'spacetimedb/react';
import type { Poll, RoomActivity } from '../module_bindings/types';

export function PollPhase({ poll }: { poll: Poll }) {
  const { isActive } = useSpacetimeDB();
  if (!isActive && poll.open) return <span className="poll-status">Poll</span>;
  if (poll.open) {
    return (
      <>
        <span className="poll-status live">
          <Radio /> Live poll
        </span>
        {poll.hidden && <span className="sealed">Results after voting</span>}
      </>
    );
  }
  return poll.hidden ? (
    <span className="poll-status waiting">
      <Clock /> Voting closed
    </span>
  ) : (
    <span className="poll-status">
      <ChartColumn /> Final results
    </span>
  );
}

function secondsLeft(end: number, duration: number) {
  return Math.max(
    0,
    Math.min(duration, Math.ceil((end - performance.now()) / 1000))
  );
}

export function Countdown({ end, seconds }: { end: number; seconds: number }) {
  const [left, setLeft] = useState(() => secondsLeft(end, seconds));
  useEffect(() => {
    const tick = () => setLeft(secondsLeft(end, seconds));
    tick();
    const timer = window.setInterval(tick, 250);
    return () => window.clearInterval(timer);
  }, [end, seconds]);
  return (
    <span className="countdown" role="timer" data-urgent={left <= 5}>
      <svg viewBox="0 0 32 32" aria-hidden="true">
        <circle cx="16" cy="16" r="13" opacity=".22" />
        <circle
          cx="16"
          cy="16"
          r="13"
          pathLength="1"
          strokeDasharray={`${left / seconds} 1`}
        />
      </svg>
      {Math.floor(left / 60)}:{String(left % 60).padStart(2, '0')}
    </span>
  );
}

export function PollStatus({
  poll,
  attendance,
}: {
  poll: Poll;
  attendance: RoomActivity;
}) {
  const progress =
    poll.open && attendance.pollId === poll.id && attendance.online > 0;
  return (
    <div className="voting-status">
      {(!progress || attendance.voted !== poll.total) && (
        <span aria-live="polite">
          <UsersRound size={16} />
          {poll.total} {poll.total === 1 ? 'vote' : 'votes'}
        </span>
      )}
      {progress && (
        <span
          className="participation"
          title="Online attendees who voted"
          aria-live="polite"
        >
          <progress
            value={attendance.voted}
            max={attendance.online}
            aria-label="Online attendees who voted"
          />
          {attendance.voted} of {attendance.online} voted
          {attendance.voted === attendance.online && (
            <CircleCheck size={18} aria-hidden="true" />
          )}
        </span>
      )}
    </div>
  );
}
