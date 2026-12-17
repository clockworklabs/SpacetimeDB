import { useState } from 'react';
import { useReducer } from 'spacetimedb/react';
import { reducers } from '../module_bindings';
import type { Poll } from '../module_bindings/types';
import type { PollDraft } from './PollComposer';

// The dashboard and the presentation run the same host actions.
export function usePollActions(code: string) {
  const create = useReducer(reducers.createPoll);
  const queue = useReducer(reducers.queuePoll);
  const launch = useReducer(reducers.launchPoll);
  const remove = useReducer(reducers.removeDraft);
  const reveal = useReducer(reducers.revealPoll);
  const setOpen = useReducer(reducers.setPollOpen);
  const vote = useReducer(reducers.vote);
  const [historyId, setHistoryId] = useState<bigint>();
  const [pending, setPending] = useState(false);
  const [error, setError] = useState('');

  function select(id?: bigint) {
    setHistoryId(id);
    setError('');
  }

  async function run(action: () => Promise<void>) {
    if (pending) return false;
    setPending(true);
    setError('');
    try {
      await action();
      return true;
    } catch (cause) {
      setError(
        cause instanceof Error ? cause.message : 'Could not update the poll.'
      );
      return false;
    } finally {
      setPending(false);
    }
  }

  return {
    pending,
    error,
    historyId,
    select,
    // The composer keeps the draft and displays any submission error in the dialog.
    async compose(draft: PollDraft, forLater: boolean) {
      if (forLater) await queue({ code, ...draft });
      else {
        await create({ code, ...draft });
        select();
      }
    },
    launch: (draftId: bigint) =>
      run(async () => {
        await launch({ code, draftId });
        select();
      }),
    remove: (draftId: bigint) => run(() => remove({ code, draftId })),
    reveal: (pollId: bigint) => run(() => reveal({ code, pollId })),
    toggle: (poll: Poll) =>
      run(async () => {
        await setOpen({ code, pollId: poll.id, open: !poll.open });
        select();
      }),
    vote: (pollId: bigint, choice: number) =>
      run(() => vote({ code, pollId, choice })),
  };
}

export type PollActions = ReturnType<typeof usePollActions>;
