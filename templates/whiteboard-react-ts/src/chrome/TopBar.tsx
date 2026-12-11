import { useEffect, type CSSProperties } from 'react';
import type { Commands } from '../board/commands.ts';
import { usePeople } from '../board/people.ts';
import { useSession } from '../board/session.ts';
import { useStore } from '../util/store.ts';
import { Icon, ICONS } from './Icon.tsx';
import { PeopleList, SpotlightButton } from './People.tsx';
import { TimerMenu, TimerPill } from './Timer.tsx';
import { TipButton } from './Tooltip.tsx';
import { TrayButton } from './Tray.tsx';
import { VoteMenu, VotePill } from './Voting.tsx';

/** Avatars beyond this show as a count. */
const SHOWN = 4;

const Status = () => {
  const s = useSession();
  const latency = useStore(s.latency);
  const online = useStore(s.online);
  return (
    <span className="status" data-offline={!online || undefined}>
      <span className="status-dot" />
      <span className="sr-only">{online ? 'Round trip' : 'Reconnecting'}</span>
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
  const following = useStore(s.ui, u => u.following);
  const followed = people.find(p => p.id === following);
  const shown = people.length > SHOWN ? people.slice(0, SHOWN - 1) : people;
  const more = people.length - shown.length;
  // The tray outlives its button when people leave.
  useEffect(() => {
    if (!more && s.ui.get().tray === 'people') s.ui.patch({ tray: undefined });
  }, [s, more]);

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
        <TipButton tip="Leave board" onClick={onLeave}>
          <Icon d={ICONS.leave} size={20} />
        </TipButton>
        <span className="divider" />
        <span className="code">{s.code}</span>
        <TipButton tip="Copy link" onClick={copyLink}>
          <Icon d={ICONS.link} size={20} />
        </TipButton>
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
            <button className="text-button compact" onClick={s.stopFollowing}>
              Stop
            </button>
          </div>
        )}
      </div>

      <div className="panel top-right">
        <div className="avatars">
          {shown.map(p => {
            const on = p.id === following;
            return (
              <button
                key={p.id.toString()}
                className="avatar"
                data-me={p.me || undefined}
                data-following={on || undefined}
                style={{ '--paint': p.paint } as CSSProperties}
                aria-label={
                  p.me
                    ? `${p.name} (you)`
                    : on
                      ? `Following ${p.name}`
                      : `Follow ${p.name}`
                }
                data-tip={p.me ? `${p.name} (you)` : p.name}
                aria-pressed={p.me ? undefined : on}
                onClick={p.me ? undefined : () => run.toggleFollow(p.id)}
              >
                {p.initial}
              </button>
            );
          })}
          {more > 0 && (
            <TrayButton
              tray="people"
              label={`${more} more people`}
              className="avatar more"
              menu={
                <div
                  className="panel menu people-menu"
                  role="group"
                  aria-label="People"
                >
                  <PeopleList run={run} />
                </div>
              }
            >
              +{more}
            </TrayButton>
          )}
        </div>
        <TrayButton tray="timer" label="Timer" menu={<TimerMenu />}>
          <Icon d={ICONS.timer} size={20} />
        </TrayButton>
        <TrayButton tray="vote" label="Vote" menu={<VoteMenu />}>
          <Icon d={ICONS.vote} size={20} />
        </TrayButton>
        <SpotlightButton run={run} />
        <button className="text-button" onClick={run.exportPng}>
          <Icon d={ICONS.export} size={18} />
          Export
        </button>
        <Status />
      </div>
    </header>
  );
};
