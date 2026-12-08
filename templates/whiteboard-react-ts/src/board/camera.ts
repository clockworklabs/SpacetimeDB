import { createStore } from '../util/store.ts';
import type { Box, Point } from './geometry.ts';

/** `x` and `y` are the board point at the top left of the screen. */
export type Camera = { x: number; y: number; zoom: number };
export type Size = { width: number; height: number };

export const MIN_ZOOM = 0.1;
export const MAX_ZOOM = 4;
/** The margin around fitted content, as a share of the screen, capped. */
const FIT_PADDING = 96;
const FIT_SHARE = 0.08;
const ANIMATION_MS = 300;

const clampZoom = (zoom: number) =>
  Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, zoom));

export const toBoard = (cam: Camera, p: Point): Point => ({
  x: cam.x + p.x / cam.zoom,
  y: cam.y + p.y / cam.zoom,
});

export const toScreen = (cam: Camera, p: Point): Point => ({
  x: (p.x - cam.x) * cam.zoom,
  y: (p.y - cam.y) * cam.zoom,
});

export const visibleBox = (cam: Camera, size: Size): Box => ({
  x: cam.x,
  y: cam.y,
  width: size.width / cam.zoom,
  height: size.height / cam.zoom,
});

/** Zooms keeping the board point under `screen` in place. */
export const zoomAt = (cam: Camera, screen: Point, zoom: number): Camera => {
  const next = clampZoom(zoom);
  const p = toBoard(cam, screen);
  return { x: p.x - screen.x / next, y: p.y - screen.y / next, zoom: next };
};

/** A camera that shows all of `box`, centered. */
export const showing = (
  box: Box,
  size: Size,
  {
    maxZoom = 1,
    padding = Math.min(
      FIT_PADDING,
      Math.min(size.width, size.height) * FIT_SHARE
    ),
  } = {}
): Camera => {
  const zoom = clampZoom(
    Math.min(
      maxZoom,
      (size.width - padding * 2) / Math.max(box.width, 1),
      (size.height - padding * 2) / Math.max(box.height, 1)
    )
  );
  return {
    x: box.x + box.width / 2 - size.width / 2 / zoom,
    y: box.y + box.height / 2 - size.height / 2 / zoom,
    zoom,
  };
};

const ease = (t: number) => 1 - (1 - t) ** 3;
const reducedMotion = () =>
  window.matchMedia('(prefers-reduced-motion: reduce)').matches;

export const createCamera = () => {
  const store = createStore<Camera>({ x: -400, y: -300, zoom: 1 });
  let frame = 0;

  const stop = () => {
    cancelAnimationFrame(frame);
    frame = 0;
  };

  return {
    ...store,
    /** Moves at once, ending any animation. */
    set(next: Camera | ((prev: Camera) => Camera)) {
      stop();
      store.set(next);
    },
    animate(to: Camera) {
      stop();
      if (reducedMotion()) return store.set(to);
      const from = store.get();
      const start = performance.now();
      const step = (now: number) => {
        const t = Math.min(1, (now - start) / ANIMATION_MS);
        const k = ease(t);
        // Interpolate zoom in log space so it feels even.
        const zoom = Math.exp(
          Math.log(from.zoom) + (Math.log(to.zoom) - Math.log(from.zoom)) * k
        );
        store.set({
          x: from.x + (to.x - from.x) * k,
          y: from.y + (to.y - from.y) * k,
          zoom,
        });
        frame = t < 1 ? requestAnimationFrame(step) : 0;
      };
      frame = requestAnimationFrame(step);
    },
  };
};
