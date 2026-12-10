import { useEffect, useRef, useState, type KeyboardEvent } from 'react';
import { TEXT_LENGTH, TITLE_LENGTH } from '../../spacetimedb/src/limits.ts';
import { useSelection } from '../board/selection.ts';
import { useSession } from '../board/session.ts';

const SEND_MS = 250;

/** Edits an item's text in place. Typing is sent as you go. */
export const TextEditor = ({
  itemId,
  text,
  className,
  onTab,
  title = false,
}: {
  itemId: bigint;
  text: string;
  className: string;
  /** Starts the next note: to the right, or below with Shift. */
  onTab?: (below: boolean) => Promise<void>;
  /** One short line: Enter ends the edit. */
  title?: boolean;
}) => {
  const s = useSession();
  const { call, ui } = s;
  const held = useSelection(s).includes(itemId);
  const [value, setValue] = useState(text);
  const [handing, setHanding] = useState(false);
  const sent = useRef(text);
  const latest = useRef(text);
  const timer = useRef<ReturnType<typeof setTimeout>>();
  const flush = useRef(() => {});

  useEffect(() => {
    flush.current = () => {
      clearTimeout(timer.current);
      timer.current = undefined;
      if (latest.current === sent.current) return;
      sent.current = latest.current;
      void call('editText', { itemId, text: latest.current });
    };
    return () => flush.current();
  }, [call, itemId]);

  // A press elsewhere may change the selection, so the text goes first.
  useEffect(() => {
    const first = () => flush.current();
    document.addEventListener('pointerdown', first, true);
    return () => document.removeEventListener('pointerdown', first, true);
  }, []);

  // The sweep frees idle holds, and someone else may take the item.
  useEffect(() => {
    if (!held && ui.get().editing === itemId) ui.patch({ editing: undefined });
  }, [held, ui, itemId]);

  const change = (next: string) => {
    setValue(next);
    latest.current = next;
    timer.current ??= setTimeout(() => flush.current(), SEND_MS);
  };

  const keyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    e.stopPropagation();
    if (e.key === 'Escape' || (e.key === 'Enter' && title)) {
      e.preventDefault();
      ui.patch({ editing: undefined });
    } else if (e.key === 'Tab' && onTab) {
      e.preventDefault();
      if (handing) return;
      // Sent while this item is still held; the next one takes the hold, so
      // typing waits for its editor.
      flush.current();
      setHanding(true);
      void onTab(e.shiftKey).finally(() => setHanding(false));
    }
  };

  return (
    <textarea
      className={className}
      value={value}
      maxLength={title ? TITLE_LENGTH : TEXT_LENGTH}
      readOnly={handing}
      autoFocus
      aria-label="Text"
      onFocus={e =>
        e.currentTarget.setSelectionRange(value.length, value.length)
      }
      onChange={e => change(e.target.value)}
      onKeyDown={keyDown}
      onBlur={() => ui.patch({ editing: undefined })}
      onPointerDown={e => e.stopPropagation()}
    />
  );
};
