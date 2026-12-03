import { SenderError } from 'spacetimedb/server';
import { runAbilities, runDestroyed } from '../abilities';
import { TriggerCode } from '../codes';
import type { CardDefinition, CardRow, Ctx, Effect, Seat } from '../schema';
import { definitionOf, faceOf, rulesOf, shipsOf } from './board';
import { damageMothership, damageShip } from './effects';

export function startMove(ctx: Ctx) {
  for (const seatRow of ctx.db.seat.identity.filter(ctx.sender)) {
    const gameRow = ctx.db.game.id.find(seatRow.game_id);
    if (!gameRow || gameRow.phase.tag !== 'Playing') continue;
    if (gameRow.active_seat !== seatRow.seat_index) {
      throw new SenderError('It is not your turn');
    }
    const me = ctx.db.seat.id.update({ ...seatRow, missed_turns: 0 });
    return { gameRow, me };
  }
  throw new SenderError('You are not in a game');
}

function cardInHand(ctx: Ctx, me: Seat, cardId: bigint) {
  const row = ctx.db.card.id.find(cardId);
  if (!row || !row.owner.isEqual(me.identity) || row.game_id !== me.game_id) {
    throw new SenderError('That card is not yours');
  }
  if (!row.in_hand) throw new SenderError('That card is not in your hand');
  const def = definitionOf(ctx, row.definition_id);
  if (def.cost > me.energy) throw new SenderError('Not enough energy');
  return { row, def };
}

function spend(ctx: Ctx, me: Seat, row: CardRow, def: CardDefinition) {
  ctx.db.card.id.delete(row.id);
  ctx.db.seat.id.update({
    ...me,
    energy: me.energy - def.cost,
    hand_count: me.hand_count - 1,
  });
}

function recordCard(
  ctx: Ctx,
  me: Seat,
  row: CardRow,
  def: CardDefinition,
  shipId: bigint | undefined,
  effects: Effect[]
) {
  ctx.db.move.insert({
    game_id: me.game_id,
    seat_index: me.seat_index,
    kind: {
      tag: 'Card',
      value: { card_id: row.id, ...faceOf(def, row.holo), ship_id: shipId },
    },
    effects,
  });
}

export function playCard(ctx: Ctx, me: Seat, cardId: bigint, slot: number) {
  const { row, def } = cardInHand(ctx, me, cardId);
  if (def.type.tag !== 'Ship') {
    throw new SenderError('Cast spells with cast_spell');
  }
  const { slots } = rulesOf(ctx);
  if (slot >= slots) throw new SenderError('There is no such slot');
  const fleet = shipsOf(ctx, me.game_id, me.seat_index);
  if (fleet.length >= slots) {
    throw new SenderError(`You can have at most ${slots} ships`);
  }
  if (fleet.some(ship => ship.slot === slot)) {
    throw new SenderError('That slot is taken');
  }

  spend(ctx, me, row, def);
  const arrived = ctx.db.ship.insert({
    id: 0n,
    game_id: me.game_id,
    seat_index: me.seat_index,
    slot,
    definition_id: def.id,
    name: def.name,
    attack: def.attack,
    hull: def.hull,
    max_hull: def.hull,
    shield: def.shield,
    text: def.text,
    holo: row.holo,
    ready: def.charge,
  });
  const effects: Effect[] = [];
  runAbilities(
    {
      ctx,
      gameId: me.game_id,
      seatIndex: me.seat_index,
      self: arrived.id,
      effects,
    },
    def,
    TriggerCode.Play
  );
  recordCard(ctx, me, row, def, arrived.id, effects);
}

export function castSpell(
  ctx: Ctx,
  me: Seat,
  cardId: bigint,
  targetShipId: bigint | undefined
) {
  const { row, def } = cardInHand(ctx, me, cardId);
  if (def.type.tag !== 'Spell') {
    throw new SenderError('Play ships with play_card');
  }
  const aim = def.aim.tag;
  if (aim === 'None' && targetShipId !== undefined) {
    throw new SenderError(`${def.name} does not take a target`);
  }
  if (targetShipId !== undefined) {
    const target = ctx.db.ship.id.find(targetShipId);
    const wanted = aim === 'Enemy' ? 1 - me.seat_index : me.seat_index;
    if (
      !target ||
      target.game_id !== me.game_id ||
      target.seat_index !== wanted
    ) {
      throw new SenderError(
        aim === 'Enemy' ? 'Pick an enemy ship' : 'Pick one of your ships'
      );
    }
  }

  spend(ctx, me, row, def);
  const effects: Effect[] = [];
  runAbilities(
    {
      ctx,
      gameId: me.game_id,
      seatIndex: me.seat_index,
      chosen: targetShipId,
      effects,
    },
    def,
    TriggerCode.Play
  );
  recordCard(ctx, me, row, def, undefined, effects);
}

export function resolveAttack(
  ctx: Ctx,
  me: Seat,
  shipId: bigint,
  targetShipId: bigint | undefined
) {
  const attacker = ctx.db.ship.id.find(shipId);
  if (
    !attacker ||
    attacker.game_id !== me.game_id ||
    attacker.seat_index !== me.seat_index
  ) {
    throw new SenderError('That ship is not yours');
  }
  if (!attacker.ready) throw new SenderError('That ship cannot attack yet');

  const enemySeat = 1 - me.seat_index;
  const shieldUp = shipsOf(ctx, me.game_id, enemySeat).some(row => row.shield);
  const target =
    targetShipId === undefined ? undefined : ctx.db.ship.id.find(targetShipId);
  if (targetShipId !== undefined) {
    if (
      !target ||
      target.game_id !== me.game_id ||
      target.seat_index !== enemySeat
    ) {
      throw new SenderError('Pick an enemy ship to attack');
    }
  }
  if (shieldUp && !target?.shield) {
    throw new SenderError('Destroy the Shield ships first');
  }

  ctx.db.ship.id.update({ ...attacker, ready: false });
  const effects: Effect[] = [];
  const dealt = attacker.attack;
  if (!target) {
    damageMothership(ctx, me.game_id, enemySeat, dealt, undefined, effects);
  } else {
    const hit = damageShip(ctx, target, dealt, undefined, effects);
    if (hit) runDestroyed(ctx, hit, effects);
    // The attacker may already be destroyed.
    const after = ctx.db.ship.id.find(attacker.id);
    const struck =
      after && damageShip(ctx, after, target.attack, undefined, effects);
    if (struck) runDestroyed(ctx, struck, effects);
  }
  ctx.db.move.insert({
    game_id: me.game_id,
    seat_index: me.seat_index,
    kind: {
      tag: 'Attack',
      value: { ship_id: attacker.id, target_ship_id: target?.id },
    },
    effects,
  });
}
