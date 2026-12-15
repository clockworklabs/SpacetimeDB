import { useEffect, useState } from 'react';
import { UsersRound } from 'lucide-react';
import type { Poll } from '../module_bindings/types';

export type Participation = { online: number; voted: number; pollId?: bigint };

export function Countdown({ poll }: { poll: Poll }) {
  const { endsAt, seconds } = poll;
  if (!endsAt) return null;
  const end = Number(endsAt.microsSinceUnixEpoch / 1000n);
  return <Timer key={end} end={end} seconds={seconds} />;
}

function Timer({ end, seconds }: { end: number; seconds: number }) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 250);
    return () => window.clearInterval(timer);
  }, []);
  const left = Math.max(0, Math.min(seconds, Math.ceil((end - now) / 1000)));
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
  attendance: Participation;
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
        </span>
      )}
    </div>
  );
}
