import { useState } from 'react';
import {
  ArrowUp,
  ChartColumn,
  EyeOff,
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
import type { Poll, Question, Room } from './module_bindings/types';
import { Presence } from './Audience';
import { PollControls } from './panels/PollControls';
import { Countdown, PollStatus, type Participation } from './panels/PollStatus';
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
  attendance: Participation;
  questions: Question[];
  reactionTarget: (node: HTMLDivElement | null) => void;
  onExit: () => void;
};

export function Stage({
  room,
  poll,
  questions,
  initialView,
  actions,
  live,
  next,
  attendance,
  onExit,
  reactionTarget,
}: StageProps) {
  const { isActive } = useSpacetimeDB();
  const [view, setView] = useState(initialView);
  const featured = questions.find(q => q.id === view && !q.answered);
  const controls = !live || live.id === poll?.id;
  const top = questions
    .filter(q => !q.answered)
    .sort((a, b) => b.upvotes - a.upvotes || Number(b.id - a.id))
    .slice(0, 3);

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
    <div className="stage-inner" data-join={view === 'join'}>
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
          key={String(view)}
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
                <div className="eyebrow">
                  {poll.open && isActive && <Radio size={19} />}
                  {poll.open
                    ? isActive
                      ? 'Live poll'
                      : 'Poll'
                    : poll.hidden
                      ? 'Voting closed'
                      : 'Final results'}
                  {poll.hidden && (
                    <span className="sealed">
                      <EyeOff size={18} />
                      Results hidden
                    </span>
                  )}
                </div>
                <h2>{poll.prompt}</h2>
              </div>
              <Countdown poll={poll} />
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
