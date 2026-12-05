import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
} from 'react';
import { calm } from '../motion/animate';

const CLICK_SLOP = 6;
// Matches the `.dragged-card.returning` transition in Cards.css.
const RETURN_MS = 180;

export type Drag<Source> = {
  source: Source;
  element: HTMLElement;
  box: DOMRect;
  x: number;
  y: number;
  dx: number;
  dy: number;
  over: Element | null;
  returning: boolean;
};

// A drag released on its start element still fires a click.
function swallowClick() {
  const block = (event: MouseEvent) => {
    event.stopPropagation();
    event.preventDefault();
  };
  window.addEventListener('click', block, true);
  window.setTimeout(() => window.removeEventListener('click', block, true));
}

export function useDrag<Source>(
  onDrop: (source: Source, over: Element | null, x: number) => boolean
) {
  const [drag, setDrag] = useState<Drag<Source>>();
  // Window listeners outlive the render, so onDrop is read through a ref.
  const latestOnDrop = useRef(onDrop);
  useEffect(() => {
    latestOnDrop.current = onDrop;
  });
  const current = useRef<{ cancel: () => void; release: () => void }>();
  useEffect(() => () => current.current?.release(), []);

  const press = (source: Source) => (event: ReactPointerEvent<HTMLElement>) => {
    if (!event.isPrimary || event.button !== 0) return;
    current.current?.release();
    const pointerId = event.pointerId;
    const element = event.currentTarget;
    const box = element.getBoundingClientRect();
    const startX = event.clientX;
    const startY = event.clientY;
    let dragging = false;
    let cancelled = false;

    const springBack = () => {
      if (calm()) {
        setDrag(undefined);
        return;
      }
      setDrag(now => now && { ...now, dx: 0, dy: 0, returning: true });
      window.setTimeout(
        () => setDrag(now => (now?.returning ? undefined : now)),
        RETURN_MS
      );
    };

    const move = (moved: PointerEvent) => {
      if (moved.pointerId !== pointerId) return;
      const dx = moved.clientX - startX;
      const dy = moved.clientY - startY;
      if (cancelled || (!dragging && Math.hypot(dx, dy) < CLICK_SLOP)) return;
      dragging = true;
      setDrag({
        source,
        element,
        box,
        x: moved.clientX,
        y: moved.clientY,
        dx,
        dy,
        // Touch events all target the element first touched.
        over: document.elementFromPoint(moved.clientX, moved.clientY),
        returning: false,
      });
    };

    const release = () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', end);
      window.removeEventListener('pointercancel', end);
      window.removeEventListener('keydown', key);
      current.current = undefined;
    };

    // The browser sends pointercancel when taking over the gesture.
    const end = (ended: PointerEvent) => {
      if (ended.pointerId !== pointerId) return;
      release();
      if (!dragging) return;
      swallowClick();
      if (cancelled) return;
      const used =
        ended.type === 'pointerup' &&
        latestOnDrop.current(
          source,
          document.elementFromPoint(ended.clientX, ended.clientY),
          ended.clientX
        );
      if (used) setDrag(undefined);
      else springBack();
    };

    // Listeners stay until pointerup, to swallow the click after a cancel.
    const cancel = () => {
      if (!dragging || cancelled) return;
      cancelled = true;
      springBack();
    };

    const key = (pressed: KeyboardEvent) => {
      if (pressed.key === 'Escape') cancel();
    };

    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', end);
    window.addEventListener('pointercancel', end);
    window.addEventListener('keydown', key);
    current.current = { cancel, release };
  };

  const cancel = useCallback(() => current.current?.cancel(), []);
  return { drag, press, cancel };
}
