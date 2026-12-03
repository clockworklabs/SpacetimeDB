import './motion.css';

// Also the `--impact` delay in Cards.css.
export const IMPACT_MS = 280;
export const STRIKE_MS = 430;
const STRIKE_HIT = 0.62;

export type Box = { left: number; top: number; width: number; height: number };

export const calm = () =>
  window.matchMedia('(prefers-reduced-motion: reduce)').matches;

export const centreOf = (box: Box) => ({
  x: box.left + box.width / 2,
  y: box.top + box.height / 2,
});

export function drawnAt(at: Box, as: Box) {
  const from = centreOf(at);
  const to = centreOf(as);
  return `translate(${to.x - from.x}px, ${to.y - from.y}px) scale(${as.width / at.width})`;
}

export function glide(element: HTMLElement, dx: number, dy: number) {
  if (calm() || (Math.abs(dx) < 1 && Math.abs(dy) < 1)) return;
  element.animate(
    [{ transform: `translate(${-dx}px, ${-dy}px)` }, { transform: 'none' }],
    { duration: 200, easing: 'cubic-bezier(0.2, 0.9, 0.2, 1)' }
  );
}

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

export function strike(attacker: HTMLElement, reach: { x: number; y: number }) {
  if (calm()) return undefined;
  const at = (part: number, scale: number) =>
    `translate(${reach.x * part}px, ${reach.y * part}px) scale(${scale})`;
  return attacker.animate(
    [
      { transform: 'none', zIndex: 6, easing: 'ease-out' },
      { transform: at(0, 1.22), zIndex: 6, offset: 0.26 },
      { transform: at(-0.14, 1.22), zIndex: 6, offset: STRIKE_HIT - 0.16 },
      {
        transform: at(-0.14, 1.22),
        zIndex: 6,
        offset: STRIKE_HIT - 0.15,
        easing: 'cubic-bezier(0.7, 0, 1, 0.5)',
      },
      { transform: at(1, 1.05), zIndex: 6, offset: STRIKE_HIT },
      { transform: at(0.78, 1.05), zIndex: 6, offset: STRIKE_HIT + 0.08 },
      { transform: 'none', zIndex: 6 },
    ],
    { duration: STRIKE_MS / STRIKE_HIT }
  );
}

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

export function flash(
  element: HTMLElement,
  harm: boolean,
  delay: number,
  ship: boolean
) {
  if (calm()) return;
  const glow = (brightness: number, blur: number) =>
    `brightness(${brightness}) drop-shadow(0 0 ${blur}px var(${harm ? '--red' : '--green'}))`;
  const steps = (frames: Keyframe[]) =>
    frames.map(frame => ({ easing: 'ease-out', ...frame }));
  if (!harm) {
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
  const rattle = (x: number, y: number) =>
    ship ? { translate: `${x}px ${y}px` } : {};
  element.animate(
    steps([
      { filter: glow(4, 18), ...rattle(-7, 0) },
      { ...rattle(6, 2), offset: 0.2 },
      { filter: glow(1.6, 12), ...rattle(-4, -1), offset: 0.4 },
      { ...rattle(3, 0), offset: 0.6 },
      { ...rattle(-1, 0), offset: 0.8 },
      {},
    ]),
    { delay, duration: 550 }
  );
}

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
