import { useEffect, type RefObject } from 'react';
import { TOOLS } from '../tools/index.ts';
import type { Gesture, Target, ToolEvent } from '../tools/types.ts';
import { viewOf } from '../items/index.ts';
import { toBoard, zoomAt } from './camera.ts';
import { addNote } from './create.ts';
import { boxAt, HANDLES, type Point } from './geometry.ts';
import { holderOf, select } from './selection.ts';
import type { Session } from './session.ts';
import { NOTE_SIZE } from '../config.ts';

const WHEEL_ZOOM = 0.0015;

/** Captured pointers report the board itself, so look under the pointer. */
const targetAt = (e: { clientX: number; clientY: number }): Target => {
  const node = document.elementFromPoint(e.clientX, e.clientY);
  const handle = node?.closest<HTMLElement>('[data-handle]');
  if (handle)
    return { kind: 'handle', handle: HANDLES[Number(handle.dataset.handle)] };
  const item = node?.closest<HTMLElement>('[data-item]');
  if (item) return { kind: 'item', id: BigInt(item.dataset.item!) };
  const link = node?.closest<SVGElement>('[data-link]');
  if (link) return { kind: 'link', id: BigInt(link.dataset.link!) };
  return { kind: 'empty' };
};

export const useBoardInput = (s: Session, ref: RefObject<HTMLElement>) => {
  useEffect(() => {
    const el = ref.current!;
    const screenOf = (e: { clientX: number; clientY: number }) => {
      const r = el.getBoundingClientRect();
      return { x: e.clientX - r.left, y: e.clientY - r.top };
    };
    const boardOf = (e: { clientX: number; clientY: number }) =>
      toBoard(s.camera.get(), screenOf(e));
    const eventOf = (e: PointerEvent): ToolEvent => ({
      at: boardOf(e),
      e,
      target: targetAt(e),
      toBoard: boardOf,
    });

    let gesture: Gesture | undefined;
    let pan: { last: Point } | undefined;
    let lastMove: PointerEvent | undefined;
    let space = false;
    const touches = new Map<number, Point>();
    let pinch: { distance: number; mid: Point } | undefined;

    const endGesture = (cancel: boolean, e?: PointerEvent) => {
      if (!gesture) return;
      const g = gesture;
      gesture = undefined;
      if (cancel || !e) g.cancel();
      else g.up(eventOf(e));
      // Ends the gesture others are previewing, sent after any commit.
      if (s.online.get() && s.cursor.known)
        s.pointer.now(s.cursor.x, s.cursor.y, { tag: 'Move' });
    };

    const pinchOf = () => {
      const [a, b] = [...touches.values()];
      return {
        distance: Math.hypot(a.x - b.x, a.y - b.y),
        mid: { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 },
      };
    };

    // Controls drawn on the board take their own clicks.
    const onControl = (e: Event) =>
      e.target instanceof Element && !!e.target.closest('[data-control]');

    const down = (e: PointerEvent) => {
      if (onControl(e)) return;
      if (e.pointerType === 'touch') {
        touches.set(e.pointerId, screenOf(e));
        if (touches.size === 2) {
          endGesture(true);
          pinch = pinchOf();
          return;
        }
      }
      if (touches.size > 1) return;
      el.setPointerCapture(e.pointerId);
      if (e.button === 1 || (e.button === 0 && space)) {
        e.preventDefault();
        pan = { last: screenOf(e) };
        return;
      }
      if (e.button !== 0 || !s.online.get()) return;
      s.ui.patch({ tray: undefined, menuOpen: false });
      gesture = TOOLS[s.ui.get().tool].down(s, eventOf(e));
    };

    const move = (e: PointerEvent) => {
      lastMove = e;
      const at = boardOf(e);
      Object.assign(s.cursor, { x: at.x, y: at.y, known: true });
      if (pinch && touches.has(e.pointerId)) {
        touches.set(e.pointerId, screenOf(e));
        const next = pinchOf();
        const cam = s.camera.get();
        const scale =
          pinch.distance && next.distance ? next.distance / pinch.distance : 1;
        const zoomed = zoomAt(cam, next.mid, cam.zoom * scale);
        s.camera.set({
          ...zoomed,
          x: zoomed.x - (next.mid.x - pinch.mid.x) / zoomed.zoom,
          y: zoomed.y - (next.mid.y - pinch.mid.y) / zoomed.zoom,
        });
        pinch = next;
        s.stopFollowing();
        return;
      }
      if (pan) {
        const p = screenOf(e);
        const { zoom } = s.camera.get();
        s.camera.set(cam => ({
          ...cam,
          x: cam.x - (p.x - pan!.last.x) / zoom,
          y: cam.y - (p.y - pan!.last.y) / zoom,
        }));
        pan.last = p;
        s.stopFollowing();
        return;
      }
      if (gesture) gesture.move(eventOf(e));
      else if (s.online.get()) s.pointer.move(at.x, at.y, { tag: 'Move' });
    };

    const up = (e: PointerEvent) => {
      touches.delete(e.pointerId);
      if (pinch) {
        if (touches.size < 2) pinch = undefined;
        return;
      }
      if (pan) {
        pan = undefined;
        return;
      }
      endGesture(false, e);
    };

    const cancel = (e: PointerEvent) => {
      touches.delete(e.pointerId);
      pinch = undefined;
      pan = undefined;
      endGesture(true);
    };

    const wheel = (e: WheelEvent) => {
      e.preventDefault();
      const cam = s.camera.get();
      // Line and page scrolls count as 30 pixels a step.
      const scale = e.deltaMode ? 30 : 1;
      if (e.ctrlKey || e.metaKey) {
        s.camera.set(
          zoomAt(
            cam,
            screenOf(e),
            cam.zoom * Math.exp(-e.deltaY * WHEEL_ZOOM * scale)
          )
        );
      } else {
        s.camera.set({
          ...cam,
          x: cam.x + (e.deltaX * scale) / cam.zoom,
          y: cam.y + (e.deltaY * scale) / cam.zoom,
        });
      }
      s.stopFollowing();
    };

    const doubleClick = (e: MouseEvent) => {
      if (onControl(e) || !s.online.get() || s.ui.get().tool !== 'select')
        return;
      const target = targetAt(e);
      if (target.kind === 'empty') {
        void addNote(s, boxAt(boardOf(e), NOTE_SIZE), s.ui.get().color);
        return;
      }
      if (target.kind !== 'item' || holderOf(s, target.id)) return;
      const item = s.data.get().items.get(target.id);
      if (!item || !viewOf(item).text) return;
      void select(s, [item.id]);
      s.ui.patch({ editing: item.id });
    };

    const key = (e: KeyboardEvent) => {
      if (
        e.code !== 'Space' ||
        e.target instanceof HTMLTextAreaElement ||
        e.target instanceof HTMLInputElement
      )
        return;
      space = e.type === 'keydown';
      el.dataset.panning = String(space);
    };
    const blur = () => {
      space = false;
      el.dataset.panning = 'false';
      endGesture(true);
    };

    el.addEventListener('pointerdown', down);
    el.addEventListener('pointermove', move);
    el.addEventListener('pointerup', up);
    el.addEventListener('pointercancel', cancel);
    el.addEventListener('wheel', wheel, { passive: false });
    el.addEventListener('dblclick', doubleClick);
    window.addEventListener('keydown', key);
    window.addEventListener('keyup', key);
    window.addEventListener('blur', blur);
    // Moves made while joining or reconnecting were not sent, and the camera
    // may have moved since.
    const stopOnline = s.online.subscribe(() => {
      if (!s.online.get() || !lastMove || gesture) return;
      const at = boardOf(lastMove);
      Object.assign(s.cursor, { x: at.x, y: at.y, known: true });
      s.pointer.now(at.x, at.y, { tag: 'Move' });
    });
    return () => {
      stopOnline();
      endGesture(true);
      el.removeEventListener('pointerdown', down);
      el.removeEventListener('pointermove', move);
      el.removeEventListener('pointerup', up);
      el.removeEventListener('pointercancel', cancel);
      el.removeEventListener('wheel', wheel);
      el.removeEventListener('dblclick', doubleClick);
      window.removeEventListener('keydown', key);
      window.removeEventListener('keyup', key);
      window.removeEventListener('blur', blur);
    };
  }, [s, ref]);
};
