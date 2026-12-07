import { SenderError } from 'spacetimedb/server';
import { runAbilities, runDestroyed } from '../abilities';
import { TriggerCode } from '../codes';
import type { CardDefinition, CardRow, Ctx, Effect, Seat } from '../schema';
import { currentGame, definitionOf, faceOf, rulesOf, shipsOf } from './board';
import { damageMothership, damageShip } from './effects';

export function startMove(ctx: Ctx) {
  const current = currentGame(ctx);
  if (current?.gameRow.phase.tag !== 'Playing') {
    throw new SenderError('You are not in a game');
  }
  const { seatRow, gameRow } = current;
  if (gameRow.activeSeat !== seatRow.seatIndex) {
    throw new SenderError('It is not your turn');
  }
  const me = ctx.db.seat.id.update({ ...seatRow, missedTurns: 0 });
  return { gameRow, me };
}

function cardInHand(ctx: Ctx, me: Seat, cardId: bigint) {
  const row = ctx.db.card.id.find(cardId);
  if (!row || !row.identity.isEqual(me.identity) || row.gameId !== me.gameId) {
    throw new SenderError('That card is not yours');
  }
  if (!row.inHand) throw new SenderError('That card is not in your hand');
  const def = definitionOf(ctx, row.definitionId);
  if (def.cost > me.energy) throw new SenderError('Not enough energy');
  return { row, def };
}

function shipInSeat(
  ctx: Ctx,
  gameId: bigint,
  seatIndex: number,
  shipId: bigint,
  error: string
) {
  const row = ctx.db.ship.id.find(shipId);
  if (row?.gameId !== gameId || row.seatIndex !== seatIndex) {
    throw new SenderError(error);
  }
  return row;
}

function spend(ctx: Ctx, me: Seat, row: CardRow, def: CardDefinition) {
  ctx.db.card.id.delete(row.id);
  ctx.db.seat.id.update({
    ...me,
    energy: me.energy - def.cost,
    handCount: me.handCount - 1,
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
    gameId: me.gameId,
    seatIndex: me.seatIndex,
    kind: {
      tag: 'Card',
      value: { cardId: row.id, ...faceOf(def, row.holo), shipId },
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
  const fleet = shipsOf(ctx, me.gameId, me.seatIndex);
  if (fleet.length >= slots) {
    throw new SenderError(`You can have at most ${slots} ships`);
  }
  if (fleet.some(ship => ship.slot === slot)) {
    throw new SenderError('That slot is taken');
  }

  spend(ctx, me, row, def);
  const arrived = ctx.db.ship.insert({
    id: 0n,
    gameId: me.gameId,
    seatIndex: me.seatIndex,
    slot,
    definitionId: def.id,
    name: def.name,
    attack: def.attack,
    hull: def.hull,
    maxHull: def.hull,
    shield: def.shield,
    text: def.text,
    holo: row.holo,
    ready: def.charge,
  });
  const effects: Effect[] = [];
  runAbilities(
    {
      ctx,
      gameId: me.gameId,
      seatIndex: me.seatIndex,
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
    const enemy = aim === 'Enemy';
    shipInSeat(
      ctx,
      me.gameId,
      enemy ? 1 - me.seatIndex : me.seatIndex,
      targetShipId,
      enemy ? 'Pick an enemy ship' : 'Pick one of your ships'
    );
  }

  spend(ctx, me, row, def);
  const effects: Effect[] = [];
  runAbilities(
    {
      ctx,
      gameId: me.gameId,
      seatIndex: me.seatIndex,
      chosen: targetShipId,
      effects,
    },
    def,
    TriggerCode.Play
  );
  recordCard(ctx, me, row, def, undefined, effects);
}

export function attack(
  ctx: Ctx,
  me: Seat,
  shipId: bigint,
  targetShipId: bigint | undefined
) {
  const attacker = shipInSeat(
    ctx,
    me.gameId,
    me.seatIndex,
    shipId,
    'That ship is not yours'
  );
  if (!attacker.ready) throw new SenderError('That ship cannot attack yet');
  if (attacker.attack === 0) throw new SenderError('That ship cannot attack');

  const enemySeat = 1 - me.seatIndex;
  const shieldUp = shipsOf(ctx, me.gameId, enemySeat).some(row => row.shield);
  const target =
    targetShipId === undefined
      ? undefined
      : shipInSeat(
          ctx,
          me.gameId,
          enemySeat,
          targetShipId,
          'Pick an enemy ship to attack'
        );
  if (shieldUp && !target?.shield) {
    throw new SenderError('Destroy the Shield ships first');
  }

  const spent = ctx.db.ship.id.update({ ...attacker, ready: false });
  const effects: Effect[] = [];
  if (!target) {
    damageMothership(
      ctx,
      me.gameId,
      enemySeat,
      spent.attack,
      undefined,
      effects
    );
  } else {
    const hit = damageShip(ctx, target, spent.attack, undefined, effects);
    const struck =
      target.attack > 0
        ? damageShip(ctx, spent, target.attack, undefined, effects)
        : undefined;
    if (hit) runDestroyed(ctx, hit, effects);
    if (struck) runDestroyed(ctx, struck, effects);
  }
  ctx.db.move.insert({
    gameId: me.gameId,
    seatIndex: me.seatIndex,
    kind: {
      tag: 'Attack',
      value: { shipId: attacker.id, targetShipId: target?.id },
    },
    effects,
  });
}
