import './motion.css';

// Also the `--impact` delay in Cards.css.
export const IMPACT_MS = 280;
export const STRIKE_MS = 430;
const STRIKE_HIT = 0.62;
// A hit of this much damage or more is a heavy blow: its number is bigger,
// and everything stops for a moment when it lands.
export const BIG_HIT = 5;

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

export function fireBolt(
  layer: HTMLElement,
  from: Box,
  to: Box,
  tone: string,
  harm: boolean
) {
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
  if (!harm) return;
  // The streak speeds up, so the puffs spread out towards the end.
  const PUFFS = 8;
  for (let i = 0; i < PUFFS; i++) {
    const part = i / PUFFS;
    const along = part * part * 0.8 + part * 0.2;
    puff(
      layer,
      'smoke',
      start.x + (end.x - start.x) * along,
      start.y + (end.y - start.y) * along,
      part * IMPACT_MS
    );
  }
  puff(layer, 'impact', end.x, end.y, IMPACT_MS);
}

function puff(
  layer: HTMLElement,
  kind: 'smoke' | 'impact',
  x: number,
  y: number,
  delay: number
) {
  const spot = document.createElement('span');
  spot.className = kind;
  spot.style.cssText = `left: ${x}px; top: ${y}px; animation-delay: ${delay}ms`;
  spot.onanimationend = () => spot.remove();
  layer.append(spot);
}

export function hitStop(
  root: HTMLElement,
  delay: number,
  later: (fn: () => void, ms: number) => void = (fn, ms) => {
    window.setTimeout(fn, ms);
  }
) {
  if (calm()) return;
  later(() => {
    const moving = root
      .getAnimations({ subtree: true })
      .filter(animation => animation.playState === 'running');
    moving.forEach(animation => animation.pause());
    later(
      () =>
        moving.forEach(animation => {
          if (animation.playState === 'paused') animation.play();
        }),
      110
    );
  }, delay);
}

// Numbers and wrecks keep their speed: they are removed on a timer.
export function slowMotion(root: HTMLElement, ms: number) {
  if (calm()) return;
  const moving = root
    .getAnimations({ subtree: true })
    .filter(
      animation =>
        !(animation.effect as KeyframeEffect | null)?.target?.closest(
          '.pop, .wreck:not(.blast)'
        )
    );
  moving.forEach(animation => animation.updatePlaybackRate(0.3));
  window.setTimeout(
    () => moving.forEach(animation => animation.updatePlaybackRate(1)),
    ms
  );
}

// A mothership's explosion, made of the parts of a ship's `.wreck`.
export function blast(layer: HTMLElement, box: Box, tone: string, ms: number) {
  if (calm()) return;
  const { x, y } = centreOf(box);
  const size = Math.min(420, Math.max(box.width, box.height) * 6);
  const wreck = document.createElement('span');
  wreck.className = 'wreck blast';
  wreck.style.cssText = `left: ${x - size / 2}px; top: ${y - size / 2}px; width: ${size}px; --delay: 0ms; --power: 1; --side: ${tone}`;
  wreck.innerHTML =
    '<span class="wreck-glow"></span><span class="wreck-burst"></span><span class="wreck-shock"></span>' +
    PIECES.map(
      ({ x, y, turn }) =>
        `<span class="wreck-piece" style="--x: ${x}; --y: ${y}; --turn: ${turn}deg"></span>`
    ).join('');
  layer.append(wreck);
  window.setTimeout(() => wreck.remove(), ms);
}

// Where each piece of a wreck flies, in wreck widths, and how far it turns.
export const PIECES = [
  { x: -0.9, y: -0.5, turn: -160 },
  { x: -0.3, y: -1.0, turn: 120 },
  { x: 0.5, y: -0.9, turn: 200 },
  { x: 1.0, y: -0.2, turn: -90 },
  { x: 0.8, y: 0.7, turn: 150 },
  { x: 0.1, y: 1.0, turn: -200 },
  { x: -0.7, y: 0.8, turn: 110 },
  { x: -1.0, y: 0.1, turn: -130 },
  { x: -0.5, y: -0.9, turn: 80 },
  { x: 0.9, y: -0.6, turn: -170 },
  { x: 0.6, y: 0.9, turn: 210 },
  { x: -0.95, y: 0.5, turn: -60 },
];

// A page that scrolls is not zoomed, or its scroll bars would show.
export function zoomTo(box: Box, ms: number) {
  const page = document.documentElement;
  if (
    calm() ||
    page.scrollHeight > window.innerHeight ||
    page.scrollWidth > window.innerWidth
  ) {
    return;
  }
  const { x, y } = centreOf(box);
  const origin = `${x}px ${y}px`;
  page.style.overflow = 'hidden';
  page.animate(
    [
      { transform: 'none', transformOrigin: origin },
      { transform: 'scale(1.3)', transformOrigin: origin, offset: 0.25 },
      { transform: 'scale(1.38)', transformOrigin: origin, offset: 0.8 },
      { transform: 'none', transformOrigin: origin },
    ],
    { duration: ms, easing: 'ease-out' }
  ).onfinish = () => {
    page.style.overflow = '';
  };
}

export function lightUp(lane: HTMLElement, delay: number) {
  if (calm()) return;
  lane.animate(
    [{ filter: 'brightness(1.9) saturate(1.4)' }, { filter: 'none' }],
    {
      delay,
      duration: 450,
      easing: 'ease-out',
    }
  );
}

// A holo ship's afterimages. Each drop-shadow also copies the ones before
// it, so equal gaps make an even trail. They go on the emblem because
// `flash` animates the art's filter.
function trail(
  art: Element,
  reach: { x: number; y: number },
  duration: number
) {
  const length = Math.hypot(reach.x, reach.y) || 1;
  const echoes = (gap: number, brightness: number) => {
    const behind = `drop-shadow(${(-reach.x / length) * gap}px ${(-reach.y / length) * gap}px 0 color-mix(in srgb, var(--side) 45%, transparent))`;
    return `${behind} ${behind} ${behind} brightness(${brightness})`;
  };
  return art.animate(
    [
      { filter: echoes(0, 1) },
      { filter: echoes(0, 1), offset: STRIKE_HIT - 0.15 },
      { filter: echoes(12, 1.5), opacity: 1, offset: STRIKE_HIT },
      { filter: echoes(5, 1.2), opacity: 0.45, offset: STRIKE_HIT + 0.04 },
      { filter: echoes(2, 1.1), opacity: 1, offset: STRIKE_HIT + 0.08 },
      { filter: echoes(0, 1) },
    ],
    { duration }
  );
}

export function strike(
  attacker: HTMLElement,
  reach: { x: number; y: number }
): Animation[] {
  if (calm()) return [];
  const duration = STRIKE_MS / STRIKE_HIT;
  const holo = attacker.querySelector('.unit-art .emblem.holo');
  const echoes = holo ? [trail(holo, reach, duration)] : [];
  const at = (part: number, scale: number) =>
    `translate(${reach.x * part}px, ${reach.y * part}px) scale(${scale})`;
  const slam = attacker.animate(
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
    { duration }
  );
  return [slam, ...echoes];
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
