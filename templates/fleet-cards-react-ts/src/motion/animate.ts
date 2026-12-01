import { useCallback, useEffect, useRef } from 'react';
import './motion.css';

// Small helpers for movement, built on the Web Animations API. Every motion
// in the game is decoration: it is drawn over the true state of the board
// and never changes it. Anyone who asks their system for less motion gets
// quick fades in place of travel.

// How long a played card takes to fly to its ship, or a missile to its
// target. The flash of the hit waits this long, so it lands when the thing
// does. The board sets it as `--impact`, which a landing ship waits for
// in Cards.css.
export const IMPACT_MS = 280;
// How long an attacking ship takes to reach its target, and how far through
// its whole movement that is: the rest is its way home.
export const STRIKE_MS = 430;
const STRIKE_HIT = 0.62;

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

// An attack. The ship lifts off the board, draws back a little, then
// drives into its target, reaching it STRIKE_MS after it set off, and goes
// home again. `reach` is how far it travels: from its own middle to just
// short of the target's. It returns the animation, so that it can be moved
// on to the moment of impact if the attack has to land early.
export function strike(attacker: HTMLElement, reach: { x: number; y: number }) {
  if (calm()) return undefined;
  const at = (part: number, scale: number) =>
    `translate(${reach.x * part}px, ${reach.y * part}px) scale(${scale})`;
  return attacker.animate(
    [
      { transform: 'none', zIndex: 6, easing: 'ease-out' },
      // Lifted towards you.
      { transform: at(0, 1.22), zIndex: 6, offset: 0.26 },
      // Drawn back.
      { transform: at(-0.14, 1.22), zIndex: 6, offset: STRIKE_HIT - 0.16 },
      // The slam. It speeds up all the way in.
      {
        transform: at(-0.14, 1.22),
        zIndex: 6,
        offset: STRIKE_HIT - 0.15,
        easing: 'cubic-bezier(0.7, 0, 1, 0.5)',
      },
      { transform: at(1, 1.05), zIndex: 6, offset: STRIKE_HIT },
      // Thrown back off the target, then home.
      { transform: at(0.78, 1.05), zIndex: 6, offset: STRIKE_HIT + 0.08 },
      { transform: 'none', zIndex: 6 },
    ],
    { duration: STRIKE_MS / STRIKE_HIT }
  );
}

// What is struck is knocked along the line of the blow, and springs back.
export function recoil(target: HTMLElement, reach: { x: number; y: number }) {
  if (calm()) return;
  const length = Math.hypot(reach.x, reach.y) || 1;
  const push = `translate(${(reach.x / length) * 14}px, ${(reach.y / length) * 14}px)`;
  target.animate(
    [
      { transform: 'none' },
      { transform: push, offset: 0.2 },
      { transform: 'none' },
    ],
    { duration: 320, easing: 'ease-out' }
  );
}

// A blow shakes the lanes, harder the more damage it did.
export function shake(element: HTMLElement, damage: number) {
  if (calm()) return;
  const size = Math.min(14, 2 + damage * 2);
  const at = (x: number, y: number) =>
    `translate(${x * size}px, ${y * size}px)`;
  element.animate(
    [
      { transform: 'none' },
      { transform: at(-1, 0.6) },
      { transform: at(0.8, -0.5) },
      { transform: at(-0.5, 0.3) },
      { transform: at(0.3, -0.1) },
      { transform: 'none' },
    ],
    { duration: 280 }
  );
}

// Something whose hull changed flashes, after `delay` milliseconds: red
// when the hull dropped, green when it came back. A ship that is hit also
// shakes. A mothership's plate is fixed to the screen edge, so it only
// flashes, a little brighter since it is larger.
export function flash(
  element: HTMLElement,
  amount: number,
  delay: number,
  ship: boolean
) {
  if (calm()) return;
  const glow = (brightness: number, blur: number) =>
    `brightness(${brightness}) drop-shadow(0 0 ${blur}px var(${amount < 0 ? '--red' : '--green'}))`;
  // Each step eases out, as in a CSS animation.
  const steps = (frames: Keyframe[]) =>
    frames.map(frame => ({ easing: 'ease-out', ...frame }));
  if (amount > 0) {
    element.animate(
      steps([
        { filter: ship ? glow(2.2, 18) : glow(2.6, 18) },
        { filter: ship ? glow(1.3, 12) : glow(1.4, 12) },
        {},
      ]),
      { delay, duration: 700 }
    );
    return;
  }
  const shake = (x: number, y: number) =>
    ship ? { translate: `${x}px ${y}px` } : {};
  element.animate(
    steps([
      { filter: glow(4, 18), ...shake(-7, 0) },
      { ...shake(6, 2), offset: 0.2 },
      { filter: glow(1.6, 12), ...shake(-4, -1), offset: 0.4 },
      { ...shake(3, 0), offset: 0.6 },
      { ...shake(-1, 0), offset: 0.8 },
      {},
    ]),
    { delay, duration: 550 }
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
