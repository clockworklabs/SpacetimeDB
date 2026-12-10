import { useEffect, useRef, useState } from 'react';
import { BUBBLE_LENGTH, CHAT_INTERVAL } from '../../spacetimedb/src/limits.ts';
import { toScreen } from '../board/camera.ts';
import { useMe } from '../board/people.ts';
import { useSession } from '../board/session.ts';
import { BUBBLE_MS } from '../config.ts';
import { useStore } from '../util/store.ts';

/** The server refuses messages closer together than its chat interval, so leave some slack. */
const SEND_MS = Number(CHAT_INTERVAL / 1000n) + 50;

/** Types a message beside this tab's cursor; others see it as it is typed. */
export const CursorChat = () => {
  const s = useSession();
  const chatting = useStore(s.ui, u => u.chatting);
  const cam = useStore(s.camera);
  const me = useMe(s);
  const [text, setText] = useState('');
  const sent = useRef('');
  const timer = useRef<ReturnType<typeof setTimeout>>();
  const latest = useRef('');
  const expiry = useRef<ReturnType<typeof setTimeout>>();
  const clearing = useRef(false);

  const flush = () => {
    clearTimeout(timer.current);
    timer.current = undefined;
    const next = clearing.current ? '' : latest.current;
    clearing.current = false;
    if (next !== sent.current) {
      sent.current = next;
      void s.call('say', { text: next }, { quiet: true });
      clearTimeout(expiry.current);
      if (next) expiry.current = setTimeout(expire, BUBBLE_MS);
    }
    if (latest.current !== sent.current)
      timer.current = setTimeout(flush, SEND_MS);
  };

  /** Clears words left up, open or not, unless newer ones are on the way. */
  const expire = () => {
    if (timer.current) return;
    latest.current = '';
    flush();
  };

  useEffect(() => {
    if (!chatting) return;
    // Peers show a bubble again only if its row changes, so the next send clears it first.
    clearing.current = sent.current !== '';
    latest.current = '';
    setText('');
  }, [chatting]);
  useEffect(
    () => () => {
      clearTimeout(timer.current);
      clearTimeout(expiry.current);
    },
    []
  );

  if (!chatting || !me) return null;
  const at = toScreen(cam, s.cursor.known ? s.cursor : { x: cam.x, y: cam.y });
  const close = (clear: boolean) => {
    if (clear) latest.current = '';
    // Waits out the interval so the last words aren't refused.
    clearTimeout(timer.current);
    timer.current = setTimeout(flush, SEND_MS);
    s.ui.patch({ chatting: false });
  };

  return (
    <label className="bubble mine" style={{ left: at.x + 16, top: at.y + 20 }}>
      <span className="bubble-name">{me.name}</span>
      <input
        autoFocus
        value={text}
        maxLength={BUBBLE_LENGTH}
        aria-label="Message"
        onChange={e => {
          setText(e.target.value);
          latest.current = e.target.value;
          timer.current ??= setTimeout(flush, SEND_MS);
        }}
        onKeyDown={e => {
          e.stopPropagation();
          if (e.key === 'Enter') close(false);
          if (e.key === 'Escape') close(true);
        }}
        onBlur={() => close(false)}
      />
    </label>
  );
};
