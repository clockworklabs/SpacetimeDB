import { type ReactNode, useEffect, useState } from 'react';
import {
  ArrowUp,
  ChartColumn,
  MessagesSquare,
  QrCode,
  Quote,
  Radio,
  Scan,
  WifiOff,
  X,
} from 'lucide-react';
import { QRCodeSVG } from 'qrcode.react';
import { useSpacetimeDB } from 'spacetimedb/react';
import type {
  Poll,
  Question,
  Room,
  RoomActivity,
} from './module_bindings/types';
import { Presence } from './Audience';
import { PollControls } from './panels/PollControls';
import { PollPhase, PollStatus } from './panels/PollStatus';
import type { PollActions } from './panels/usePollActions';
import { Results } from './panels/Results';
import { Signal } from './Signal';
import './stage.css';

// A question ID keeps the spotlight on the same question as the ranking changes.
export type StageView = 'join' | 'poll' | 'questions' | bigint;

type StageProps = {
  room: Room;
  initialView: StageView;
  poll?: Poll;
  actions: PollActions;
  live?: Poll;
  next?: bigint;
  attendance: RoomActivity;
  countdown: ReactNode;
  openQuestions: readonly Question[];
  reactionTarget: (node: HTMLDivElement | null) => void;
  onExit: () => void;
};

export function Stage({
  room,
  poll,
  openQuestions,
  initialView,
  actions,
  live,
  next,
  attendance,
  countdown,
  onExit,
  reactionTarget,
}: StageProps) {
  const { isActive } = useSpacetimeDB();
  const [view, setView] = useState(initialView);
  const [idle, setIdle] = useState(false);

  useEffect(() => {
    let timer: number;
    function showControls() {
      setIdle(false);
      window.clearTimeout(timer);
      timer = window.setTimeout(() => setIdle(true), 3500);
    }
    showControls();
    window.addEventListener('pointermove', showControls);
    window.addEventListener('keydown', showControls);
    return () => {
      window.clearTimeout(timer);
      window.removeEventListener('pointermove', showControls);
      window.removeEventListener('keydown', showControls);
    };
  }, [view, poll?.id, poll?.open, poll?.hidden]);

  const featured = openQuestions.find(q => q.id === view);
  const controls = !live || live.id === poll?.id;
  const top = openQuestions.slice(0, 3);

  const showingPoll = view === 'poll' && poll;
  const invitation = (
    <aside>
      <QRCodeSVG
        value={location.href}
        size={360}
        marginSize={4}
        title="Scan to join the room"
      />
      <span className="eyebrow">
        <span className="scan-label">Scan to join</span>
        <span className="room-label">Room code</span>
      </span>
      <strong className="code">{room.code}</strong>
    </aside>
  );

  return (
    <div
      className="stage-inner"
      data-join={view === 'join'}
      data-idle={idle && !actions.error}
    >
      <header>
        <img width="38" height="38" src="/pulse.svg" alt="Pulse" />
        <strong>{view === 'join' ? 'Pulse' : room.title}</strong>
        <div className="activity-strip" ref={reactionTarget}>
          <Signal />
        </div>
        {isActive && <Presence online={attendance.online} />}
        <button
          className="icon-button"
          aria-label="Exit presentation"
          onClick={onExit}
        >
          <X />
        </button>
      </header>
      {!isActive && (
        <div className="stage-offline" role="alert">
          <WifiOff size={18} />
          Reconnecting. Live updates paused.
        </div>
      )}
      <div className="stage-screen">
        <section
          key={showingPoll ? `poll-${poll.id}` : String(view)}
          className={showingPoll ? 'stage-poll' : undefined}
        >
          {view === 'join' ? (
            <>
              <div className="eyebrow">
                <Radio /> Join the room
              </div>
              <h2 className="spotlight">{room.title}</h2>
              <p>Scan the QR code or enter the room code in Pulse.</p>
            </>
          ) : showingPoll ? (
            <>
              <div className="stage-title">
                <div className="poll-meta" role="status">
                  <PollPhase poll={poll} />
                  {!poll.open && poll.hidden && (
                    <span className="sealed">
                      Waiting for the host to reveal results
                    </span>
                  )}
                </div>
                <h2>{poll.prompt}</h2>
              </div>
              {countdown}
              <Results key={poll.id.toString()} poll={poll} />
              {invitation}
              <PollStatus poll={poll} attendance={attendance} />
            </>
          ) : featured ? (
            <>
              <div className="eyebrow">
                <Quote /> Audience question
              </div>
              <h2
                className={featured.text.length < 85 ? 'spotlight' : undefined}
              >
                {featured.text}
              </h2>
              <div className="featured-count">
                <ArrowUp />
                {featured.upvotes}{' '}
                {featured.upvotes === 1 ? 'upvote' : 'upvotes'}
                <button className="button" onClick={() => setView('questions')}>
                  All questions
                </button>
              </div>
            </>
          ) : (
            <>
              <h2>Audience questions</h2>
              {top.length ? (
                top.map(q => (
                  <button
                    className="stage-question"
                    key={String(q.id)}
                    onClick={() => setView(q.id)}
                    title="Spotlight this question"
                  >
                    <span>
                      <ArrowUp size={22} />
                      {q.upvotes}
                    </span>
                    {q.text}
                    <Scan size={22} />
                  </button>
                ))
              ) : (
                <p>Join the room to ask a question.</p>
              )}
            </>
          )}
        </section>
        {!showingPoll && invitation}
      </div>
      <div className="stage-toolbar">
        <div className="switch" role="group" aria-label="Presentation view">
          <button
            aria-pressed={view === 'join'}
            onClick={() => setView('join')}
          >
            <QrCode size={17} />
            Join
          </button>
          {poll && (
            <button
              aria-pressed={view === 'poll'}
              onClick={() => setView('poll')}
            >
              <ChartColumn size={17} />
              Poll
            </button>
          )}
          <button
            aria-pressed={view === 'questions' || typeof view === 'bigint'}
            onClick={() => setView('questions')}
          >
            <MessagesSquare size={17} />
            Q&amp;A
          </button>
        </div>
        {controls &&
          isActive &&
          ((view === 'poll' && poll) ||
            (view === 'join' && !live && next !== undefined)) && (
            <div className="present-controls">
              <PollControls
                actions={actions}
                poll={view === 'poll' ? poll : undefined}
                next={next}
                onLaunch={() => setView('poll')}
              />
              {actions.error && (
                <span className="error" role="alert">
                  {actions.error}
                </span>
              )}
            </div>
          )}
      </div>
    </div>
  );
}
