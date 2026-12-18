import {
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type RefObject,
} from 'react';
import type * as Types from '../module_bindings/types';
import {
  BIG_HIT,
  blast,
  calm,
  centreOf,
  drawnAt,
  flash,
  glide,
  hitStop,
  IMPACT_MS,
  STRIKE_MS,
  jolt,
  lightUp,
  recoil,
  shake,
  slowMotion,
  strike,
  zoomTo,
  type Box,
} from './animate';
import { play } from './sound';
import { shipTarget, targetOf } from '../board/targeting';
import type { BoardState } from '../board/boardState';
import type { Step } from './useMoves';

type Destroyed = {
  ship: Types.Ship;
  enemy: boolean;
  box: Box;
  delay: number;
};
export type Pop = {
  key: number;
  x: number;
  y: number;
  kind: Types.EffectKind['tag'];
  amount: number;
  delay: number;
};

const LEFTOVER_MS = 1300;
const POP_GAP_MS = 350;
// `.wreck.holo` in motion.css flares this long after it starts.
const HOLO_FLARE_MS = 300;
const flaresAt = ({ ship, delay }: Destroyed) =>
  delay + (ship.holo ? HOLO_FLARE_MS : 0);

type Place = { x: number; y: number; art: Box };

function artOf(holder: Element): Box {
  const art = holder.querySelector('.unit-art, .hull-core');
  const box = art?.getBoundingClientRect();
  return box && box.width > 0 ? box : holder.getBoundingClientRect();
}

// A drawn card flies from the pile and turns face up, while a copy of the
// pile's top card turns away over it.
function dealIn(slot: HTMLElement, pile: Element | null, order: number) {
  const timing = {
    delay: order * 70,
    duration: 460,
    easing: 'cubic-bezier(0.2, 0.9, 0.2, 1)',
    fill: 'backwards' as const,
  };
  const pileBox = pile?.getBoundingClientRect();
  const back = pile?.lastElementChild;
  const card = slot.querySelector<HTMLElement>('.hand-card');
  if (calm()) {
    slot.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 150 });
  } else if (pileBox && pileBox.width > 0 && back && card) {
    const at = card.getBoundingClientRect();
    const path = (from: number, to: number) => [
      {
        transform: `${drawnAt(at, pileBox)} perspective(900px) rotateY(${from}deg)`,
      },
      {
        transform: `translate(0, -36px) scale(1.12) perspective(900px) rotateY(${to + (from - to) / 3}deg)`,
        offset: 0.55,
      },
      {
        transform: `translate(0, 0) scale(1) perspective(900px) rotateY(${to}deg)`,
      },
    ];
    card.style.backfaceVisibility = 'hidden';
    card.style.transformOrigin = '50% 50%';
    card.animate(path(180, 0), timing).onfinish = () => {
      card.style.backfaceVisibility = '';
      card.style.transformOrigin = '';
    };
    const copy = document.createElement('span');
    copy.className = 'drawn-back';
    copy.style.cssText = `left: ${at.left}px; top: ${at.top}px; width: ${at.width}px; height: ${at.height}px`;
    copy.append(back.cloneNode(true));
    pile!.parentElement!.append(copy);
    copy.animate(path(0, -180), { ...timing, fill: 'both' }).onfinish = () =>
      copy.remove();
  } else {
    slot.animate(
      [{ opacity: 0, transform: 'translateY(40px)' }, { opacity: 1 }],
      timing
    );
  }
}

export function useBoardMotion(
  board: RefObject<HTMLElement>,
  drawnBoard: BoardState,
  hand: Types.HandCard[],
  steps: Step[],
  landed: number,
  pending: Step | undefined
) {
  const places = useRef(new Map<string, Place>());
  const animated = useRef(0);
  const slam = useRef<{
    step: Step;
    from: Box;
    reach: { x: number; y: number };
    animations: Animation[];
  }>();
  const [wrecks, setWrecks] = useState<Destroyed[]>([]);
  const [pops, setPops] = useState<Pop[]>([]);
  const nextKey = useRef(0);
  const timers = useRef(new Set<number>());
  const mySeat = drawnBoard.me.seatIndex;

  const later = (fn: () => void, ms: number) => {
    const id = window.setTimeout(() => {
      timers.current.delete(id);
      fn();
    }, ms);
    timers.current.add(id);
  };

  useEffect(() => {
    const active = timers.current;
    return () => {
      active.forEach(id => window.clearTimeout(id));
      active.clear();
    };
  }, []);

  const locate = (target: string): Box | undefined => {
    const holder = board.current?.querySelector(`[data-target="${target}"]`);
    return holder ? artOf(holder) : places.current.get(target)?.art;
  };

  useLayoutEffect(() => {
    const root = board.current;
    if (!root) return;
    const before = places.current;
    const opening = before.size === 0;

    const now = new Map<string, Place>();
    let dealt = 0;
    for (const element of root.querySelectorAll<HTMLElement>('[data-slide]')) {
      const key = element.dataset.slide!;
      const place = {
        x: element.offsetLeft,
        y: element.offsetTop,
        art: artOf(element),
      };
      now.set(key, place);
      const old = before.get(key);
      if (old) {
        glide(element, place.x - old.x, place.y - old.y);
      } else if (!opening && key.startsWith('card:')) {
        dealIn(element, root.querySelector('.deck-pile'), dealt);
        later(() => play('draw'), dealt++ * 70);
      }
    }
    for (const mothership of root.querySelectorAll('.mothership')) {
      now.set(mothership.getAttribute('data-target')!, {
        x: 0,
        y: 0,
        art: artOf(mothership),
      });
    }
    places.current = now;

    const newWrecks: Destroyed[] = [];
    const newPops: Pop[] = [];
    for (const step of steps.slice(animated.current, landed)) {
      const { kind: what, effects } = step.move;
      const attack = what.tag === 'Attack' ? what.value : undefined;
      const flown = slam.current?.step === step ? slam.current : undefined;
      const impact = what.tag === 'Card' ? IMPACT_MS : 0;
      if (what.tag === 'Card' && what.value.shipId !== undefined) {
        const lane = root
          .querySelector(`[data-target="${shipTarget(what.value.shipId)}"]`)
          ?.closest<HTMLElement>('.lane');
        if (lane) jolt(lane);
        later(() => play('land'), IMPACT_MS);
      }
      const diesAway = effects.some(
        effect =>
          effect.kind.tag === 'Destroyed' && effect.shipId === attack?.shipId
      );
      const shownAt = new Map<string, number>();
      for (const { kind, seatIndex, shipId, amount } of effects) {
        const enemy = seatIndex !== mySeat;
        const target = targetOf(shipId, !enemy);
        const attacker = shipId === attack?.shipId ? flown : undefined;
        const home =
          attacker?.from ?? (before.get(target) ?? now.get(target))?.art;
        if (!home) continue;
        const away = diesAway && attacker?.reach;
        const box = {
          left: home.left + (away ? away.x : 0),
          top: home.top + (away ? away.y : 0),
          width: home.width,
          height: home.height,
        };
        const last = shownAt.get(target);
        if (kind.tag === 'Destroyed') {
          const ship = [...step.before.myShips, ...step.before.enemyShips].find(
            row => row.id === shipId
          );
          if (ship) newWrecks.push({ ship, enemy, box, delay: last ?? impact });
          continue;
        }
        if (amount === 0) continue;
        const delay = last === undefined ? impact : last + POP_GAP_MS;
        shownAt.set(target, delay);
        newPops.push({
          key: nextKey.current++,
          ...centreOf(box),
          kind: kind.tag,
          amount,
          delay,
        });
        const part = root.querySelector<HTMLElement>(
          `[data-target="${target}"] :is(.unit-art, .hull-plate)`
        );
        if (part) {
          const harm = kind.tag === 'Damage';
          flash(part, harm, delay, part.matches('.unit-art'));
        }
      }
      if (!attack) continue;
      if (flown) {
        const { animations, reach } = flown;
        for (const animation of animations) {
          if (Number(animation.currentTime) < STRIKE_MS) {
            animation.currentTime = STRIKE_MS;
          }
        }
        const struck = root.querySelector<HTMLElement>(
          `[data-target="${targetOf(attack.targetShipId, !step.mine)}"] :is(.unit-art, .hull-core)`
        );
        if (struck) recoil(struck, reach);
      }
      const blows = effects
        .filter(effect => effect.sourceShipId === undefined)
        .map(effect => effect.amount);
      for (const lane of root.querySelectorAll<HTMLElement>('.lane')) {
        shake(lane, Math.max(0, ...blows));
      }
    }
    animated.current = landed;

    // One sound for all of it, when the first blow lands. A heavy blow or a
    // destroyed ship also stops everything for a moment.
    const hits = newPops.filter(pop => pop.kind === 'Damage');
    const damage = hits.reduce((sum, pop) => sum + pop.amount, 0);
    const first =
      newWrecks.length > 0
        ? newWrecks.map(flaresAt)
        : newPops.map(pop => pop.delay);
    // The finale has its own sound for a destroyed mothership.
    const over = drawnBoard.me.hull <= 0 || drawnBoard.enemy.hull <= 0;
    if (first.length > 0) {
      const at = Math.min(...first);
      if (!over)
        later(
          () =>
            newWrecks.length > 0
              ? play('boom', 1 + damage / 6)
              : hits.length > 0
                ? play('hit', 1 + damage / 4)
                : play('repair'),
          at
        );
      if (newWrecks.length > 0 || hits.some(pop => pop.amount >= BIG_HIT)) {
        hitStop(root, at + 40, later);
      }
    }
    for (const enemySide of new Set(newWrecks.map(wreck => wreck.enemy))) {
      const lane = root.querySelector<HTMLElement>(
        `.zone.${enemySide ? 'enemy' : 'ally'} .lane`
      );
      const at = Math.min(
        ...newWrecks.filter(wreck => wreck.enemy === enemySide).map(flaresAt)
      );
      if (lane) lightUp(lane, at);
    }

    if (newWrecks.length > 0 || newPops.length > 0) {
      setWrecks(all => [...all, ...newWrecks]);
      setPops(all => [...all, ...newPops]);
      const longest = Math.max(
        ...[...newWrecks, ...newPops].map(entry => entry.delay)
      );
      later(() => {
        setWrecks(all => all.filter(wreck => !newWrecks.includes(wreck)));
        setPops(all => all.filter(entry => !newPops.includes(entry)));
      }, longest + LEFTOVER_MS);
    }
  }, [board, drawnBoard, hand, steps, landed, mySeat]);

  useLayoutEffect(() => {
    const root = board.current;
    if (!root || pending?.move.kind.tag !== 'Attack') return;
    const { shipId, targetShipId } = pending.move.kind.value;
    const find = (target: string) =>
      root.querySelector<HTMLElement>(`[data-target="${target}"]`);
    const attacker = find(shipTarget(shipId));
    const target = find(targetOf(targetShipId, !pending.mine));
    if (!attacker || !target) return;
    const from = artOf(attacker);
    const to = artOf(target);
    const start = centreOf(from);
    const end = centreOf(to);
    const dx = end.x - start.x;
    const dy = end.y - start.y;
    const length = Math.hypot(dx, dy) || 1;
    const short = Math.min(length, (from.width + to.width) / 2 - 18);
    const reach = {
      x: dx * (1 - short / length),
      y: dy * (1 - short / length),
    };
    const animations = strike(attacker, reach);
    play('whoosh');
    slam.current = { step: pending, from, reach, animations };
  }, [board, pending]);

  return { wrecks, pops, locate };
}

// How long the killing blow plays in slow motion before the result.
const FINALE_MS = 1800;

export function useFinale(
  board: RefObject<HTMLElement>,
  dead: string | undefined,
  allyDead: boolean,
  fromCard: boolean,
  locate: (target: string) => Box | undefined
) {
  const [done, setDone] = useState(dead !== undefined);
  useLayoutEffect(() => {
    if (!dead || done) return;
    // A card's damage lands IMPACT_MS after the move.
    const wait = fromCard ? IMPACT_MS : 0;
    const boom = window.setTimeout(() => {
      const root = board.current;
      const box = locate(dead);
      play('boom', 3);
      if (!root || !box) return;
      const tone = allyDead ? 'var(--green)' : 'var(--red)';
      blast(root, box, tone, FINALE_MS + 1000);
      slowMotion(root, FINALE_MS);
      zoomTo(box, FINALE_MS);
    }, wait);
    const finish = window.setTimeout(
      () => setDone(true),
      calm() ? wait : wait + FINALE_MS
    );
    return () => {
      window.clearTimeout(boom);
      window.clearTimeout(finish);
    };
    // Only the moment the mothership is destroyed matters.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [dead]);
  return !dead || done;
}
