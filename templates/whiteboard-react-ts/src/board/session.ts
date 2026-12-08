import { createContext, useContext } from 'react';
import type { DbConnection } from '../module_bindings/index.ts';
import type { PointerAction, Presence } from '../module_bindings/types.ts';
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

/** Everything one open board needs, shared through context. */
export const createSession = (conn: DbConnection, code: string) => {
  const data = openBoard(conn, code);
  const ui = createUi();
  const { call, latency } = createActions(conn, text => ui.notify(text));
  const live = createLive(data.get);
  const motion = createMotion(data.get, live);
  const camera = createCamera();
  const screen = createStore<Size>({ width: 0, height: 0 });
  const draft = createStore<Draft>({});
  const online = createStore(false);
  /** This tab's last pointer position on the board. */
  const cursor = { x: 0, y: 0, known: false };
  const pointer = createPointerSender((x, y, action: PointerAction) => {
    void call('movePointer', { x, y, action }, { quiet: true });
  });

  let lastMe: bigint | undefined;
  /**
   * This tab's presence. Each tab has its own connection id, and a reconnect
   * gets a new one, so the old presence stays mine until the rejoin replaces it.
   */
  const me = (d: BoardData = data.get()): Presence | undefined => {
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
    /** Leaves a follow because this tab moved the view itself. */
    stopFollowing() {
      if (ui.get().following !== undefined) ui.patch({ following: undefined });
    },
    close() {
      pointer.dispose();
      data.close();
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
