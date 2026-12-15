import type { ReactNode } from 'react';
import {
  ChartColumn,
  ChevronDown,
  EyeOff,
  History,
  ListOrdered,
  Play,
  Radio,
  RadioTower,
  Timer,
  Trash2,
} from 'lucide-react';
import type {
  Draft,
  Poll,
  RoomAttendanceSummary,
} from '../module_bindings/types';
import { Orbit } from './Orbit';
import { PollComposer } from './PollComposer';
import { PollControls } from './PollControls';
import { PollStatus } from './PollStatus';
import { Results } from './Results';
import type { PollActions } from './usePollActions';
import './polls.css';

type PollsProps = {
  host: boolean;
  history: Poll[];
  live?: Poll;
  poll?: Poll;
  drafts: Draft[];
  actions: PollActions;
  attendance: RoomAttendanceSummary;
  countdown: ReactNode;
  votes: readonly { pollId: bigint; choice: number }[];
};

function Queue({
  drafts,
  actions,
  live,
}: {
  drafts: Draft[];
  actions: PollActions;
  live: boolean;
}) {
  return (
    <div className="queue">
      <h3>
        <ListOrdered size={19} /> Up next <span>{drafts.length}</span>
      </h3>
      <ol>
        {drafts.map((draft, i) => (
          <li key={String(draft.id)}>
            <span className="queue-number">
              {String(i + 1).padStart(2, '0')}
            </span>
            <details open={!live && i === 0}>
              <summary>
                <strong>{draft.prompt}</strong>
                <ChevronDown size={16} />
                <small>
                  {draft.options.length} options
                  {draft.seconds > 0 && (
                    <>
                      <Timer size={14} />
                      {draft.seconds}s
                    </>
                  )}
                  {draft.hidden && (
                    <>
                      <EyeOff size={14} />
                      Hidden
                    </>
                  )}
                </small>
              </summary>
              <div className="draft-options">
                {draft.options.map((option, index) => (
                  <span key={option}>
                    <b>{String.fromCharCode(65 + index)}</b>
                    {option}
                  </span>
                ))}
              </div>
            </details>
            <button
              className="icon-button launch"
              title={live ? 'Close the current poll first' : 'Start poll'}
              aria-label={`Start “${draft.prompt}”`}
              disabled={live || actions.pending}
              onClick={() => void actions.launch(draft.id)}
            >
              <Play size={17} fill="currentColor" />
            </button>
            <button
              className="icon-button"
              title="Remove from queue"
              disabled={actions.pending}
              aria-label={`Remove “${draft.prompt}” from queue`}
              onClick={() => void actions.remove(draft.id)}
            >
              <Trash2 size={16} />
            </button>
          </li>
        ))}
      </ol>
    </div>
  );
}

export function Polls({
  host,
  history,
  live,
  poll,
  drafts,
  votes,
  attendance,
  countdown,
  actions,
}: PollsProps) {
  const selected = votes.find(entry => entry.pollId === poll?.id)?.choice;
  const first = !poll && !drafts.length;

  return (
    <section className="panel polls" aria-label="Polls">
      <header className="panel-header">
        <ChartColumn size={22} />
        <h2>Polls</h2>
      </header>

      {poll && (
        <div className="poll-body">
          {history.length > 1 && (
            <label className="poll-history">
              <History size={16} />
              <span>Poll history</span>
              <select
                value={String(poll.id)}
                onChange={event => {
                  const id = BigInt(event.target.value);
                  actions.select(
                    id === (live ?? history[0]).id ? undefined : id
                  );
                }}
              >
                {history.map(entry => (
                  <option value={String(entry.id)} key={String(entry.id)}>
                    {entry.prompt}
                    {entry.open ? ' (live)' : ''}
                  </option>
                ))}
              </select>
            </label>
          )}
          <div className="poll-meta">
            <span className="poll-status" data-open={poll.open}>
              {poll.open && <Radio size={16} />}
              {poll.open ? 'Live' : 'Closed'}
            </span>
            {poll.hidden && (
              <span className="sealed">
                <EyeOff size={16} />
                Results hidden
              </span>
            )}
            {countdown}
          </div>
          <h3>{poll.prompt}</h3>
          <Results
            key={String(poll.id)}
            poll={poll}
            selected={selected}
            disabled={actions.pending}
            onVote={
              poll.open
                ? choice => void actions.vote(poll.id, choice)
                : undefined
            }
          />
          <PollStatus poll={poll} attendance={attendance} />
          {poll.open && (
            <p className="vote-hint" role="status">
              {selected === undefined
                ? 'Select an option to vote.'
                : 'Vote saved. Choose again to change it.'}
            </p>
          )}
          {!poll.open && poll.hidden && (
            <p className="vote-hint" role="status">
              {host
                ? 'Voting has ended. Reveal the results when you’re ready.'
                : 'Voting has ended. Waiting for the host to reveal the results.'}
            </p>
          )}
          {live && !poll.open && (
            <button
              className="button back-live"
              onClick={() => actions.select()}
            >
              <Radio size={16} /> Back to live poll
            </button>
          )}
        </div>
      )}

      {host ? (
        <>
          <div className={first ? 'poll-intro' : 'poll-host-actions'}>
            {!poll && drafts.length > 0 && (
              <span className="queue-ready">
                <EyeOff size={16} /> Private queue
              </span>
            )}
            {first && (
              <>
                <Orbit icon={ChartColumn} />
                <h3>Start your first poll</h3>
                <p>Go live now or queue questions for later.</p>
              </>
            )}
            {!live || poll?.open ? (
              <PollControls
                poll={poll}
                actions={actions}
                next={drafts[0]?.id}
              />
            ) : null}
            <PollComposer
              disabled={actions.pending}
              showStarters={first}
              hasLivePoll={!!live}
              onCreate={actions.compose}
            />
          </div>
          {drafts.length > 0 && (
            <Queue drafts={drafts} actions={actions} live={!!live} />
          )}
        </>
      ) : (
        !poll && (
          <div className="empty">
            <Orbit icon={RadioTower} />
            <h3>Waiting for a poll</h3>
            <p>Voting opens when the host starts a poll.</p>
          </div>
        )
      )}
      {actions.error && (
        <p className="room-panel-error" role="alert">
          {actions.error}
        </p>
      )}
    </section>
  );
}
