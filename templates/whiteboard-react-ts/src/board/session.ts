import { createContext, useContext } from 'react';
import type { DbConnection } from '../module_bindings/index.ts';
import type { Image } from '../module_bindings/types.ts';
import { createActions } from '../spacetime/actions.ts';
import { openBoard, type BoardData } from '../spacetime/boardData.ts';
import { createLive, createPointerSender } from '../spacetime/live.ts';
import { createStore } from '../util/store.ts';
import { createCamera, type Size } from './camera.ts';
import { createMotion } from './motion.ts';
import { createUi } from './ui.ts';

/**
 * What the active tool shows while pressed. A tool adds its own fields with
 * `declare module`.
 */
export interface Draft {
  /** Items the press will remove, shown faded. */
  removing?: ReadonlySet<bigint>;
}

export const createSession = (conn: DbConnection, code: string) => {
  const data = openBoard(conn, code);
  const ui = createUi();
  const { call, latency } = createActions(conn, ui.notify);
  const live = createLive(data.get);
  const motion = createMotion(data.get, live);
  const camera = createCamera();
  const screen = createStore<Size>({ width: 0, height: 0 });
  const draft = createStore<Draft>({});
  const online = createStore(false);
  /** This tab's last pointer position on the board. */
  const cursor = { x: 0, y: 0, known: false };
  const pointer = createPointerSender((x, y, action) => {
    if (!online.get() || data.get().people.size < 2) return;
    void call('movePointer', { x, y, action }, { quiet: true });
  });

  // Image rows never change, so each id gets one object URL.
  const imageUrls = new Map<bigint, string>();

  let lastMe: bigint | undefined;
  // Each tab has its own connection id, and a reconnect gets a new one, so the
  // old presence stays mine until the rejoin replaces it.
  const me = (d: BoardData = data.get()) => {
    for (const p of d.people.values()) {
      if (p.connectionId.isEqual(conn.connectionId)) {
        lastMe = p.id;
        return p;
      }
    }
    return lastMe === undefined ? undefined : d.people.get(lastMe);
  };

  return {
    conn,
    code,
    data,
    ui,
    call,
    latency,
    live,
    motion,
    camera,
    screen,
    draft,
    online,
    cursor,
    pointer,
    me,
    /** The last presence this tab had, even once its row is gone. */
    lastPresenceId() {
      me();
      return lastMe;
    },
    imageUrl(row: Image) {
      let url = imageUrls.get(row.id);
      if (!url) {
        url = URL.createObjectURL(new Blob([row.bytes], { type: row.mime }));
        imageUrls.set(row.id, url);
      }
      return url;
    },
    stopFollowing() {
      if (ui.get().following !== undefined) ui.patch({ following: undefined });
    },
    close() {
      pointer.dispose();
      data.close();
      for (const url of imageUrls.values()) URL.revokeObjectURL(url);
    },
  };
};

export type Session = ReturnType<typeof createSession>;

export const SessionContext = createContext<Session | undefined>(undefined);

export const useSession = () => {
  const session = useContext(SessionContext);
  if (!session) throw new Error('useSession needs a board');
  return session;
};
