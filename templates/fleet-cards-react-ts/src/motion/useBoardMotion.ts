import { useLayoutEffect, useRef, useState, type RefObject } from 'react';
import type * as Types from '../module_bindings/types';
import {
  calm,
  centreOf,
  drawnAt,
  flash,
  glide,
  IMPACT_MS,
  STRIKE_MS,
  jolt,
  recoil,
  shake,
  strike,
  type Box,
} from './animate';
import { shipTarget, targetOf } from '../board/targeting';
import type { BoardState } from '../board/boardState';
import type { Step } from './useMoves';

type Destroyed = {
  ship: Types.Ship;
  enemy: boolean;
  box: Box;
  delay: number;
};
type Pop = {
  key: number;
  x: number;
  y: number;
  kind: Types.EffectKind['tag'];
  amount: number;
  delay: number;
};

const LEFTOVER_MS = 1300;
const POP_GAP_MS = 350;

type Place = { x: number; y: number; art: Box };

function artOf(holder: Element): Box {
  const art = holder.querySelector('.unit-art, .hull-core');
  const box = art?.getBoundingClientRect();
  return box && box.width > 0 ? box : holder.getBoundingClientRect();
}

function dealIn(slot: HTMLElement, pile: Element | null, order: number) {
  const timing = {
    delay: order * 70,
    duration: 420,
    easing: 'cubic-bezier(0.2, 0.9, 0.2, 1)',
    fill: 'backwards' as const,
  };
  const from = pile?.getBoundingClientRect();
  if (calm()) {
    slot.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 150 });
  } else if (from && from.width > 0) {
    slot.animate(
      [
        { transform: drawnAt(slot.getBoundingClientRect(), from) },
        { transform: 'translateY(-36px) scale(1.12)', offset: 0.6 },
        { transform: 'none' },
      ],
      timing
    );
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
    animation: Animation | undefined;
  }>();
  const [wrecks, setWrecks] = useState<Destroyed[]>([]);
  const [pops, setPops] = useState<Pop[]>([]);
  const nextKey = useRef(0);
  const mySeat = drawnBoard.me.seatIndex;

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
        dealIn(element, root.querySelector('.deck-pile'), dealt++);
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
        const { animation, reach } = flown;
        if (animation && Number(animation.currentTime) < STRIKE_MS) {
          animation.currentTime = STRIKE_MS;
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
    if (newWrecks.length > 0 || newPops.length > 0) {
      setWrecks(all => [...all, ...newWrecks]);
      setPops(all => [...all, ...newPops]);
      const longest = Math.max(
        ...[...newWrecks, ...newPops].map(entry => entry.delay)
      );
      window.setTimeout(() => {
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
    const animation = strike(attacker, reach);
    slam.current = { step: pending, from, reach, animation };
  }, [board, pending]);

  return { wrecks, pops, locate };
}
