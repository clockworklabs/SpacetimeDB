import { useLayoutEffect, useRef, useState, type RefObject } from 'react';
import type * as Types from '../module_bindings/types';
import {
  calm,
  drawnAt,
  flash,
  glide,
  IMPACT_MS,
  STRIKE_MS,
  jolt,
  recoil,
  shake,
  strike as strikeAt,
  useLater,
  type Box,
} from './animate';
import { shipTarget, targetOf } from '../targeting';
import type { View } from '../view';
import type { Step } from './useMoves';

// A ship that was destroyed, whose side it was on, and where it was. Like a
// number, it waits `delay` milliseconds for whatever destroyed it to
// arrive.
type Destroyed = {
  ship: Types.Ship;
  enemy: boolean;
  box: Box;
  delay: number;
};
// A number that bursts out of whatever a move acted on.
type Pop = {
  key: number;
  x: number;
  y: number;
  kind: Types.EffectKind['tag'];
  amount: number;
  delay: number;
};

// How long a wreck or a number stays before it is taken away.
const LEFTOVER_MS = 1300;
// The time between two numbers on one target.
const POP_GAP_MS = 350;

// Where a ship or a card lay the last time the board was drawn: its place
// in its row, which no hover or animation moves, and the box of its art on
// the screen.
type Place = { x: number; y: number; art: Box };

// The box on the screen that stands for a target: a ship's emblem, or a
// mothership's core, or its whole plate where the core is hidden.
function artOf(holder: Element): Box {
  const art = holder.querySelector('.unit-art, .hull-core');
  const box = art?.getBoundingClientRect();
  return box && box.width > 0 ? box : holder.getBoundingClientRect();
}

// A card that has just come into your hand travels in from the deck pile,
// a little enlarged on the way. Where no pile is drawn, it rises from the
// edge of the screen.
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

// Moves what the board draws, whenever what it draws changes.
//
// Where everything lies is compared with where it lay before, to:
// - glide the cards in your hand that changed place, so they do not jump,
// - and deal a card you draw into your hand from the deck.
//
// What the moves in `steps` did is what the server sent with them. When one
// lands, each of its effects puts a number and a flash on its target, and a
// ship it destroyed leaves a wreck. What a card does waits IMPACT_MS for
// the card or its streak to get there, and the ship it became jolts its
// lane. `landed` counts the moves that have landed, and `pending` is the
// next one, if its time to be shown has come. If that is an attack, the
// attacker drives into its target, and when it lands the target is knocked
// back and the lanes shake.
//
// Everything that moves is marked with `data-slide` in the page. `locate`
// gives the box of a target on the screen, or where it last was if it has
// just been destroyed.
export function useBoardMotion(
  board: RefObject<HTMLElement>,
  view: View,
  hand: Types.HandCard[],
  steps: Step[],
  landed: number,
  pending: Step | undefined
) {
  const places = useRef(new Map<string, Place>());
  // How many of the moves that have landed have been drawn.
  const drawn = useRef(0);
  // The last attack to set off: where its attacker lay, how far it travels
  // to its target, and its movement there.
  const slam = useRef<{
    step: Step;
    from: Box;
    reach: { x: number; y: number };
    animation: Animation | undefined;
  }>();
  const [wrecks, setWrecks] = useState<Destroyed[]>([]);
  const [pops, setPops] = useState<Pop[]>([]);
  const nextKey = useRef(0);
  const later = useLater();
  const mySeat = view.me.seatIndex;

  const locate = (target: string): Box | undefined => {
    const holder = board.current?.querySelector(`[data-target="${target}"]`);
    return holder ? artOf(holder) : places.current.get(target)?.art;
  };

  useLayoutEffect(() => {
    const root = board.current;
    if (!root) return;
    const before = places.current;
    // The first time, everything is new. That is the board being opened,
    // not cards being drawn.
    const opening = before.size === 0;

    // Measure everything, and move what has changed place.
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
        // A ship keeps its slot for as long as it lives. Only the cards in
        // your hand change place.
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

    // Draw what the moves that have just landed did.
    const newWrecks: Destroyed[] = [];
    const newPops: Pop[] = [];
    for (const step of steps.slice(drawn.current, landed)) {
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
      // An attacker that dies does so out at its target, not back at home.
      const diesAway = effects.some(
        effect =>
          effect.kind.tag === 'Destroyed' && effect.shipId === attack?.shipId
      );
      // When each target's last number shows. The next one waits its turn.
      const shownAt = new Map<string, number>();
      for (const { kind, seatIndex, shipId, amount } of effects) {
        const enemy = seatIndex !== mySeat;
        const target = targetOf(shipId, !enemy);
        // The attacker is on the move, so it was measured before it set off.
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
          x: box.left + box.width / 2,
          y: box.top + box.height / 2,
          kind: kind.tag,
          amount,
          delay,
        });
        // A ship that was destroyed has nothing left to flash.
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
        // An attack lands early when you make a move while it is on its
        // way. The attacker is then moved on to the moment of impact, so
        // that it is at its target when the damage shows.
        const { animation, reach } = flown;
        if (animation && Number(animation.currentTime) < STRIKE_MS) {
          animation.currentTime = STRIKE_MS;
        }
        // A ship that was destroyed has no element left to knock back.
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
    drawn.current = landed;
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
  }, [board, view, hand, steps, landed, mySeat, later]);

  // When it is an attack's turn to be shown, the attacker sets off.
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
    // It stops with its edge a little way into the target's.
    const dx = to.left + to.width / 2 - (from.left + from.width / 2);
    const dy = to.top + to.height / 2 - (from.top + from.height / 2);
    const length = Math.hypot(dx, dy) || 1;
    const short = Math.min(length, (from.width + to.width) / 2 - 18);
    const reach = {
      x: dx * (1 - short / length),
      y: dy * (1 - short / length),
    };
    const animation = strikeAt(attacker, reach);
    slam.current = { step: pending, from, reach, animation };
  }, [board, pending]);

  return { wrecks, pops, locate };
}
