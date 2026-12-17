import { ArrowRight, Eye, Radio, Square } from 'lucide-react';
import type { Poll } from '../module_bindings/types';
import type { PollActions } from './usePollActions';

type Props = {
  poll?: Poll;
  actions: PollActions;
  next?: bigint;
  onLaunch?: () => void;
};

export function PollControls({ poll, actions, next, onLaunch }: Props) {
  return (
    <>
      {poll && (
        <button
          className={poll.open ? 'button primary' : 'button'}
          disabled={actions.pending}
          onClick={() => void actions.toggle(poll)}
        >
          {poll.open ? (
            <>
              <Square size={14} fill="currentColor" />
              Close poll
            </>
          ) : (
            <>
              <Radio size={16} />
              Reopen poll
            </>
          )}
        </button>
      )}
      {poll?.hidden && !poll.open ? (
        <button
          className="button primary"
          disabled={actions.pending}
          onClick={() => void actions.reveal(poll.id)}
        >
          <Eye size={17} />
          Reveal results
        </button>
      ) : (
        !poll?.open &&
        next !== undefined && (
          <button
            className="button primary"
            disabled={actions.pending}
            onClick={async () => {
              if (await actions.launch(next)) onLaunch?.();
            }}
          >
            Start next poll <ArrowRight size={16} />
          </button>
        )
      )}
    </>
  );
}
