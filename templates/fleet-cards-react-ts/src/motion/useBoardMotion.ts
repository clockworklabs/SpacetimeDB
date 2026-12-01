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
import { ENEMY_MOTHERSHIP, MY_MOTHERSHIP, shipTarget } from '../targeting';
import type { Strike, View } from './usePlays';

// A ship that was destroyed, whose side it was on, and where it was. Like a
// number, it waits `delay` milliseconds for whatever destroyed it to
// arrive.
type Destroyed = {
  ship: Types.Ship;
  enemy: boolean;
  box: Box;
  delay: number;
};
// A number that bursts out of whatever lost or gained hull.
type Pop = {
  key: number;
  x: number;
  y: number;
  amount: number;
  delay: number;
};

// How long a wreck or a number stays before it is taken away.
const LEFTOVER_MS = 1300;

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

// Moves what the board draws, whenever what it draws changes. It compares
// the board with the one drawn before, and from the difference alone it:
// - glides the cards in your hand that changed place, so they do not jump,
// - jolts the lane a ship lands in,
// - deals a card you draw into your hand from the deck,
// - leaves a wreck where a ship was destroyed,
// - and flashes whatever lost or gained hull, with a number on it.
//
// It also plays out `strike`, the attack that usePlays is showing: the
// attacker drives into its target, and when it lands the target is knocked
// back and the lanes shake.
//
// While `cardInFlight`, a played card or its streak is on its way, and
// what happens on the board waits IMPACT_MS for it to get there: what it
// hits, and what that sets off, such as a destroyed ship's ability. Only
// the ships of an attack that has landed take their damage at once. With
// no card in flight, everything shows at once.
//
// Everything that moves is marked with `data-slide` in the page. `locate`
// gives the box of a target on the screen, or where it last was if it has
// just been destroyed.
export function useBoardMotion(
  board: RefObject<HTMLElement>,
  { me, enemy, myShips, enemyShips }: View,
  hand: Types.HandCard[],
  strike: Strike | undefined,
  cardInFlight: boolean
) {
  const places = useRef(new Map<string, Place>());
  const drawn = useRef({ me, enemy, myShips, enemyShips });
  // How far the attacker of the attack being shown travels to its target,
  // and its movement there.
  const reach = useRef({ x: 0, y: 0 });
  const slam = useRef<Animation>();
  const [wrecks, setWrecks] = useState<Destroyed[]>([]);
  const [pops, setPops] = useState<Pop[]>([]);
  const nextKey = useRef(0);
  const later = useLater();

  const locate = (target: string): Box | undefined => {
    const holder = board.current?.querySelector(`[data-target="${target}"]`);
    return holder ? artOf(holder) : places.current.get(target)?.art;
  };

  useLayoutEffect(() => {
    const root = board.current;
    if (!root) return;
    const before = places.current;
    const was = drawn.current;
    // The first time, everything is new. That is the board being opened,
    // not cards being drawn and ships landing.
    const opening = before.size === 0;

    const struck = new Set<string>();
    if (strike?.landed) {
      const { attackerShipId, targetShipId, seatIndex } = strike.attack;
      struck.add(shipTarget(attackerShipId));
      struck.add(
        targetShipId !== undefined
          ? shipTarget(targetShipId)
          : seatIndex === me.seatIndex
            ? ENEMY_MOTHERSHIP
            : MY_MOTHERSHIP
      );
    }
    const delayAt = (target: string) =>
      cardInFlight && !struck.has(target) ? IMPACT_MS : 0;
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
      } else if (opening) {
        continue;
      } else if (key.startsWith('card:')) {
        dealIn(element, root.querySelector('.deck-pile'), dealt++);
      } else {
        // A ship that lands jolts its lane.
        const lane = element.closest<HTMLElement>('.lane');
        if (lane) jolt(lane);
      }
    }
    for (const mothership of root.querySelectorAll('.mothership')) {
      now.set(mothership.getAttribute('data-target')!, {
        x: 0,
        y: 0,
        art: artOf(mothership),
      });
    }

    // Compare each fleet with the one drawn before.
    const newWrecks: Destroyed[] = [];
    const newPops: Pop[] = [];
    const changed = (target: string, box: Box | undefined, amount: number) => {
      if (!box || amount === 0) return;
      const delay = delayAt(target);
      newPops.push({
        key: nextKey.current++,
        x: box.left + box.width / 2,
        y: box.top + box.height / 2,
        amount,
        delay,
      });
      // A ship that was destroyed has nothing left to flash.
      const part = root.querySelector<HTMLElement>(
        `[data-target="${target}"] :is(.unit-art, .hull-plate)`
      );
      if (part) flash(part, amount, delay, part.matches('.unit-art'));
    };
    // An attacker that dies does so out at its target, not back at home.
    const outAtTarget = (box: Box) => ({
      left: box.left + reach.current.x,
      top: box.top + reach.current.y,
      width: box.width,
      height: box.height,
    });
    const fleets = [
      { old: was.myShips, ships: myShips, enemy: false },
      { old: was.enemyShips, ships: enemyShips, enemy: true },
    ];
    for (const fleet of fleets) {
      for (const ship of fleet.old) {
        const target = shipTarget(ship.id);
        const home = before.get(target)?.art;
        const still = fleet.ships.find(row => row.id === ship.id);
        const died =
          !still && strike?.landed && ship.id === strike.attack.attackerShipId;
        const box = home && died ? outAtTarget(home) : home;
        changed(target, box, (still?.hull ?? 0) - ship.hull);
        if (!still && box) {
          newWrecks.push({
            ship,
            enemy: fleet.enemy,
            box,
            delay: delayAt(target),
          });
        }
      }
    }
    const mothership = (target: string, hull: number, old: number) =>
      changed(target, now.get(target)?.art, hull - old);
    mothership(MY_MOTHERSHIP, me.hull, was.me.hull);
    mothership(ENEMY_MOTHERSHIP, enemy.hull, was.enemy.hull);

    places.current = now;
    drawn.current = { me, enemy, myShips, enemyShips };
    if (newWrecks.length > 0 || newPops.length > 0) {
      setWrecks(all => [...all, ...newWrecks]);
      setPops(all => [...all, ...newPops]);
      later(() => {
        setWrecks(all => all.filter(wreck => !newWrecks.includes(wreck)));
        setPops(all => all.filter(entry => !newPops.includes(entry)));
      }, LEFTOVER_MS + IMPACT_MS);
    }
    // `strike` and `cardInFlight` are left out on purpose: this compares
    // boards, and must not run again just because what is being shown
    // moved on.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [board, me, enemy, myShips, enemyShips, hand, later]);

  // The attack being shown. When it starts, the attacker sets off. When it
  // lands, what it hit is knocked back and both lanes shake.
  const attack = strike?.attack;
  const landed = strike?.landed;
  useLayoutEffect(() => {
    const root = board.current;
    if (!root || !attack) return;
    const find = (target: string) =>
      root.querySelector<HTMLElement>(`[data-target="${target}"]`);
    const targetId =
      attack.targetShipId !== undefined
        ? shipTarget(attack.targetShipId)
        : attack.seatIndex === me.seatIndex
          ? ENEMY_MOTHERSHIP
          : MY_MOTHERSHIP;
    const target = find(targetId);
    if (!landed) {
      const attacker = find(shipTarget(attack.attackerShipId));
      if (!attacker || !target) return;
      const from = artOf(attacker);
      const to = artOf(target);
      // It stops with its edge a little way into the target's.
      const dx = to.left + to.width / 2 - (from.left + from.width / 2);
      const dy = to.top + to.height / 2 - (from.top + from.height / 2);
      const length = Math.hypot(dx, dy) || 1;
      const short = Math.min(length, (from.width + to.width) / 2 - 18);
      reach.current = {
        x: dx * (1 - short / length),
        y: dy * (1 - short / length),
      };
      slam.current = strikeAt(attacker, reach.current);
    } else {
      // An attack lands early when you play a card while it is on its way.
      // The attacker is then moved on to the moment of impact, so that it
      // is at its target when the damage shows.
      if (Number(slam.current?.currentTime ?? STRIKE_MS) < STRIKE_MS) {
        slam.current!.currentTime = STRIKE_MS;
      }
      slam.current = undefined;
      // A ship that was destroyed has no element left to knock back.
      const struck = target?.querySelector<HTMLElement>(
        '.unit-art, .hull-core'
      );
      if (struck) recoil(struck, reach.current);
      for (const lane of root.querySelectorAll<HTMLElement>('.lane')) {
        shake(lane, Math.max(attack.dealt, attack.taken));
      }
    }
    // The seat does not change during a game.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [board, attack, landed]);

  return { wrecks, pops, locate };
}
