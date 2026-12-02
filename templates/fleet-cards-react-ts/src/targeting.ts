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
// What a move acted on: a ship, or else the mothership on one side.
export const targetOf = (shipId: bigint | undefined, mine: boolean) =>
  shipId !== undefined
    ? shipTarget(shipId)
    : mine
      ? MY_MOTHERSHIP
      : ENEMY_MOTHERSHIP;
// One of the slots in your own lane, counted from 0 at the left.
export const slotTarget = (slot: number) => `slot:${slot}`;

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

type Fleets = {
  myShips: Types.Ship[];
  enemyShips: Types.Ship[];
  hand: Types.HandCard[];
  // How many slots a lane has.
  slots: number;
};

type Aim = {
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
  { myShips, enemyShips, hand, slots }: Fleets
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

  const card = hand.find(row => row.id === source.id);
  if (!card) return { targets: new Set(), harm: false, arrow: false };
  if (card.kind.tag === 'Ship') {
    // A ship lands in the empty slot of your lane that you pick.
    const free = Array.from({ length: slots }, (_, slot) => slot).filter(
      slot => !myShips.some(ship => ship.slot === slot)
    );
    return {
      targets: new Set(free.map(slotTarget)),
      harm: false,
      arrow: false,
    };
  }
  // A spell is aimed at what its card says the player picks. Spells ignore
  // Shield.
  const harm = card.harm;
  switch (card.aim.tag) {
    case 'Enemy':
      return {
        targets: new Set([...enemies, ENEMY_MOTHERSHIP]),
        harm,
        arrow: true,
      };
    case 'Friendly':
      return { targets: new Set([...mine, MY_MOTHERSHIP]), harm, arrow: true };
    case 'None':
      // It picks nothing, so either lane will do, ships and all: a drop on
      // a ship finds the lane around it (see targetAt).
      return { targets: new Set([ENEMY_ZONE, MY_ZONE]), harm, arrow: false };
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
