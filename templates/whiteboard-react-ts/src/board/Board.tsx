import {
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
} from 'react';
import { useSpacetimeDB } from 'spacetimedb/react';
import { Announcer } from '../chrome/Announcer.tsx';
import { UndoRedo, Zoom } from '../chrome/Corners.tsx';
import { CursorChat } from '../chrome/CursorChat.tsx';
import { Minimap } from '../chrome/Minimap.tsx';
import { Notice } from '../chrome/Notice.tsx';
import { PhoneMenu } from '../chrome/PhoneMenu.tsx';
import { Toolbar } from '../chrome/Toolbar.tsx';
import { Tooltip } from '../chrome/Tooltip.tsx';
import { TopBar } from '../chrome/TopBar.tsx';
import { TOOLS } from '../tools/index.ts';
import type { DbConnection } from '../module_bindings/index.ts';
import { useStore } from '../util/store.ts';
import { showing, toBoard } from './camera.ts';
import { commands } from './commands.ts';
import { bounds } from './geometry.ts';
import { Items } from './Items.tsx';
import { Links } from './Links.tsx';
import { Live } from './Live.tsx';
import { Ink, SelectionFrame, ToolPreview } from './Overlays.tsx';
import { useMe, usePeople, useSpotlight } from './people.ts';
import {
  createSession,
  SessionContext,
  useSession,
  type Session,
} from './session.ts';
import { useBoardInput } from './useBoardInput.ts';
import { useKeys } from './useKeys.ts';

/** Grid dot spacing in board units. */
const GRID = 24;

/**
 * Joins the board, and joins again after a reconnect, taking back the old
 * presence. A refused join leaves with the reason.
 */
const useJoin = (s: Session, onLeave: (error: string) => void) => {
  const { isActive, connectionId } = useSpacetimeDB();
  const status = useStore(s.data, d => d.status);
  const me = useMe(s);
  const joined = useRef(false);
  const connection = connectionId.toHexString();

  useEffect(() => {
    if (!isActive || status !== 'ready') return;
    joined.current = true;
    s.conn.reducers
      .joinBoard({ code: s.code, previousPresenceId: s.lastPresenceId() })
      .catch((error: unknown) => {
        // A dropped connection retries the join; only a refusal leaves.
        if (s.conn.isActive)
          onLeave(error instanceof Error ? error.message : String(error));
      });
  }, [s, isActive, status, connection, onLeave]);

  useEffect(() => {
    s.online.set(isActive && !!me?.connectionId.isEqual(connectionId));
  }, [s, isActive, me, connectionId]);

  useEffect(
    () => () => {
      if (joined.current) void s.call('leaveBoard', {}, { quiet: true });
    },
    [s]
  );
};

/** Follows whoever turns on the spotlight, until it ends or this tab looks away. */
const useSpotlightFollow = (s: Session) => {
  const holder = useSpotlight(s);
  const meId = useMe(s)?.id;
  const last = useRef<bigint>();
  useEffect(() => {
    const previous = last.current;
    last.current = holder;
    if (holder === previous) return;
    const { following } = s.ui.get();
    if (holder !== undefined && holder !== meId)
      s.ui.patch({ following: holder });
    else if (previous !== undefined && following === previous)
      s.ui.patch({ following: undefined });
  }, [s, holder, meId]);
};

/** Tells the followed tab to send its view. */
const useShareFollowing = (s: Session) => {
  const following = useStore(s.ui, u => u.following);
  const me = useMe(s);
  // Checks again on every change to this tab's row, so a rejoin retries.
  useEffect(() => {
    if (me && me.following !== following)
      void s.call('setFollowing', { presenceId: following }, { quiet: true });
  }, [s, me, following]);
};

/** Places the world and the grid from the camera, without a React render. */
const useCameraStyle = (
  s: Session,
  viewport: React.RefObject<HTMLElement>,
  world: React.RefObject<HTMLElement>
) => {
  useLayoutEffect(() => {
    const apply = () => {
      const { x, y, zoom } = s.camera.get();
      world.current!.style.transform = `scale(${zoom}) translate(${-x}px, ${-y}px)`;
      const step = GRID * zoom;
      const style = viewport.current!.style;
      style.backgroundSize = `${step}px ${step}px`;
      style.backgroundPosition = `${-x * zoom}px ${-y * zoom}px`;
    };
    apply();
    return s.camera.subscribe(apply);
  }, [s, viewport, world]);
};

/** Tracks the viewport size, and frames the board once its rows arrive. */
const useScreen = (s: Session, viewport: React.RefObject<HTMLElement>) => {
  const status = useStore(s.data, d => d.status);
  useLayoutEffect(() => {
    const el = viewport.current!;
    const measure = () =>
      s.screen.set({ width: el.clientWidth, height: el.clientHeight });
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, [s, viewport]);

  useEffect(() => {
    if (status !== 'ready') return;
    const size = s.screen.get();
    const box = bounds(s.data.get().items.values());
    s.camera.set(
      box
        ? showing(box, size)
        : { x: -size.width / 2, y: -size.height / 2, zoom: 1 }
    );
  }, [s, status]);
};

const BoardScreen = ({ onLeave }: { onLeave: (error?: string) => void }) => {
  const s = useSession();
  const run = useMemo(() => commands(s), [s]);
  const viewport = useRef<HTMLDivElement>(null);
  const world = useRef<HTMLDivElement>(null);
  const status = useStore(s.data, d => d.status);
  const online = useStore(s.online);
  const tool = useStore(s.ui, u => u.tool);
  const following = useStore(s.ui, u => u.following);
  const people = usePeople(s);
  const followColor = people.find(p => p.id === following)?.paint;

  useJoin(s, onLeave);
  useSpotlightFollow(s);
  useShareFollowing(s);
  useScreen(s, viewport);
  useCameraStyle(s, viewport, world);
  useBoardInput(s, viewport);
  useKeys(s, run);

  useEffect(() => {
    if (status === 'missing') onLeave(`No board ${s.code}`);
    if (status === 'failed') onLeave(s.data.get().error);
  }, [s, status, onLeave]);

  return (
    <main
      className="board"
      data-offline={online ? undefined : ''}
      data-following={followColor ? '' : undefined}
      style={{ '--follow': followColor } as CSSProperties}
      onDragOver={e => {
        // Unhandled, a dropped file opens in place of the board.
        if (e.dataTransfer.types.includes('Files')) e.preventDefault();
      }}
      onDrop={e => {
        e.preventDefault();
        const r = viewport.current!.getBoundingClientRect();
        run.addImages(
          [...e.dataTransfer.files],
          toBoard(s.camera.get(), {
            x: e.clientX - r.left,
            y: e.clientY - r.top,
          })
        );
      }}
    >
      <div
        ref={viewport}
        className="viewport"
        style={{ '--tool-cursor': TOOLS[tool].cursor } as CSSProperties}
      >
        <div ref={world} className="world">
          <Items />
          <Links />
          <Ink />
          <ToolPreview />
          <SelectionFrame />
        </div>
        <Live />
      </div>
      <TopBar run={run} onLeave={() => onLeave()} />
      <PhoneMenu run={run} />
      <UndoRedo run={run} />
      <Zoom run={run} />
      <Minimap />
      <div className="bottom">
        <Notice />
        <Toolbar run={run} />
      </div>
      <CursorChat />
      <Tooltip />
      <Announcer />
    </main>
  );
};

/** One open board. The session lives as long as the code and the connection. */
export const Board = ({
  code,
  onLeave,
}: {
  code: string;
  onLeave: (error?: string) => void;
}) => {
  const { getConnection } = useSpacetimeDB();
  const conn = getConnection() as DbConnection | null;
  const [session, setSession] = useState<Session>();

  useEffect(() => {
    if (!conn) return;
    const s = createSession(conn, code);
    setSession(s);
    return () => {
      s.close();
      setSession(undefined);
    };
  }, [conn, code]);

  if (!session) return null;
  return (
    <SessionContext.Provider value={session}>
      <BoardScreen onLeave={onLeave} />
    </SessionContext.Provider>
  );
};
