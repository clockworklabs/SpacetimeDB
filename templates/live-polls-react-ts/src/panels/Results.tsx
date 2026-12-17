import { useEffect, useRef, useState, type CSSProperties } from 'react';
import { Check, Trophy } from 'lucide-react';
import type { Poll } from '../module_bindings/types';
import './results.css';

type ResultsProps = {
  poll: Pick<Poll, 'options' | 'counts' | 'open' | 'hidden'>;
  selected?: number;
  disabled?: boolean;
  onVote?: (choice: number) => void;
};

export function Results({ poll, selected, disabled, onVote }: ResultsProps) {
  const wasHidden = useRef(poll.hidden);
  const [revealing, setRevealing] = useState(false);
  useEffect(() => {
    const reveal = wasHidden.current && !poll.hidden;
    wasHidden.current = poll.hidden;
    if (!reveal) return;
    setRevealing(true);
    const timer = window.setTimeout(() => setRevealing(false), 2400);
    return () => window.clearTimeout(timer);
  }, [poll.hidden]);

  const total = poll.counts.reduce((sum, count) => sum + count, 0);

  const highest = Math.max(...poll.counts);
  const tied = poll.counts.filter(count => count === highest).length > 1;

  return (
    <div className="result-board" data-revealing={revealing}>
      {revealing && total > 0 && (
        <div className="celebration" aria-hidden="true">
          {Array.from({ length: 44 }, (_, i) => (
            <i
              key={i}
              style={
                {
                  left: ((i * 37) % 100) + '%',
                  animationDelay: 400 + ((i * 137) % 600) + 'ms',
                  '--drift': ((i * 31) % 120) - 60 + 'px',
                } as CSSProperties
              }
            />
          ))}
        </div>
      )}
      <ul
        className="poll-results"
        aria-label={poll.hidden ? 'Poll options' : 'Poll results'}
      >
        {poll.options.map((option, choice) => {
          const count = poll.counts[choice] ?? 0;
          const share = total === 0 ? 0 : (100 * count) / total;
          const chosen = selected === choice;
          const winner =
            !poll.hidden && !poll.open && count > 0 && count === highest;
          const result = (
            <>
              <span className="poll-result-key" aria-hidden="true">
                {chosen ? (
                  <Check size={18} />
                ) : (
                  String.fromCharCode(65 + choice)
                )}
              </span>
              <span className="poll-result-label">
                {option}
                {winner && (
                  <span className="winner">
                    <Trophy size={15} />
                    {tied ? 'Tied' : 'Winner'}
                  </span>
                )}
              </span>
              {!poll.hidden && total > 0 && (
                <>
                  <strong className="poll-result-percent">
                    {Math.round(share)}%
                  </strong>
                  <span className="poll-result-track" aria-hidden="true">
                    <span style={{ width: `${share}%` }} />
                  </span>
                  <span className="poll-result-count">
                    {count} {count === 1 ? 'vote' : 'votes'}
                  </span>
                </>
              )}
            </>
          );

          return (
            <li key={choice}>
              {onVote ? (
                <button
                  type="button"
                  className="poll-result"
                  aria-pressed={chosen}
                  data-chosen={chosen}
                  aria-disabled={disabled || chosen}
                  onClick={() => {
                    if (!disabled && !chosen) onVote(choice);
                  }}
                >
                  {result}
                </button>
              ) : (
                <div className="poll-result" data-chosen={chosen}>
                  {result}
                </div>
              )}
            </li>
          );
        })}
      </ul>
    </div>
  );
}
