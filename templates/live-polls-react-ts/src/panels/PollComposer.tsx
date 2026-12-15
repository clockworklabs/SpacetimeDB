import {
  ArrowUpRight,
  ChevronDown,
  Coffee,
  EyeOff,
  Gauge,
  ListChecks,
  ListPlus,
  Plus,
  Radio,
  Timer,
  X,
} from 'lucide-react';
import { type FormEvent, useId, useRef, useState } from 'react';
import {
  MAX_OPTIONS,
  OPTION_LIMIT,
  POLL_DURATIONS,
  PROMPT_LIMIT,
} from '../../spacetimedb/src/limits';
import './composer.css';

const starters = [
  {
    icon: ListChecks,
    name: 'Agenda',
    prompt: 'What should we cover next?',
    options: ['Live demo', 'Behind the scenes', 'Audience Q&A'],
  },
  {
    icon: Gauge,
    name: 'Check-in',
    prompt: 'How is the pace so far?',
    options: ['Too slow', 'Just right', 'Too fast'],
  },
  {
    icon: Coffee,
    name: 'Icebreaker',
    prompt: 'What’s fueling you today?',
    options: ['Coffee', 'Tea', 'Water', 'Pure ambition'],
  },
];

export type PollDraft = {
  prompt: string;
  options: string[];
  seconds: number;
  hidden: boolean;
};

type PollComposerProps = {
  disabled: boolean;
  showStarters: boolean;
  hasLivePoll: boolean;
  onCreate: (draft: PollDraft, queue: boolean) => Promise<void>;
};

export function PollComposer({
  disabled,
  onCreate,
  showStarters,
  hasLivePoll,
}: PollComposerProps) {
  const dialog = useRef<HTMLDialogElement>(null);
  const promptField = useRef<HTMLTextAreaElement>(null);
  const titleId = useId();
  const promptId = useId();
  const durationName = useId();
  const [prompt, setPrompt] = useState('');
  const [options, setOptions] = useState(['', '']);
  const [seconds, setSeconds] = useState(0);
  const [queueOnly, setQueueOnly] = useState(false);
  const canStart = !hasLivePoll && !queueOnly;
  const [hidden, setHidden] = useState(false);
  const [sending, setSending] = useState<'start' | 'queue' | null>(null);
  const [error, setError] = useState('');
  const trimmedOptions = options.map(option => option.trim());
  const filled = trimmedOptions.every(Boolean);
  const duplicate =
    filled &&
    new Set(trimmedOptions.map(option => option.toLowerCase())).size <
      options.length;
  const busy = sending !== null;
  const cannotCreate =
    !prompt.trim() || !filled || duplicate || busy || disabled;

  function open(starter?: (typeof starters)[number]) {
    setPrompt(starter?.prompt ?? '');
    setOptions(starter?.options ?? ['', '']);
    setError('');
    if (!dialog.current?.open) {
      // Closing the live poll must not change what Enter does in an open dialog.
      setQueueOnly(hasLivePoll);
      setSeconds(0);
      setHidden(false);
      dialog.current?.showModal();
    }
    promptField.current?.focus();
  }

  async function create(queue: boolean) {
    if (cannotCreate || (!queue && !canStart)) return;

    setSending(queue ? 'queue' : 'start');
    setError('');
    try {
      await onCreate(
        { prompt: prompt.trim(), options: trimmedOptions, seconds, hidden },
        queue
      );
      dialog.current?.close();
    } catch (cause) {
      setError(
        cause instanceof Error
          ? cause.message
          : queue
            ? 'Could not add poll to queue.'
            : 'Could not start poll.'
      );
    } finally {
      setSending(null);
    }
  }

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    void create(!canStart);
  }

  return (
    <>
      <button
        type="button"
        className={showStarters ? 'button primary' : 'button'}
        disabled={disabled || busy}
        onClick={() => open()}
      >
        <Plus size={16} aria-hidden="true" />
        New poll
      </button>
      {showStarters && (
        <div className="starters">
          <p className="eyebrow">Start from a template</p>
          {starters.map(({ name, icon: Icon, prompt }, i) => (
            <button
              type="button"
              key={name}
              disabled={disabled || busy}
              onClick={() => open(starters[i])}
            >
              <span className="tile">
                <Icon size={21} />
              </span>
              <span>
                <strong>{name}</strong>
                {prompt}
              </span>
              <ArrowUpRight size={17} />
            </button>
          ))}
        </div>
      )}
      <dialog
        className="dialog poll-composer"
        ref={dialog}
        aria-labelledby={titleId}
        onCancel={event => {
          if (busy) event.preventDefault();
        }}
      >
        <form onSubmit={submit}>
          <div className="poll-composer-heading">
            <div className="poll-composer-title">
              <span className="tile">
                <ListChecks size={19} aria-hidden="true" />
              </span>
              <h2 id={titleId}>New poll</h2>
            </div>
            <button
              type="button"
              className="icon-button"
              aria-label="Close poll composer"
              disabled={busy}
              onClick={() => dialog.current?.close()}
            >
              <X size={18} aria-hidden="true" />
            </button>
          </div>

          <div className="prompt-label">
            <label htmlFor={promptId}>Question</label>
            {!showStarters && !prompt && !options.some(Boolean) && (
              <label className="menu-select">
                Use template <ChevronDown size={14} />
                <select
                  aria-label="Use template"
                  value=""
                  onChange={event => open(starters[Number(event.target.value)])}
                >
                  <option value="" disabled>
                    Use template
                  </option>
                  {starters.map(({ name }, i) => (
                    <option key={name} value={i}>
                      {name}
                    </option>
                  ))}
                </select>
              </label>
            )}
          </div>
          <textarea
            ref={promptField}
            id={promptId}
            placeholder="What should we vote on?"
            rows={2}
            maxLength={PROMPT_LIMIT}
            value={prompt}
            onChange={event => setPrompt(event.target.value)}
            disabled={busy}
            required
          />

          <fieldset>
            <legend>Options</legend>
            <div className="poll-composer-options">
              {options.map((option, index) => (
                <div className="poll-composer-option" key={index}>
                  <span aria-hidden="true" className="poll-result-key">
                    {String.fromCharCode(65 + index)}
                  </span>
                  <input
                    aria-label={`Option ${index + 1}`}
                    placeholder={`Option ${index + 1}`}
                    maxLength={OPTION_LIMIT}
                    value={option}
                    onChange={event => {
                      const value = event.target.value;
                      setOptions(previous =>
                        previous.map((text, i) => (i === index ? value : text))
                      );
                    }}
                    disabled={busy}
                    required
                  />
                  {options.length > 2 && (
                    <button
                      type="button"
                      className="icon-button"
                      aria-label={`Remove option ${index + 1}`}
                      disabled={busy}
                      onClick={() =>
                        setOptions(previous =>
                          previous.filter((_, i) => i !== index)
                        )
                      }
                    >
                      <X size={16} aria-hidden="true" />
                    </button>
                  )}
                </div>
              ))}
            </div>
            {options.length < MAX_OPTIONS && (
              <button
                type="button"
                className="button poll-add-option"
                onClick={() => setOptions(previous => [...previous, ''])}
                disabled={busy}
              >
                <Plus size={15} aria-hidden="true" />
                Add option
              </button>
            )}
          </fieldset>

          <div className="poll-composer-settings">
            <fieldset className="poll-composer-timer" disabled={busy}>
              <legend>
                <Timer size={16} aria-hidden="true" /> Timer
              </legend>
              <div className="poll-duration-choices">
                {POLL_DURATIONS.map(duration => (
                  <label className="poll-duration-choice" key={duration}>
                    <input
                      type="radio"
                      name={durationName}
                      value={duration}
                      checked={seconds === duration}
                      onChange={() => setSeconds(duration)}
                      aria-label={
                        duration === 0 ? 'No timer' : `${duration} seconds`
                      }
                    />
                    <span>{duration === 0 ? 'No timer' : `${duration}s`}</span>
                  </label>
                ))}
              </div>
            </fieldset>
            <label className="poll-visibility">
              <EyeOff size={17} aria-hidden="true" />
              <span>Hide results until reveal</span>
              <span className="poll-visibility-switch">
                <input
                  type="checkbox"
                  role="switch"
                  checked={hidden}
                  disabled={busy}
                  onChange={event => setHidden(event.target.checked)}
                />
                <span aria-hidden="true" />
              </span>
            </label>
          </div>

          {duplicate && (
            <p className="room-panel-error">
              Use a different label for each option.
            </p>
          )}
          {error && (
            <p className="room-panel-error" role="alert">
              {error}
            </p>
          )}
          <div className="poll-composer-actions">
            <button
              type="button"
              className="button"
              disabled={busy}
              onClick={() => dialog.current?.close()}
            >
              Cancel
            </button>
            {canStart && (
              <button
                type="button"
                className="button poll-queue-button"
                disabled={cannotCreate}
                onClick={() => void create(true)}
              >
                <ListPlus size={17} aria-hidden="true" />
                {sending === 'queue' ? 'Adding…' : 'Add to queue'}
              </button>
            )}
            <button
              type="submit"
              className="button primary"
              disabled={cannotCreate}
            >
              {canStart ? (
                <>
                  <Radio size={17} aria-hidden="true" />
                  {sending === 'start' ? 'Starting…' : 'Start poll'}
                </>
              ) : (
                <>
                  <ListPlus size={17} aria-hidden="true" />
                  {sending === 'queue' ? 'Adding…' : 'Add to queue'}
                </>
              )}
            </button>
          </div>
        </form>
      </dialog>
    </>
  );
}
