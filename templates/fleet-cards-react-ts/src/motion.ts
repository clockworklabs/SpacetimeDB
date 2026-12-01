import { useCallback, useEffect, useRef } from 'react';

// Small helpers for movement, built on the Web Animations API. Every motion
// in the game is decoration: it is drawn over the true state of the board
// and never changes it. Anyone who asks their system for less motion gets
// quick fades in place of travel.

// How long anything takes to reach what it strikes: a played card flying to
// its ship, a missile to its target, an attacker to its victim. The flash
// of a hit waits this long, so it lands when the thing does. It matches
// `--impact` in Board.css.
export const IMPACT_MS = 280;

export type Box = { left: number; top: number; width: number; height: number };

// `later(run, ms)` is a timeout that is dropped if the component that asked
// for it has gone by then.
export function useLater() {
  const waiting = useRef(new Set<number>());
  useEffect(() => {
    const timers = waiting.current;
    return () => timers.forEach(window.clearTimeout);
  }, []);
  return useCallback((run: () => void, ms: number) => {
    const timer = window.setTimeout(() => {
      waiting.current.delete(timer);
      run();
    }, ms);
    waiting.current.add(timer);
  }, []);
}

export const calm = () =>
  window.matchMedia('(prefers-reduced-motion: reduce)').matches;

export const centreOf = (box: Box) => ({
  x: box.left + box.width / 2,
  y: box.top + box.height / 2,
});

// The transform that draws an element lying at `at` as if it lay at `as`.
export function drawnAt(at: Box, as: Box) {
  const from = centreOf(at);
  const to = centreOf(as);
  return `translate(${to.x - from.x}px, ${to.y - from.y}px) scale(${as.width / at.width})`;
}

// Something that has moved by `dx`, `dy` in the page glides there from
// where it was, instead of jumping.
export function glide(element: HTMLElement, dx: number, dy: number) {
  if (calm() || (Math.abs(dx) < 1 && Math.abs(dy) < 1)) return;
  element.animate(
    [{ transform: `translate(${-dx}px, ${-dy}px)` }, { transform: 'none' }],
    { duration: 200, easing: 'cubic-bezier(0.2, 0.9, 0.2, 1)' }
  );
}

// A streak of light from one place to another: a missile, a piece of flak
// or a repair beam, in the colour `tone`. It is added to `layer` and takes
// itself away when it arrives.
export function fireBolt(layer: HTMLElement, from: Box, to: Box, tone: string) {
  if (calm()) return;
  const start = centreOf(from);
  const end = centreOf(to);
  const angle = Math.atan2(end.y - start.y, end.x - start.x);
  const bolt = document.createElement('span');
  bolt.className = 'bolt';
  bolt.style.setProperty('--tone', tone);
  layer.append(bolt);
  const at = (point: { x: number; y: number }) =>
    `translate(${point.x}px, ${point.y}px) rotate(${angle}rad)`;
  bolt.animate([{ transform: at(start) }, { transform: at(end) }], {
    duration: IMPACT_MS,
    easing: 'cubic-bezier(0.5, 0, 0.9, 0.6)',
  }).onfinish = () => bolt.remove();
}

// An attacking ship lunges most of the way to its target and comes back.
// It reaches the target after IMPACT_MS.
export function lunge(attacker: HTMLElement, from: Box, to: Box) {
  if (calm()) return;
  const start = centreOf(from);
  const end = centreOf(to);
  const reach = `translate(${(end.x - start.x) * 0.7}px, ${(end.y - start.y) * 0.7}px) scale(1.08)`;
  attacker.animate(
    [
      { transform: 'none', zIndex: 5 },
      { transform: reach, zIndex: 5, offset: 0.45, easing: 'ease-out' },
      { transform: 'none', zIndex: 5 },
    ],
    { duration: IMPACT_MS / 0.45, easing: 'cubic-bezier(0.6, 0, 0.9, 0.4)' }
  );
}

// A short jolt, for the moment a ship lands.
export function jolt(element: HTMLElement) {
  if (calm()) return;
  element.animate(
    [
      { transform: 'none' },
      { transform: 'translateY(4px)' },
      { transform: 'translateY(-2px)' },
      { transform: 'none' },
    ],
    { duration: 220, delay: IMPACT_MS }
  );
}
