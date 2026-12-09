import type { CSSProperties } from 'react';
import type { Commands } from '../board/commands.ts';
import {
  useMe,
  usePeople,
  useSpotlight,
  type Person,
} from '../board/people.ts';
import { useSession } from '../board/session.ts';
import { useStore } from '../util/store.ts';
import { Icon, ICONS } from './Icon.tsx';
import { TimerButton, TimerMenu, TimerPill } from './Timer.tsx';
import { VoteButton, VoteMenu, VotePill } from './Voting.tsx';

/** Avatars beyond this show as a count. */
const SHOWN = 4;

const Avatar = ({
  person,
  following,
  onClick,
}: {
  person: Person;
  following: boolean;
  onClick?: () => void;
}) => (
  <button
    className="avatar"
    data-me={person.me || undefined}
    data-following={following || undefined}
    style={{ '--paint': person.paint } as CSSProperties}
    aria-label={
      person.me
        ? `${person.name} (you)`
        : following
          ? `Following ${person.name}`
          : `Follow ${person.name}`
    }
    data-tip={person.me ? `${person.name} (you)` : person.name}
    aria-pressed={person.me ? undefined : following}
    onClick={onClick}
  >
    {person.initial}
  </button>
);

export const Status = () => {
  const s = useSession();
  const online = useStore(s.online);
  const latency = useStore(s.latency);
  return (
    <span
      className="status"
      role="status"
      aria-label={online ? 'Round trip' : 'Offline, reconnecting'}
      data-offline={!online || undefined}
    >
      <span className="status-dot" />
      {online ? (latency === undefined ? '— ms' : `${latency} ms`) : 'OFFLINE'}
    </span>
  );
};

export const TopBar = ({
  run,
  onLeave,
}: {
  run: Commands;
  onLeave: () => void;
}) => {
  const s = useSession();
  const people = usePeople(s);
  const me = useMe(s);
  const online = useStore(s.online);
  const following = useStore(s.ui, u => u.following);
  const tray = useStore(s.ui, u => u.tray);
  const spotlight = useSpotlight(s);
  const followed = people.find(p => p.id === following);
  const hidden = people.length - SHOWN;
  const shown = people.slice(0, hidden > 0 ? SHOWN - 1 : SHOWN);
  const mine = spotlight !== undefined && spotlight === me?.id;

  const copyLink = async () => {
    try {
      await navigator.clipboard.writeText(window.location.href);
      s.ui.notify('Link copied');
    } catch {
      s.ui.notify('Copy the address bar to share');
    }
  };

  return (
    <header className="top">
      <div className="panel top-left">
        <button
          className="icon-button"
          aria-label="Leave board"
          data-tip="Leave board"
          onClick={onLeave}
        >
          <Icon d={ICONS.leave} size={20} />
        </button>
        <span className="divider" />
        <span className="code">{s.code}</span>
        <button
          className="icon-button"
          aria-label="Copy link"
          data-tip="Copy link"
          onClick={copyLink}
        >
          <Icon d={ICONS.link} size={20} />
        </button>
      </div>

      <div className="top-center">
        <TimerPill />
        <VotePill />
        {followed && (
          <div
            className="panel follow-pill"
            role="status"
            style={{ '--paint': followed.paint } as CSSProperties}
          >
            <span className="avatar small" aria-hidden="true">
              {followed.initial}
            </span>
            <span className="follow-name">{followed.name}</span>
            <button className="text-button joined" onClick={s.stopFollowing}>
              Stop
            </button>
          </div>
        )}
        {tray === 'timer' && online && <TimerMenu />}
        {tray === 'vote' && online && <VoteMenu />}
      </div>

      <div className="panel top-right">
        <div className="avatars">
          {shown.map(p => (
            <Avatar
              key={p.id.toString()}
              person={p}
              following={p.id === following}
              onClick={
                p.me
                  ? undefined
                  : () =>
                      s.ui.patch({
                        following: p.id === following ? undefined : p.id,
                      })
              }
            />
          ))}
          {hidden > 0 && (
            <span
              className="avatar more"
              aria-label={`${hidden + 1} more people`}
            >
              +{hidden + 1}
            </span>
          )}
        </div>
        <TimerButton />
        <VoteButton />
        <button
          className="text-button"
          aria-pressed={mine}
          disabled={!online || (people.length < 2 && !mine)}
          onClick={() => run.setSpotlight(!mine)}
        >
          <Icon d={ICONS.spotlight} size={18} />
          Spotlight
        </button>
        <button className="text-button" onClick={run.exportPng}>
          <Icon d={ICONS.export} size={18} />
          Export
        </button>
        <Status />
      </div>
    </header>
  );
};
