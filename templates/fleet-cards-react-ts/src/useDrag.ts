import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
} from 'react';

// A press that moves less than this many pixels is still a click.
const CLICK_SLOP = 6;
// How long a cancelled drag takes to glide home. It matches the transition
// on `.dragged-card.returning` in Board.css.
const RETURN_MS = 180;

export type Drag<Source> = {
  source: Source;
  // The pressed element, and where it was when the drag began.
  element: HTMLElement;
  box: DOMRect;
  // The pointer, and how far it has moved since the press.
  x: number;
  y: number;
  dx: number;
  dy: number;
  // The element under the pointer.
  over: Element | null;
  // True while a cancelled drag glides back to where it started.
  returning: boolean;
};

// The click a browser sends when a drag is released over the element it
// started on must not also play the card.
function swallowClick() {
  const block = (event: MouseEvent) => {
    event.stopPropagation();
    event.preventDefault();
  };
  window.addEventListener('click', block, true);
  window.setTimeout(() => window.removeEventListener('click', block, true));
}

// Drags built on pointer events, so they work with a mouse, a pen and a
// finger. Put `press(source)` on an element's `onPointerDown`. `drag` is set
// while the pointer is down and has moved, and `onDrop` gets the element the
// pointer was released over and where across the window that was. It
// returns whether the drop was used; if not, the drag springs back. Escape
// cancels a drag.
export function useDrag<Source>(
  onDrop: (source: Source, over: Element | null, x: number) => boolean
) {
  const [drag, setDrag] = useState<Drag<Source>>();
  // The pointer listeners outlive the render that added them, so they reach
  // the latest `onDrop` through a ref.
  const latestOnDrop = useRef(onDrop);
  useEffect(() => {
    latestOnDrop.current = onDrop;
  });
  const current = useRef<{ cancel: () => void; release: () => void }>();
  useEffect(() => () => current.current?.release(), []);

  const press = (source: Source) => (event: ReactPointerEvent<HTMLElement>) => {
    if (!event.isPrimary || event.button !== 0) return;
    current.current?.release();
    // Only this pointer moves or drops the drag, not a second finger.
    const pointerId = event.pointerId;
    const element = event.currentTarget;
    const box = element.getBoundingClientRect();
    const startX = event.clientX;
    const startY = event.clientY;
    let dragging = false;
    let cancelled = false;

    const springBack = () => {
      if (window.matchMedia('(prefers-reduced-motion: reduce)').matches) {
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
        // A finger's events all go to the element it first touched, so
        // the element under it has to be looked up.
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

    // `pointercancel` arrives when the browser takes the gesture over,
    // for example to scroll the hand.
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

    // The listeners stay until the pointer lifts, so that the click after
    // a cancelled drag is still swallowed.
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

  // Cancels the drag in progress, if there is one.
  const cancel = useCallback(() => current.current?.cancel(), []);
  return { drag, press, cancel };
}
