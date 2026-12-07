import type * as Types from '../module_bindings/types';

export type Source = { kind: 'ship' | 'card'; id: bigint };

export const ENEMY_MOTHERSHIP = 'mothership:enemy';
export const MY_MOTHERSHIP = 'mothership:ally';
export const ENEMY_ZONE = 'zone:enemy';
export const MY_ZONE = 'zone:ally';
export const shipTarget = (id: bigint) => `ship:${id}`;
export const targetOf = (shipId: bigint | undefined, mine: boolean) =>
  shipId !== undefined
    ? shipTarget(shipId)
    : mine
      ? MY_MOTHERSHIP
      : ENEMY_MOTHERSHIP;
export const slotTarget = (slot: number) => `slot:${slot}`;

export function targetShipId(target: string) {
  const [kind, id] = target.split(':');
  return kind === 'ship' ? BigInt(id!) : undefined;
}

export function targetSlot(target: string) {
  const [kind, slot] = target.split(':');
  return kind === 'slot' ? Number(slot) : undefined;
}

type Fleets = {
  myShips: Types.Ship[];
  enemyShips: Types.Ship[];
  hand: Types.HandCard[];
  slots: number;
};

type Aim = {
  targets: Set<string>;
  harm: boolean;
  arrow: boolean;
};

// Client-side targeting hints; authoritative validation happens in server reducers.
export function aimOf(
  source: Source,
  { myShips, enemyShips, hand, slots }: Fleets
): Aim {
  const enemies = enemyShips.map(ship => shipTarget(ship.id));
  const mine = myShips.map(ship => shipTarget(ship.id));

  if (source.kind === 'ship') {
    const ship = myShips.find(row => row.id === source.id);
    const shields = enemyShips.filter(row => row.shield);
    const targets =
      !ship?.ready || ship.attack === 0
        ? []
        : shields.length > 0
          ? shields.map(row => shipTarget(row.id))
          : [...enemies, ENEMY_MOTHERSHIP];
    return { targets: new Set(targets), harm: true, arrow: true };
  }

  const card = hand.find(row => row.id === source.id);
  if (!card) return { targets: new Set(), harm: false, arrow: false };
  if (card.type.tag === 'Ship') {
    const free = Array.from({ length: slots }, (_, slot) => slot).filter(
      slot => !myShips.some(ship => ship.slot === slot)
    );
    return {
      targets: new Set(free.map(slotTarget)),
      harm: false,
      arrow: false,
    };
  }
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
      return { targets: new Set([ENEMY_ZONE, MY_ZONE]), harm, arrow: false };
  }
}

export function targetAt(element: Element | null, targets: Set<string>) {
  let holder = element?.closest('[data-target]');
  while (holder) {
    const target = holder.getAttribute('data-target')!;
    if (targets.has(target)) return target;
    holder = holder.parentElement?.closest('[data-target]');
  }
  return undefined;
}
