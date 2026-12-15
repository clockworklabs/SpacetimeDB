import { useRef, useState } from 'react';
import {
  ArrowLeft,
  ChartColumn,
  Crown,
  MessagesSquare,
  Presentation,
  UserRound,
} from 'lucide-react';
import { ShareRoom } from './ShareRoom';
import { useSpacetimeDB } from 'spacetimedb/react';
import { Reactions, Presence } from './Audience';
import { usePollActions } from './panels/usePollActions';
import { Polls } from './panels/Polls';
import { Questions } from './panels/Questions';
import { Stage, type StageView } from './Stage';
import { useRoom } from './useRoom';

export function Room({ code }: { code: string }) {
  const { data, failed } = useRoom(code);
  const { identity, isActive } = useSpacetimeDB();
  const stage = useRef<HTMLDialogElement>(null);
  const [reactionTarget, setReactionTarget] = useState<HTMLDivElement | null>(
    null
  );
  const [questionsOpen, setQuestionsOpen] = useState(false);
  const [presentation, setPresentation] = useState<StageView | null>(null);
  const actions = usePollActions(code);
  const room = data?.room;

  function present(view: StageView) {
    setPresentation(view);
    stage.current?.showModal();
  }

  if (failed || !data || !room) {
    const message = failed
      ? 'Could not load this room.'
      : !data
        ? 'Joining room…'
        : `Room ${code} not found.`;
    return (
      <main className="wrap room-message">
        <h1 role="status">{message}</h1>
        <a className="button" href="#">
          <ArrowLeft size={17} />
          Back to Pulse
        </a>
      </main>
    );
  }

  const host = identity ? room.host.isEqual(identity) : false;
  const history = [...data.polls].sort(
    (a, b) =>
      Number(
        b.openedAt.microsSinceUnixEpoch - a.openedAt.microsSinceUnixEpoch
      ) || Number(b.id - a.id)
  );
  const live = history.find(p => p.open);
  const poll =
    history.find(p => p.id === actions.historyId) ?? live ?? history[0];

  function switchPanel(next: boolean) {
    setQuestionsOpen(next);
    window.scrollTo({ top: 0 });
  }

  return (
    <main className="room wrap">
      <div className="room-top" data-host={host}>
        <div className="room-heading">
          <h1>{room.title}</h1>
          <p className="room-meta">
            {host ? (
              <>
                <Crown size={16} />
                Host
              </>
            ) : (
              <>
                <UserRound size={16} />
                Audience
              </>
            )}
            <span>
              Room <strong>{code}</strong>
            </span>
            {isActive && <Presence online={data.attendance.online} />}
          </p>
        </div>
        <Reactions code={code} stage={reactionTarget} />
        <div className="room-actions">
          {host && (
            <button
              className="button"
              aria-label="Present"
              onClick={() =>
                present(
                  questionsOpen &&
                    window.matchMedia('(max-width: 850px)').matches
                    ? 'questions'
                    : poll
                      ? 'poll'
                      : 'join'
                )
              }
            >
              <Presentation size={18} />
              <span>Present</span>
            </button>
          )}
          <ShareRoom code={code} />
        </div>
      </div>
      <div className="room-tabs" role="group" aria-label="Room view">
        <button
          aria-pressed={!questionsOpen}
          onClick={() => switchPanel(false)}
        >
          <ChartColumn size={18} /> Polls{' '}
          {live && <span className="live-dot" aria-label="Live" />}
        </button>
        <button aria-pressed={questionsOpen} onClick={() => switchPanel(true)}>
          <MessagesSquare size={18} /> Q&amp;A{' '}
          <span>{data.questions.filter(q => !q.answered).length}</span>
        </button>
      </div>
      <fieldset
        className="panels"
        data-questions={questionsOpen}
        disabled={!isActive}
      >
        <Polls
          drafts={data.drafts}
          attendance={data.attendance}
          host={host}
          history={history}
          poll={poll}
          actions={actions}
          votes={data.votes}
        />
        <Questions
          onPresent={present}
          code={code}
          host={host}
          questions={data.questions}
          upvotes={data.upvotes}
        />
      </fieldset>
      {host && (
        <dialog
          className="stage"
          ref={stage}
          aria-label="Presentation"
          onClose={() => setPresentation(null)}
        >
          {presentation !== null && (
            <Stage
              reactionTarget={setReactionTarget}
              actions={actions}
              next={data.drafts[0]?.id}
              live={live}
              attendance={data.attendance}
              initialView={presentation}
              room={room}
              poll={poll}
              questions={data.questions}
              onExit={() => stage.current?.close()}
            />
          )}
        </dialog>
      )}
    </main>
  );
}
