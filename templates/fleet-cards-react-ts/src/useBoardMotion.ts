import { useLayoutEffect, useRef, useState, type RefObject } from 'react';
import type * as Types from './module_bindings/types';
import {
  calm,
  drawnAt,
  glide,
  IMPACT_MS,
  jolt,
  lunge,
  useLater,
  type Box,
} from './motion';
import { ENEMY_MOTHERSHIP, MY_MOTHERSHIP, shipTarget } from './targeting';
import type { View } from './usePlays';

// A ship that was destroyed, whose side it was on, and where it stood.
export type Destroyed = { ship: Types.Ship; enemy: boolean; box: Box };
// A number that rises from whatever lost or gained hull.
export type Pop = { key: number; x: number; y: number; amount: number };

// How long a wreck or a number stays before it is taken away.
const LEFTOVER_MS = 1100;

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
// - glides ships and cards that changed place, so nothing jumps,
// - deals a card you draw into your hand from the deck,
// - leaves a wreck where a ship was destroyed,
// - raises a number from whatever lost or gained hull,
// - and makes a ship that attacked lunge at what it hit.
//
// Everything that moves is marked with `data-slide` in the page. `locate`
// gives the box of a target on the screen, or where it last was if it has
// just been destroyed.
export function useBoardMotion(
  board: RefObject<HTMLElement>,
  { me, enemy, myShips, enemyShips, activeSeat }: View,
  hand: Types.HandCard[]
) {
  const places = useRef(new Map<string, Place>());
  const drawn = useRef({ me, enemy, myShips, enemyShips, activeSeat });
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
    const pop = (box: Box | undefined, amount: number) => {
      if (!box || amount === 0) return;
      newPops.push({
        key: nextKey.current++,
        x: box.left + box.width / 2,
        y: box.top + box.height / 2,
        amount,
      });
    };
    const fleets = [
      { old: was.myShips, ships: myShips, enemy: false },
      { old: was.enemyShips, ships: enemyShips, enemy: true },
    ];
    for (const fleet of fleets) {
      for (const ship of fleet.old) {
        const target = shipTarget(ship.id);
        const box = before.get(target)?.art;
        const still = fleet.ships.find(row => row.id === ship.id);
        pop(box, (still?.hull ?? 0) - ship.hull);
        if (!still && box) newWrecks.push({ ship, enemy: fleet.enemy, box });
      }
    }
    pop(now.get(MY_MOTHERSHIP)?.art, me.hull - was.me.hull);
    pop(now.get(ENEMY_MOTHERSHIP)?.art, enemy.hull - was.enemy.hull);

    // An attack is the only thing that takes a ship's readiness away. So if
    // exactly one ship of the side to move was ready and now is not, it
    // attacked: it lunges at whatever on the other side lost hull.
    if (was.activeSeat === activeSeat) {
      const myMove = activeSeat === me.seatIndex;
      const [movers, others] = myMove ? fleets : [fleets[1]!, fleets[0]!];
      const attackers = movers.old.filter(
        ship =>
          ship.ready &&
          movers.ships.find(row => row.id === ship.id)?.ready === false
      );
      const hurt = others.old.find(ship => {
        const still = others.ships.find(row => row.id === ship.id);
        return !still || still.hull < ship.hull;
      });
      const struck = hurt
        ? shipTarget(hurt.id)
        : myMove
          ? enemy.hull < was.enemy.hull && ENEMY_MOTHERSHIP
          : me.hull < was.me.hull && MY_MOTHERSHIP;
      const from = attackers.length === 1 && shipTarget(attackers[0]!.id);
      const fromBox = from && now.get(from)?.art;
      const toBox = struck && (now.get(struck) ?? before.get(struck))?.art;
      const attacker =
        from && root.querySelector<HTMLElement>(`[data-target="${from}"]`);
      if (attacker && fromBox && toBox) lunge(attacker, fromBox, toBox);
    }

    places.current = now;
    drawn.current = { me, enemy, myShips, enemyShips, activeSeat };
    if (newWrecks.length > 0 || newPops.length > 0) {
      setWrecks(all => [...all, ...newWrecks]);
      setPops(all => [...all, ...newPops]);
      later(() => {
        setWrecks(all => all.filter(wreck => !newWrecks.includes(wreck)));
        setPops(all => all.filter(entry => !newPops.includes(entry)));
      }, LEFTOVER_MS + IMPACT_MS);
    }
  }, [board, me, enemy, myShips, enemyShips, activeSeat, hand, later]);

  return { wrecks, pops, locate };
}
