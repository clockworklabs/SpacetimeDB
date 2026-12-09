import { useSession } from '../board/session.ts';
import { useVoteRound } from '../board/votes.ts';
import { VOTES_EACH } from '../config.ts';
import { useStore } from '../util/store.ts';
import { Icon, ICONS } from './Icon.tsx';

export const VoteButton = () => {
  const s = useSession();
  const open = useStore(s.ui, u => u.tray === 'vote');
  const online = useStore(s.online);
  return (
    <button
      className={open ? 'icon-button on' : 'icon-button'}
      aria-label="Vote"
      aria-expanded={open}
      data-tip="Vote"
      disabled={!online}
      onClick={() => s.ui.patch({ tray: open ? undefined : 'vote' })}
    >
      <Icon d={ICONS.vote} size={20} />
    </button>
  );
};

export const VoteMenu = () => {
  const s = useSession();
  const start = (votesEach: number) => {
    s.ui.patch({ tray: undefined });
    void s.call('startVoting', { votesEach });
  };
  return (
    <div className="panel top-menu" role="menu" aria-label="Vote">
      {VOTES_EACH.map(n => (
        <button
          key={n}
          className="text-button"
          role="menuitem"
          onClick={() => start(n)}
        >
          {n === 1 ? '1 vote' : `${n} votes`} each
        </button>
      ))}
    </div>
  );
};

/** Votes left while a round is open, then the total once it closes. */
export const VotePill = () => {
  const s = useSession();
  const round = useVoteRound(s);
  const online = useStore(s.online);
  const mine = useStore(s.data, d => d.myVotes.size);
  const results = useStore(s.data, d => d.voteResults);
  if (!round) return null;
  const total = [...results.values()].reduce((n, r) => n + r.count, 0);
  return (
    <div className="panel pill" role="status" aria-label="Voting">
      <Icon d={ICONS.vote} size={18} />
      <span className="pill-value">
        {round.open
          ? `${round.votesEach - mine} left`
          : `${total} ${total === 1 ? 'vote' : 'votes'}`}
      </span>
      {round.open && (
        <button
          className="text-button"
          disabled={!online}
          onClick={() => void s.call('endVoting', {})}
        >
          End
        </button>
      )}
      <button
        className="icon-button"
        aria-label="Clear votes"
        data-tip="Clear votes"
        disabled={!online}
        onClick={() => void s.call('clearVoting', {})}
      >
        <Icon d={ICONS.stop} size={18} />
      </button>
    </div>
  );
};

/** On each item: this person's votes and buttons while open, the count once closed. */
export const VoteChip = ({
  itemId,
  open,
  votes,
}: {
  itemId: bigint;
  open: boolean;
  votes: number;
}) => {
  const s = useSession();
  if (!open) {
    return votes ? (
      <span className="vote-chip">
        <span className="vote-count">{votes}</span>
      </span>
    ) : null;
  }
  return (
    <span className="vote-chip" data-control="">
      <button
        className="vote-step"
        aria-label="Take back a vote"
        disabled={!votes}
        onClick={() => void s.call('retractVote', { itemId })}
      >
        <Icon d={ICONS.minus} size={16} width={2.5} />
      </button>
      <span className="vote-count">{votes}</span>
      <button
        className="vote-step"
        aria-label="Vote"
        onClick={() => void s.call('castVote', { itemId })}
      >
        <Icon d={ICONS.plus} size={16} width={2.5} />
      </button>
    </span>
  );
};
