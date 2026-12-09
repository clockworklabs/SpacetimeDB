import { useEffect } from 'react';
import { TOOLS, type ToolId } from '../tools/index.ts';
import type { Commands } from './commands.ts';
import type { Session } from './session.ts';

const typing = (target: EventTarget | null) =>
  target instanceof HTMLInputElement ||
  target instanceof HTMLTextAreaElement ||
  (target instanceof HTMLElement && target.isContentEditable);

const toolByKey = new Map(
  Object.entries(TOOLS).map(([id, t]) => [t.key.toLowerCase(), id as ToolId])
);

const NUDGE: Record<string, [number, number]> = {
  arrowleft: [-1, 0],
  arrowright: [1, 0],
  arrowup: [0, -1],
  arrowdown: [0, 1],
};

/** The action for a key press, if it has one. */
const actionFor = (
  e: KeyboardEvent,
  s: Session,
  run: Commands
): (() => void) | undefined => {
  const k = e.key.toLowerCase();
  const mod = e.ctrlKey || e.metaKey;
  const ui = s.ui.get();

  if (e.shiftKey && e.code === 'Digit1') return run.fit;
  if (e.shiftKey && e.code === 'Digit0') return run.resetZoom;
  if (!mod && (k === '+' || k === '=')) return run.zoomIn;
  if (!mod && k === '-') return run.zoomOut;
  if (k === 'escape') {
    if (ui.tray || ui.chatting || ui.menuOpen) {
      return () =>
        s.ui.patch({ tray: undefined, chatting: false, menuOpen: false });
    }
    if (ui.following !== undefined) return s.stopFollowing;
    return () => {
      s.ui.patch({ link: undefined });
      run.clearSelection();
    };
  }
  if (!s.online.get()) return undefined;

  if (ui.tray === 'reactions' && /^[1-9]$/.test(e.key)) {
    return () => {
      run.react(Number(e.key) - 1);
      s.ui.patch({ tray: undefined });
    };
  }
  if (mod) {
    if (k === 'z') return e.shiftKey ? run.redo : run.undo;
    if (k === 'y') return run.redo;
    if (k === 'a') return run.selectAll;
    if (k === 'd') return run.duplicate;
    if (e.key === ']') return run.bringToFront;
    return undefined;
  }
  if (e.altKey) return undefined;
  if (k === 'delete' || k === 'backspace') return run.remove;
  if (k === 'enter') return run.editSelected;
  if (k === '/') return () => s.ui.patch({ chatting: true, tray: undefined });
  if (k === 'r')
    return () =>
      s.ui.patch({ tray: ui.tray === 'reactions' ? undefined : 'reactions' });
  if (NUDGE[k]) {
    const step = e.shiftKey ? 10 : 1;
    return () => run.nudge(NUDGE[k][0] * step, NUDGE[k][1] * step);
  }
  const tool = toolByKey.get(k);
  if (tool && !e.shiftKey) return () => s.ui.patch({ tool, tray: undefined });
  return undefined;
};

/** Board shortcuts and the clipboard. Editing keys do nothing while offline. */
export const useKeys = (s: Session, run: Commands) => {
  useEffect(() => {
    const keyDown = (e: KeyboardEvent) => {
      if (typing(e.target) || e.defaultPrevented) return;
      const action = actionFor(e, s, run);
      if (!action) return;
      e.preventDefault();
      action();
    };
    const copy = (e: ClipboardEvent) => {
      if (typing(e.target)) return;
      const text = run.copy();
      if (text === undefined) return;
      e.preventDefault();
      e.clipboardData?.setData('text/plain', text);
    };
    const paste = (e: ClipboardEvent) => {
      if (typing(e.target) || !s.online.get()) return;
      const files = [...(e.clipboardData?.files ?? [])];
      if (files.some(f => f.type.startsWith('image/'))) {
        e.preventDefault();
        run.addImages(
          files,
          s.cursor.known ? { x: s.cursor.x, y: s.cursor.y } : undefined
        );
        return;
      }
      const text = e.clipboardData?.getData('text/plain');
      if (!text) return;
      e.preventDefault();
      run.paste(text);
    };

    window.addEventListener('keydown', keyDown);
    window.addEventListener('copy', copy);
    window.addEventListener('paste', paste);
    return () => {
      window.removeEventListener('keydown', keyDown);
      window.removeEventListener('copy', copy);
      window.removeEventListener('paste', paste);
    };
  }, [s, run]);
};
