import { useEffect, useRef, useState } from 'react';
import './GameMenu.css';
import { isMuted, setMuted } from '../motion/sound';

export function GameMenu({
  canConcede,
  onConcede,
}: {
  canConcede: boolean;
  onConcede: () => void;
}) {
  const [open, setOpen] = useState(false);
  const [sound, setSound] = useState(!isMuted());
  const menu = useRef<HTMLDivElement>(null);
  const gear = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    if (!open) return;
    const pressed = (event: PointerEvent) => {
      if (!menu.current?.contains(event.target as Node)) setOpen(false);
    };
    const key = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      setOpen(false);
      gear.current?.focus();
    };
    window.addEventListener('pointerdown', pressed);
    window.addEventListener('keydown', key);
    return () => {
      window.removeEventListener('pointerdown', pressed);
      window.removeEventListener('keydown', key);
    };
  }, [open]);

  return (
    <div className="game-menu" ref={menu}>
      <button
        aria-controls="game-menu-list"
        aria-expanded={open && canConcede}
        aria-label="Game menu"
        className="gear"
        disabled={!canConcede}
        onClick={() => setOpen(!open)}
        ref={gear}
        type="button"
      >
        <svg viewBox="0 0 24 24" aria-hidden="true">
          <path d="M10 1.5h4l.7 3 2.2 1.3 3-.9 2 3.4-2.3 2.2v2.6l2.3 2.2-2 3.4-3-.9-2.2 1.3-.7 3h-4l-.7-3-2.2-1.3-3 .9-2-3.4 2.3-2.2v-2.6L1.1 8.3l2-3.4 3 .9 2.2-1.3z" />
          <circle cx="12" cy="12" r="3.4" />
        </svg>
      </button>
      {open && canConcede && (
        <div className="game-menu-list" id="game-menu-list">
          <button
            aria-pressed={sound}
            className="switch"
            onClick={() => {
              setMuted(sound);
              setSound(!sound);
            }}
            type="button"
          >
            Sound
          </button>
          <button
            className="danger"
            onClick={() => {
              setOpen(false);
              onConcede();
            }}
            type="button"
          >
            Concede
          </button>
        </div>
      )}
    </div>
  );
}
