import type { ReactNode } from 'react';
import { useSession } from '../board/session.ts';
import type { Tray } from '../board/ui.ts';
import { useStore } from '../util/store.ts';

/** Opens and closes one tray. */
export const TrayButton = ({
  tray,
  label,
  shortcut,
  className = 'icon-button',
  children,
}: {
  tray: Tray;
  label: string;
  shortcut?: string;
  className?: string;
  children: ReactNode;
}) => {
  const s = useSession();
  const open = useStore(s.ui, u => u.tray === tray);
  const online = useStore(s.online);
  return (
    <button
      className={open ? `${className} on` : className}
      aria-label={shortcut ? `${label} (${shortcut})` : label}
      aria-expanded={open}
      data-tip={label}
      data-key={shortcut}
      disabled={!online}
      onClick={() => s.ui.patch({ tray: open ? undefined : tray })}
    >
      {children}
    </button>
  );
};

/** A list of choices that closes once one is picked. */
export const TrayMenu = ({
  label,
  options,
}: {
  label: string;
  options: { label: string; pick: () => void }[];
}) => {
  const s = useSession();
  return (
    <div className="panel top-menu" role="menu" aria-label={label}>
      {options.map(o => (
        <button
          key={o.label}
          className="text-button"
          role="menuitem"
          onClick={() => {
            s.ui.patch({ tray: undefined });
            o.pick();
          }}
        >
          {o.label}
        </button>
      ))}
    </div>
  );
};
