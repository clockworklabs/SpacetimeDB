import { describe, expect, it } from 'vitest';
import { CardCode } from '../../spacetimedb/src/codes';
import type * as Types from '../module_bindings/types';
import {
  aimOf,
  ENEMY_MOTHERSHIP,
  ENEMY_ZONE,
  MY_MOTHERSHIP,
  MY_ZONE,
  shipTarget,
  slotTarget,
} from './targeting';

const ship = (
  id: bigint,
  seatIndex: number,
  slot: number,
  extra: Partial<Types.Ship> = {}
): Types.Ship => ({
  id,
  gameId: 1n,
  seatIndex,
  slot,
  definitionId: CardCode.LaserScout,
  name: 'Laser Scout',
  attack: 2,
  hull: 2,
  maxHull: 2,
  shield: false,
  text: '',
  holo: false,
  ready: true,
  ...extra,
});

const card = (
  id: bigint,
  type: Types.CardType['tag'],
  aim: Types.Aim['tag']
): Types.HandCard => ({
  id,
  gameId: 1n,
  definitionId: CardCode.LaserScout,
  name: 'Card',
  cost: 1,
  type: { tag: type },
  attack: 0,
  hull: 0,
  shield: false,
  charge: false,
  text: '',
  harm: aim === 'Enemy',
  holo: false,
  aim: { tag: aim },
});

const fleets = {
  myShips: [ship(1n, 0, 0), ship(2n, 0, 1, { ready: false })],
  enemyShips: [ship(3n, 1, 0, { shield: true }), ship(4n, 1, 1)],
  hand: [
    card(10n, 'Ship', 'None'),
    card(11n, 'Spell', 'Enemy'),
    card(12n, 'Spell', 'Friendly'),
    card(13n, 'Spell', 'None'),
  ],
  slots: 3,
};

describe('aimOf', () => {
  it('forces attacks onto Shield ships while the enemy has one', () => {
    const attacker = { kind: 'ship', id: 1n } as const;
    expect(aimOf(attacker, fleets).targets).toEqual(new Set([shipTarget(3n)]));
    const unshielded = { ...fleets, enemyShips: [ship(4n, 1, 1)] };
    expect(aimOf(attacker, unshielded).targets).toEqual(
      new Set([shipTarget(4n), ENEMY_MOTHERSHIP])
    );
  });

  it('gives a ship that is not ready or has 0 attack no targets', () => {
    expect(aimOf({ kind: 'ship', id: 2n }, fleets).targets.size).toBe(0);
    const wall = {
      ...fleets,
      myShips: [ship(5n, 0, 2, { attack: 0, ready: true })],
    };
    expect(aimOf({ kind: 'ship', id: 5n }, wall).targets.size).toBe(0);
  });

  it('gives a ship card no slot when the lane is full', () => {
    const source = { kind: 'card', id: 10n } as const;
    expect(aimOf(source, fleets).targets).toEqual(new Set([slotTarget(2)]));
    const full = { ...fleets, myShips: [...fleets.myShips, ship(5n, 0, 2)] };
    expect(aimOf(source, full).targets.size).toBe(0);
  });

  it('aims each kind of spell at its own targets', () => {
    const targets = (id: bigint) => aimOf({ kind: 'card', id }, fleets).targets;
    expect(targets(11n)).toEqual(
      new Set([shipTarget(3n), shipTarget(4n), ENEMY_MOTHERSHIP])
    );
    expect(targets(12n)).toEqual(
      new Set([shipTarget(1n), shipTarget(2n), MY_MOTHERSHIP])
    );
    expect(targets(13n)).toEqual(new Set([ENEMY_ZONE, MY_ZONE]));
  });
});
