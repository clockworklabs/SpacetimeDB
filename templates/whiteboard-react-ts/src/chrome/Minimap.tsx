import { useEffect, useRef, type PointerEvent } from 'react';
import { visibleBox } from '../board/camera.ts';
import { bounds, type Box, type Point } from '../board/geometry.ts';
import { useSession, type Session } from '../board/session.ts';
import { ITEM_COLORS, ME_COLOR, PERSON_COLORS } from '../config.ts';
import { viewOf } from '../items/index.ts';

const WIDTH = 200;
const HEIGHT = 130;
const PAD = 0.08;

/** Where the board sits in the map: board point = map point / scale + origin. */
type Fit = { x: number; y: number; scale: number };

const fitOf = (box: Box): Fit => {
  const scale = Math.min(
    WIDTH / (box.width * (1 + PAD * 2)),
    HEIGHT / (box.height * (1 + PAD * 2))
  );
  return {
    x: box.x + box.width / 2 - WIDTH / 2 / scale,
    y: box.y + box.height / 2 - HEIGHT / 2 / scale,
    scale,
  };
};

/** Draws the map, keeping `held` while a press is steering it. */
const draw = (
  s: Session,
  ctx: CanvasRenderingContext2D,
  held: Fit | undefined
): Fit => {
  const { items, people } = s.data.get();
  const mine = visibleBox(s.camera.get(), s.screen.get());
  const views = [...s.live.peers]
    .filter(([id, peer]) => peer.view && people.has(id))
    .map(([id, peer]) => ({ box: peer.view!, color: people.get(id)!.color }));
  const fit =
    held ?? fitOf(bounds([...items.values(), mine, ...views.map(v => v.box)])!);
  const rect = (b: Box) =>
    [
      (b.x - fit.x) * fit.scale,
      (b.y - fit.y) * fit.scale,
      Math.max(1, b.width * fit.scale),
      Math.max(1, b.height * fit.scale),
    ] as const;

  ctx.clearRect(0, 0, WIDTH, HEIGHT);
  for (const item of items.values()) {
    const color = ITEM_COLORS[item.color]?.value ?? ITEM_COLORS[0].value;
    if (viewOf(item).back) {
      ctx.strokeStyle = color;
      ctx.globalAlpha = 0.6;
      ctx.strokeRect(...rect(item));
    } else {
      ctx.fillStyle = color;
      ctx.globalAlpha = item.kind.tag === 'Stroke' ? 0.5 : 0.85;
      ctx.fillRect(...rect(item));
    }
  }
  ctx.globalAlpha = 1;
  ctx.lineWidth = 1.5;
  for (const v of views) {
    ctx.strokeStyle = PERSON_COLORS[v.color];
    ctx.strokeRect(...rect(v.box));
  }
  ctx.strokeStyle = ME_COLOR;
  ctx.fillStyle = 'rgb(76 244 144 / 8%)';
  ctx.fillRect(...rect(mine));
  ctx.strokeRect(...rect(mine));
  ctx.lineWidth = 1;
  return fit;
};

/** The whole board, with this tab's view and everyone else's. Press to go there. */
export const Minimap = () => {
  const s = useSession();
  const canvas = useRef<HTMLCanvasElement>(null);
  const fit = useRef<Fit>({ x: 0, y: 0, scale: 1 });
  const pressed = useRef(false);
  const redraw = useRef(() => {});

  useEffect(() => {
    const el = canvas.current!;
    const ratio = window.devicePixelRatio || 1;
    el.width = WIDTH * ratio;
    el.height = HEIGHT * ratio;
    const ctx = el.getContext('2d')!;
    ctx.scale(ratio, ratio);
    let queued = 0;
    const request = () => {
      queued ||= requestAnimationFrame(() => {
        queued = 0;
        // Hidden on phones.
        if (!el.offsetParent) return;
        fit.current = draw(s, ctx, pressed.current ? fit.current : undefined);
      });
    };
    redraw.current = request;
    request();
    const stops = [
      s.data.subscribe(request),
      s.camera.subscribe(request),
      s.screen.subscribe(request),
      s.live.onWake(request),
    ];
    return () => {
      cancelAnimationFrame(queued);
      stops.forEach(stop => stop());
    };
  }, [s]);

  const go = (e: PointerEvent<HTMLCanvasElement>) => {
    const r = e.currentTarget.getBoundingClientRect();
    const { x, y, scale } = fit.current;
    const at: Point = {
      x: x + (e.clientX - r.left) / scale,
      y: y + (e.clientY - r.top) / scale,
    };
    const { width, height } = s.screen.get();
    s.stopFollowing();
    s.camera.set(cam => ({
      ...cam,
      x: at.x - width / 2 / cam.zoom,
      y: at.y - height / 2 / cam.zoom,
    }));
  };

  return (
    <div className="panel corner minimap">
      <canvas
        ref={canvas}
        style={{ width: WIDTH, height: HEIGHT }}
        aria-label="Map of the board"
        role="img"
        onPointerDown={e => {
          e.currentTarget.setPointerCapture(e.pointerId);
          pressed.current = true;
          go(e);
        }}
        onPointerMove={e => {
          if (pressed.current) go(e);
        }}
        onPointerUp={() => {
          pressed.current = false;
          redraw.current();
        }}
        onPointerCancel={() => {
          pressed.current = false;
          redraw.current();
        }}
      />
    </div>
  );
};
