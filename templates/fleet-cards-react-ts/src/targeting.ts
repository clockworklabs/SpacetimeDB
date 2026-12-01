import type * as Types from './module_bindings/types';

// What you aim with: one of your ready ships, or a card in your hand.
export type Source = { kind: 'ship' | 'card'; id: bigint };

// The places a source can be aimed at. Each one is a string, so an element
// can carry it in a `data-target` attribute and a drop can find it there.
export const ENEMY_MOTHERSHIP = 'mothership:enemy';
export const MY_MOTHERSHIP = 'mothership:ally';
export const ENEMY_ZONE = 'zone:enemy';
export const MY_ZONE = 'zone:ally';
export const shipTarget = (id: bigint) => `ship:${id}`;
// One of the five slots in your own lane, counted from 0 at the left.
export const slotTarget = (slot: number) => `slot:${slot}`;
// How many slots a lane has. It matches MAX_SHIPS_IN_PLAY in
// spacetimedb/src/index.ts.
export const SLOTS = 5;

// The ship a target names. A mothership, a zone or a slot names none.
export function targetShipId(target: string) {
  const [kind, id] = target.split(':');
  return kind === 'ship' ? BigInt(id!) : undefined;
}

// The slot a target names, if it names one.
export function targetSlot(target: string) {
  const [kind, slot] = target.split(':');
  return kind === 'slot' ? Number(slot) : undefined;
}

export type Fleets = {
  myShips: Types.Ship[];
  enemyShips: Types.Ship[];
  hand: Types.HandCard[];
};

export type Aim = {
  targets: Set<string>;
  // Red for an attack or a damage spell, green for everything else.
  harm: boolean;
  // Whether it picks out one target, so a drag draws an arrow to it. The
  // other cards are carried onto the board instead.
  arrow: boolean;
};

// Where a source may be aimed. Clicks and drags both ask this, and it only
// mirrors what the module's reducers accept: the server still decides.
export function aimOf(
  source: Source,
  { myShips, enemyShips, hand }: Fleets
): Aim {
  const enemies = enemyShips.map(ship => shipTarget(ship.id));
  const mine = myShips.map(ship => shipTarget(ship.id));

  if (source.kind === 'ship') {
    // An attack must hit a Shield ship first while the enemy has one.
    const ship = myShips.find(row => row.id === source.id);
    const shields = enemyShips.filter(row => row.shield);
    const targets = !ship?.ready
      ? []
      : shields.length > 0
        ? shields.map(row => shipTarget(row.id))
        : [...enemies, ENEMY_MOTHERSHIP];
    return { targets: new Set(targets), harm: true, arrow: true };
  }

  // Spells ignore Shield.
  switch (hand.find(row => row.id === source.id)?.kind.tag) {
    case 'Ship': {
      // A ship lands in the empty slot of your lane that you pick.
      const free = Array.from({ length: SLOTS }, (_, slot) => slot).filter(
        slot => !myShips.some(ship => ship.slot === slot)
      );
      return {
        targets: new Set(free.map(slotTarget)),
        harm: false,
        arrow: false,
      };
    }
    case 'Damage':
      return {
        targets: new Set([...enemies, ENEMY_MOTHERSHIP]),
        harm: true,
        arrow: true,
      };
    case 'DamageAll':
      // It hits every enemy ship, so anywhere on the board will do.
      return {
        targets: new Set([...enemies, ENEMY_ZONE, MY_ZONE]),
        harm: true,
        arrow: false,
      };
    case 'Repair':
      return {
        targets: new Set([...mine, MY_MOTHERSHIP]),
        harm: false,
        arrow: true,
      };
    default:
      return { targets: new Set(), harm: false, arrow: false };
  }
}

// The valid target at an element, or at the nearest element around it: a
// spell that hits a whole lane can be dropped on a ship in that lane.
export function targetAt(element: Element | null, targets: Set<string>) {
  let holder = element?.closest('[data-target]');
  while (holder) {
    const target = holder.getAttribute('data-target')!;
    if (targets.has(target)) return target;
    holder = holder.parentElement?.closest('[data-target]');
  }
  return undefined;
}
