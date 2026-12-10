import { useEffect, useRef, useState, type CSSProperties } from 'react';
import { BUBBLE_MS, ME_COLOR, PERSON_COLORS, REACTIONS } from '../config.ts';
import type { Bubble, Presence } from '../module_bindings/types.ts';
import {
  BURST_LIFETIME,
  LASER_LIFETIME,
  openPointers,
  type Peer,
} from '../spacetime/live.ts';
import { useStore } from '../util/store.ts';
import {
  MAX_ZOOM,
  showing,
  toScreen,
  visibleBox,
  type Camera,
} from './camera.ts';
import { center, type Box } from './geometry.ts';
import { useMeId, useSpotlight } from './people.ts';
import { useSession, type Session } from './session.ts';

const VIEW_MS = 120;
const BURST_RISE = 64;

const colorOf = (s: Session, presenceId: bigint) => {
  if (presenceId === s.me()?.id) return ME_COLOR;
  return PERSON_COLORS[s.data.get().people.get(presenceId)?.color ?? 0];
};

const drawTrail = (
  ctx: CanvasRenderingContext2D,
  cam: Camera,
  trail: Peer['laser'],
  color: string,
  now: number
) => {
  if (!trail.length) return;
  ctx.strokeStyle = color;
  ctx.lineCap = 'round';
  ctx.lineWidth = 5;
  for (let i = 1; i < trail.length; i++) {
    const a = toScreen(cam, trail[i - 1]);
    const b = toScreen(cam, trail[i]);
    ctx.globalAlpha = Math.max(0, 1 - (now - trail[i].t) / LASER_LIFETIME);
    ctx.beginPath();
    ctx.moveTo(a.x, a.y);
    ctx.lineTo(b.x, b.y);
    ctx.stroke();
  }
  const head = toScreen(cam, trail[trail.length - 1]);
  ctx.globalAlpha = Math.max(
    0,
    1 - (now - trail[trail.length - 1].t) / LASER_LIFETIME
  );
  ctx.fillStyle = color;
  ctx.beginPath();
  ctx.arc(head.x, head.y, 5, 0, Math.PI * 2);
  ctx.fill();
};

const PeerBubble = ({ bubble, name }: { bubble: Bubble; name: string }) => {
  const [shown, setShown] = useState(true);
  useEffect(() => {
    setShown(true);
    const timer = setTimeout(() => setShown(false), BUBBLE_MS);
    return () => clearTimeout(timer);
  }, [bubble]);
  if (!shown) return <span className="cursor-name">{name}</span>;
  return (
    <span className="bubble">
      <span className="bubble-name">{name}</span>
      {bubble.text}
    </span>
  );
};

const Cursor = ({
  person,
  bubble,
  register,
}: {
  person: Presence;
  bubble?: Bubble;
  register: (el: HTMLDivElement | null) => void;
}) => (
  <div
    ref={register}
    className="cursor"
    style={{ '--paint': PERSON_COLORS[person.color] } as CSSProperties}
    hidden
  >
    <svg width="20" height="20" viewBox="0 0 20 20" aria-hidden="true">
      <path
        d="M2 2l15 6.5-6.2 1.9L8.6 17z"
        fill="var(--paint)"
        stroke="#060606"
        strokeWidth="1.5"
        strokeLinejoin="round"
      />
    </svg>
    {bubble ? (
      <PeerBubble bubble={bubble} name={person.name} />
    ) : (
      <span className="cursor-name">{person.name}</span>
    )}
  </div>
);

/**
 * Cursors, lasers and reactions, drawn by one frame loop that runs only
 * while something moves. It also applies motion and follows a view.
 */
export const Live = () => {
  const s = useSession();
  const people = useStore(s.data, d => d.people);
  const bubbles = useStore(s.data, d => d.bubbles);
  const board = useStore(s.data, d => d.board);
  const canvas = useRef<HTMLCanvasElement>(null);
  const cursors = useRef(new Map<bigint, HTMLDivElement>());
  const meId = useMeId(s);
  const others = [...people.values()].filter(p => p.id !== meId);

  useEffect(() => {
    if (!board) return;
    return openPointers(s.conn, board.id, () => s.me()?.id, s.live);
  }, [s, board]);

  useEffect(() => {
    for (const id of s.live.peers.keys())
      if (!people.has(id)) s.live.forget(id);
  }, [s, people]);

  useEffect(() => {
    let raf = 0;
    let followed: Box | undefined;
    const frame = (now: number) => {
      raf = 0;
      const moving = s.live.tick(now);
      const moved = s.motion.apply();
      const cam = s.camera.get();
      const { width, height } = s.screen.get();

      const following = s.ui.get().following;
      const view =
        following === undefined ? undefined : s.live.peers.get(following)?.view;
      if (view && view !== followed)
        s.camera.animate(
          showing(view, { width, height }, { maxZoom: MAX_ZOOM, padding: 0 })
        );
      followed = view;

      for (const [id, el] of cursors.current) {
        const peer = s.live.peers.get(id);
        el.hidden = !peer;
        if (peer) {
          const p = toScreen(cam, peer.at);
          el.style.transform = `translate(${p.x}px, ${p.y}px)`;
        }
      }

      const ctx = canvas.current?.getContext('2d');
      if (ctx) {
        const dpr = window.devicePixelRatio || 1;
        ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
        ctx.clearRect(0, 0, width, height);
        for (const [id, peer] of s.live.peers)
          drawTrail(ctx, cam, peer.laser, colorOf(s, id), now);
        drawTrail(ctx, cam, s.live.myLaser, ME_COLOR, now);
        ctx.font = '24px system-ui, sans-serif';
        ctx.textAlign = 'center';
        for (const burst of s.live.bursts) {
          const age = (now - burst.t) / BURST_LIFETIME;
          const p = toScreen(cam, burst);
          ctx.globalAlpha = 1 - age;
          ctx.fillText(
            REACTIONS[burst.reaction]?.emoji ?? '',
            p.x,
            p.y - 16 - age * BURST_RISE
          );
        }
        ctx.globalAlpha = 1;
      }
      if (moving || moved) raf = requestAnimationFrame(frame);
    };
    const wake = () => {
      raf ||= requestAnimationFrame(frame);
    };
    const stops = [
      s.live.onWake(wake),
      s.camera.subscribe(wake),
      s.data.subscribe(wake),
      s.screen.subscribe(wake),
    ];
    wake();
    return () => {
      cancelAnimationFrame(raf);
      stops.forEach(stop => stop());
    };
  }, [s]);

  // A peer sends its view only while followed, so an older one may be stale.
  const following = useStore(s.ui, u => u.following);
  useEffect(() => {
    const peer =
      following === undefined ? undefined : s.live.peers.get(following);
    if (peer) peer.view = undefined;
  }, [s, following]);

  // Tells followers what this tab sees. Sent again for each new follower.
  const spotlit = useSpotlight(s);
  const followers = others
    .filter(p => p.following === meId)
    .map(p => p.id)
    .join();
  const watched = followers || (meId !== undefined && spotlit === meId);
  useEffect(() => {
    if (!watched) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const send = () => {
      timer = undefined;
      const box = visibleBox(s.camera.get(), s.screen.get());
      if (!s.online.get() || !box.width) return;
      const c = center(box);
      s.pointer.now(c.x, c.y, {
        tag: 'View',
        value: { width: Math.round(box.width), height: Math.round(box.height) },
      });
    };
    const schedule = () => {
      timer ??= setTimeout(send, VIEW_MS);
    };
    const stops = [
      s.camera.subscribe(schedule),
      s.screen.subscribe(schedule),
      s.online.subscribe(schedule),
    ];
    schedule();
    return () => {
      clearTimeout(timer);
      stops.forEach(stop => stop());
    };
  }, [s, watched]);

  const size = useStore(s.screen);
  const dpr = window.devicePixelRatio || 1;
  return (
    <div className="live" aria-hidden="true">
      <canvas
        ref={canvas}
        width={size.width * dpr}
        height={size.height * dpr}
        style={{ width: size.width, height: size.height }}
      />
      {others.map(person => (
        <Cursor
          key={person.id.toString()}
          person={person}
          bubble={bubbles.get(person.id)}
          register={el => {
            if (el) cursors.current.set(person.id, el);
            else cursors.current.delete(person.id);
          }}
        />
      ))}
    </div>
  );
};
