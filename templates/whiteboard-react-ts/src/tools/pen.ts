import { INK_POINTS_PER_TAB, MAX_SIZE } from '../../spacetimedb/src/limits.ts';
import { clamp, type Point } from '../board/geometry.ts';
import {
  pressureOf,
  STROKE_PAD,
  strokeFrom,
  strokeGap,
} from '../board/strokes.ts';
import { THICKNESSES } from '../config.ts';
import type { StrokePoint } from '../module_bindings/types.ts';
import { PenPreview } from './PenPreview.tsx';
import type { Tool } from './types.ts';

declare module '../board/session.ts' {
  interface Draft {
    ink?: { points: StrokePoint[]; color: number; thickness: number };
  }
}

/** How often others see the stroke grow. */
const INK_MS = 60;

export const penTool: Tool = {
  label: 'Pen',
  key: 'P',
  icon: 'M4 20l4-1 11-11-3-3L5 16zM14 7l3 3',
  cursor: 'crosshair',
  down(s, { at, e }) {
    const { color, thickness: index } = s.ui.get();
    const thickness = THICKNESSES[index].value;
    const first = { x: Math.round(at.x), y: Math.round(at.y) };
    const points: StrokePoint[] = [{ ...first, pressure: pressureOf(e) }];
    // Keeps the stroke's box within the server's MAX_SIZE.
    const reach = MAX_SIZE - STROKE_PAD * 2;
    const gap = strokeGap(thickness);
    const span = { x0: first.x, x1: first.x, y0: first.y, y1: first.y };
    const inReach = (p: Point) => ({
      x: clamp(Math.round(p.x), span.x1 - reach, span.x0 + reach),
      y: clamp(Math.round(p.y), span.y1 - reach, span.y0 + reach),
    });
    let sent = 0;
    let shared = s.data.get().people.size > 1;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const show = () =>
      s.draft.set({ ink: { points: [...points], color, thickness } });
    const sendInk = () => {
      timer = undefined;
      if (!shared || !s.online.get()) return;
      const fresh = points.slice(sent, INK_POINTS_PER_TAB);
      if (!fresh.length) return;
      sent += fresh.length;
      void s.call(
        'addInk',
        { color, thickness, points: fresh },
        { quiet: true }
      );
    };
    // A guest can join while the pen is still down but no longer moving.
    const stopWatching = s.data.subscribe(() => {
      const wasShared = shared;
      shared = s.data.get().people.size > 1;
      if (!wasShared && shared && timer === undefined) sendInk();
    });
    const stopPreview = () => {
      stopWatching();
      clearTimeout(timer);
    };
    show();
    return {
      move({ at, e, toBoard }) {
        const events = e.getCoalescedEvents?.().length
          ? e.getCoalescedEvents()
          : [e];
        for (const c of events) {
          const p = inReach(toBoard(c));
          const last = points[points.length - 1];
          if (Math.hypot(p.x - last.x, p.y - last.y) < gap) continue;
          span.x0 = Math.min(span.x0, p.x);
          span.x1 = Math.max(span.x1, p.x);
          span.y0 = Math.min(span.y0, p.y);
          span.y1 = Math.max(span.y1, p.y);
          points.push({ ...p, pressure: pressureOf(c) });
        }
        show();
        if (shared) timer ??= setTimeout(sendInk, INK_MS);
        s.pointer.move(at.x, at.y, { tag: 'Move' });
      },
      async up() {
        stopPreview();
        const shown = s.draft.get();
        const stroke = strokeFrom(points, thickness);
        // A refused stroke rolls back, leaving its ink for others to see.
        const added =
          stroke &&
          (await s.call('addStroke', { ...stroke, color, thickness }));
        if (!added && sent) void s.call('clearInk', {}, { quiet: true });
        if (s.draft.get() === shown) s.draft.set({});
      },
      cancel() {
        stopPreview();
        s.draft.set({});
        if (sent) void s.call('clearInk', {}, { quiet: true });
      },
    };
  },
  Preview: PenPreview,
};
