import {
  useLayoutEffect,
  useRef,
  useState,
  type CSSProperties,
  type KeyboardEvent,
  type ReactNode,
  type RefObject,
} from 'react';
import { createPortal } from 'react-dom';
import { useSession } from '../board/session.ts';
import type { Tray } from '../board/ui.ts';
import { useStore } from '../util/store.ts';
import { TipButton } from './Tooltip.tsx';

const GAP = 8;

// In the page body, since panels clip what they hold.
const Dropdown = ({
  anchor,
  children,
}: {
  anchor: RefObject<HTMLElement>;
  children: ReactNode;
}) => {
  const [at, setAt] = useState<CSSProperties>();
  const box = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const el = box.current!;
    el.querySelector('button')?.focus();
    return () => {
      if (el.contains(document.activeElement)) anchor.current?.focus();
    };
  }, [anchor]);
  useLayoutEffect(() => {
    const place = () => {
      const r = anchor.current?.getBoundingClientRect();
      // A hidden button leaves the menu where the stylesheet puts it.
      setAt(
        r?.width
          ? { top: r.bottom + GAP, right: innerWidth - r.right }
          : undefined
      );
    };
    place();
    window.addEventListener('resize', place);
    return () => window.removeEventListener('resize', place);
  }, [anchor]);
  const arrows = (e: KeyboardEvent) => {
    const step = { ArrowDown: 1, ArrowUp: -1 }[e.key];
    if (!step) return;
    e.preventDefault();
    const buttons = [...box.current!.querySelectorAll('button')];
    const i = buttons.indexOf(document.activeElement as HTMLButtonElement);
    buttons.at((i + step) % buttons.length)?.focus();
  };
  return createPortal(
    <div className="dropdown" ref={box} style={at} onKeyDown={arrows}>
      {children}
    </div>,
    document.body
  );
};

/** Opens a tray, and shows `menu` under the button while it's open. */
export const TrayButton = ({
  tray,
  label,
  shortcut,
  className = 'icon-button',
  menu,
  children,
}: {
  tray: Tray;
  label: string;
  shortcut?: string;
  className?: string;
  menu?: ReactNode;
  children: ReactNode;
}) => {
  const s = useSession();
  const open = useStore(s.ui, u => u.tray === tray);
  const online = useStore(s.online);
  const button = useRef<HTMLButtonElement>(null);
  return (
    <>
      <TipButton
        ref={button}
        className={open ? `${className} on` : className}
        tip={label}
        keys={shortcut}
        aria-expanded={open}
        disabled={!online}
        onClick={() => s.ui.patch({ tray: open ? undefined : tray })}
      >
        {children}
      </TipButton>
      {open && online && menu && <Dropdown anchor={button}>{menu}</Dropdown>}
    </>
  );
};

export const TrayMenu = ({
  label,
  options,
}: {
  label: string;
  options: { label: string; pick: () => void }[];
}) => {
  const s = useSession();
  return (
    <div className="panel menu" role="menu" aria-label={label}>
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
