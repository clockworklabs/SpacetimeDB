import {
  ArrowUp,
  ArrowUpWideNarrow,
  Check,
  ChevronDown,
  MessagesSquare,
  MessageSquarePlus,
  Scan,
  Send,
  Undo2,
  VenetianMask,
} from 'lucide-react';
import { type FormEvent, useId, useState } from 'react';
import { useReducer } from 'spacetimedb/react';
import { QUESTION_LIMIT } from '../../spacetimedb/src/limits';
import { reducers } from '../module_bindings';
import type { Question } from '../module_bindings/types';
import { Orbit } from './Orbit';

type QuestionsProps = {
  onPresent: (id: bigint) => void;
  code: string;
  host: boolean;
  questions: readonly Question[];
  upvotes: readonly { questionId: bigint }[];
};

export function Questions({
  code,
  host,
  questions,
  upvotes,
  onPresent,
}: QuestionsProps) {
  const askQuestion = useReducer(reducers.askQuestion);
  const toggleUpvote = useReducer(reducers.toggleUpvote);
  const setAnswered = useReducer(reducers.setAnswered);
  const titleId = useId();
  const countId = useId();
  const [draft, setDraft] = useState('');
  const [sending, setSending] = useState(false);
  const [posted, setPosted] = useState(false);
  const [askError, setAskError] = useState('');
  const [actionError, setActionError] = useState('');
  const [updating, setUpdating] = useState(false);
  const [sort, setSort] = useState<'top' | 'recent'>('top');
  const [showAnswered, setShowAnswered] = useState(false);

  const votedIds = new Set(upvotes.map(vote => vote.questionId));
  const answeredCount = questions.filter(question => question.answered).length;
  const visible = questions.filter(
    question => question.answered === showAnswered
  );
  visible.sort((a, b) => {
    if (sort === 'top' && a.upvotes !== b.upvotes) return b.upvotes - a.upvotes;
    // The server assigns IDs in the order questions are posted.
    return Number(b.id - a.id);
  });

  async function ask(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const text = draft.trim();
    if (!text || sending) return;

    setSending(true);
    setAskError('');
    try {
      await askQuestion({ code, text });
      setDraft('');
      setPosted(true);
      setShowAnswered(false);
    } catch (cause) {
      setAskError(
        cause instanceof Error ? cause.message : 'Could not post question.'
      );
    } finally {
      setSending(false);
    }
  }

  async function update(action: () => Promise<void>) {
    if (updating) return;
    setUpdating(true);
    setActionError('');
    try {
      await action();
    } catch (cause) {
      setActionError(
        cause instanceof Error ? cause.message : 'Could not update question.'
      );
    } finally {
      setUpdating(false);
    }
  }

  return (
    <section className="panel questions" aria-labelledby={titleId}>
      <header className="panel-header">
        <MessagesSquare size={22} />
        <h2 id={titleId}>Q&amp;A</h2>
      </header>
      <form className="question-compose" onSubmit={ask}>
        <span className="anonymous">
          <VenetianMask size={17} /> Anonymous
        </span>
        <textarea
          aria-label="Ask a question"
          placeholder="Ask a question…"
          rows={2}
          maxLength={QUESTION_LIMIT}
          aria-describedby={countId}
          value={draft}
          onChange={event => {
            setDraft(event.target.value);
            setPosted(false);
          }}
          disabled={sending}
          required
        />
        <div className="question-compose-actions">
          <span className="question-character-count" id={countId}>
            {posted ? (
              <span role="status">
                <Check size={15} /> Posted
              </span>
            ) : (
              <>
                {draft.length} / {QUESTION_LIMIT}
              </>
            )}
          </span>
          <button
            type="submit"
            className="button primary"
            disabled={sending || !draft.trim()}
          >
            <Send size={15} aria-hidden="true" />
            {sending ? 'Posting…' : 'Post question'}
          </button>
        </div>
        {askError && (
          <p className="room-panel-error" role="alert">
            {askError}
          </p>
        )}
      </form>

      <div className="questions-toolbar">
        <div
          className="questions-filter"
          role="group"
          aria-label="Filter questions"
        >
          <button
            type="button"
            aria-pressed={!showAnswered}
            onClick={() => setShowAnswered(false)}
          >
            Open <span>{questions.length - answeredCount}</span>
          </button>
          <button
            type="button"
            aria-pressed={showAnswered}
            onClick={() => setShowAnswered(true)}
          >
            Answered <span>{answeredCount}</span>
          </button>
        </div>
        <label className="menu-select">
          <ArrowUpWideNarrow size={16} />
          {sort === 'top' ? 'Top' : 'Recent'}
          <ChevronDown size={14} />
          <select
            aria-label="Sort questions"
            value={sort}
            onChange={event =>
              setSort(event.target.value === 'recent' ? 'recent' : 'top')
            }
          >
            <option value="top">Top</option>
            <option value="recent">Recent</option>
          </select>
        </label>
      </div>

      {visible.length ? (
        <ul
          className="questions-list"
          aria-label={showAnswered ? 'Answered questions' : 'Open questions'}
        >
          {visible.map(question => {
            const voted = votedIds.has(question.id);
            return (
              <li className="question-card" key={question.id.toString()}>
                <button
                  type="button"
                  className="question-upvote"
                  aria-label={`Upvote “${question.text}” (${question.upvotes} ${question.upvotes === 1 ? 'vote' : 'votes'})`}
                  aria-pressed={voted}
                  aria-disabled={updating}
                  onClick={() =>
                    void update(() =>
                      toggleUpvote({ code, questionId: question.id })
                    )
                  }
                >
                  <ArrowUp size={16} aria-hidden="true" />
                  {question.upvotes}
                </button>
                <div className="question-card-body">
                  <p>{question.text}</p>
                  {host && (
                    <div className="moderation">
                      <button
                        type="button"
                        aria-disabled={updating}
                        onClick={() =>
                          void update(() =>
                            setAnswered({
                              code,
                              questionId: question.id,
                              answered: !question.answered,
                            })
                          )
                        }
                      >
                        {question.answered ? (
                          <>
                            <Undo2 size={14} aria-hidden="true" /> Move to open
                          </>
                        ) : (
                          <>
                            <Check size={14} aria-hidden="true" /> Mark answered
                          </>
                        )}
                      </button>
                      {!question.answered && (
                        <button
                          type="button"
                          onClick={() => onPresent(question.id)}
                        >
                          <Scan size={15} /> Spotlight
                        </button>
                      )}
                    </div>
                  )}
                </div>
              </li>
            );
          })}
        </ul>
      ) : (
        <div className="empty">
          <Orbit icon={MessageSquarePlus} />
          <h3>
            {showAnswered
              ? 'No answered questions'
              : questions.length
                ? 'No open questions'
                : 'No questions yet'}
          </h3>
          {!showAnswered && (
            <p>
              {questions.length
                ? 'Ask another question above.'
                : 'Be the first to ask a question.'}
            </p>
          )}
        </div>
      )}
      {actionError && (
        <p className="room-panel-error" role="alert">
          {actionError}
        </p>
      )}
    </section>
  );
}
