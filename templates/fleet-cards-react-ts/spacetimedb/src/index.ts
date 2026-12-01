import { ScheduleAt, Timestamp, type Identity, type Infer } from 'spacetimedb';
import {
  schema,
  SenderError,
  t,
  table,
  type ReducerCtx,
} from 'spacetimedb/server';

const MOTHERSHIP_HULL = 20;
const MAX_ENERGY = 8;
const STARTING_HAND = 3;
const MAX_HAND = 7;
const MAX_SHIPS_IN_PLAY = 5;
const MAX_MISSED_TURNS = 2;
const TURN_SECONDS = 45;
const BOT_JOIN_SECONDS = 5;
const BOT_THINK_SECONDS = 1.2;
const CLEANUP_SECONDS = 60;

// A card is either a ship, which stays in play, or a spell, which takes
// effect once and is gone:
// - Damage deals `amount` damage to one enemy ship or the enemy mothership.
// - DamageAll deals `amount` damage to every enemy ship.
// - Repair restores up to `amount` hull to one of your ships or your
//   mothership.
// Spells ignore Shield.
const CardKind = t.enum('CardKind', ['Ship', 'Damage', 'DamageAll', 'Repair']);
type CardKindTag = Infer<typeof CardKind>['tag'];

type CardDef = {
  name: string;
  cost: number;
  kind: CardKindTag;
  attack: number;
  hull: number;
  shield: boolean;
  amount: number;
};

function shipCard(
  name: string,
  cost: number,
  attack: number,
  hull: number,
  shield = false
): CardDef {
  return { name, cost, kind: 'Ship', attack, hull, shield, amount: 0 };
}

function spellCard(
  name: string,
  cost: number,
  kind: CardKindTag,
  amount: number
): CardDef {
  return { name, cost, kind, attack: 0, hull: 0, shield: false, amount };
}

// Every player gets two copies of each card.
const CARDS: readonly CardDef[] = [
  shipCard('Scrap Drone', 1, 1, 2),
  shipCard('Laser Scout', 1, 2, 1),
  shipCard('Shotgun Corvette', 2, 2, 3),
  shipCard('Shield Tender', 2, 1, 4, true),
  shipCard('Missile Frigate', 3, 3, 3),
  shipCard('Sniper', 4, 5, 2),
  shipCard('Armored Cruiser', 5, 3, 7, true),
  shipCard('Bomber', 6, 6, 5),
  spellCard('Repair Drones', 1, 'Repair', 4),
  spellCard('Missile Strike', 2, 'Damage', 3),
  spellCard('Flak Burst', 4, 'DamageAll', 2),
];
const COPIES_PER_CARD = 2;
// About one card in this many is a holographic edition. It looks special
// and plays the same.
const HOLO_ONE_IN = 10;

const GamePhase = t.enum('GamePhase', ['Waiting', 'Playing', 'Finished']);
const TimerKind = t.enum('TimerKind', [
  'BotJoin',
  'BotTurn',
  'TurnTimeout',
  'Cleanup',
]);

const player = table(
  { name: 'player', public: true },
  {
    identity: t.identity().primaryKey(),
    name: t.string(),
  }
);

// One row per match. `deadline` is when the bot joins (Waiting) or when the
// current turn times out (Playing).
const game = table(
  { name: 'game', public: true },
  {
    id: t.u64().primaryKey().autoInc(),
    phase: GamePhase,
    active_seat: t.u8(),
    turn: t.u32(),
    deadline: t.timestamp(),
    winner_seat: t.u8().optional(),
  }
);

// Each player's mothership and resources. Hand and deck sizes are public;
// the cards themselves are not. `fatigue` counts the draws a player has
// tried with an empty deck; each one costs that much hull.
const seat = table(
  { name: 'seat', public: true },
  {
    id: t.u64().primaryKey().autoInc(),
    game_id: t.u64().index('btree'),
    seat_index: t.u8(),
    identity: t.identity().index('btree'),
    name: t.string(),
    is_bot: t.bool(),
    hull: t.u8(),
    energy: t.u8(),
    max_energy: t.u8(),
    hand_count: t.u8(),
    deck_count: t.u8(),
    fatigue: t.u8(),
    missed_turns: t.u8(),
  }
);

// Ships in play are public, so both players see the board.
const ship = table(
  { name: 'ship', public: true },
  {
    id: t.u64().primaryKey().autoInc(),
    game_id: t.u64().index('btree'),
    seat_index: t.u8(),
    name: t.string(),
    cost: t.u8(),
    attack: t.u8(),
    hull: t.u8(),
    max_hull: t.u8(),
    shield: t.bool(),
    holo: t.bool(),
    ready: t.bool(),
  }
);

// Cards in decks and hands. This table is private: clients only see their
// own hand, through the `my_hand` view.
const card = table(
  { name: 'card' },
  {
    id: t.u64().primaryKey().autoInc(),
    game_id: t.u64().index('btree'),
    owner: t.identity().index('btree'),
    seat_index: t.u8(),
    card_index: t.u8(),
    holo: t.bool(),
    in_hand: t.bool(),
  }
);

const gameTimer = table(
  { name: 'game_timer' },
  {
    scheduled_id: t.u64().primaryKey().autoInc(),
    scheduled_at: t.scheduleAt(),
    game_id: t.u64(),
    turn: t.u32(),
    kind: TimerKind,
  }
);

const spacetimedb = schema({ player, game, seat, ship, card, gameTimer });
export default spacetimedb;

type Ctx = ReducerCtx<typeof spacetimedb.schemaType>;
type Game = Infer<typeof game.rowType>;
type Seat = Infer<typeof seat.rowType>;
type TimerKindTag = Infer<typeof TimerKind>['tag'];

const handCardRow = t.row('HandCard', {
  id: t.u64(),
  game_id: t.u64(),
  name: t.string(),
  cost: t.u8(),
  kind: CardKind,
  attack: t.u8(),
  hull: t.u8(),
  shield: t.bool(),
  amount: t.u8(),
  holo: t.bool(),
});

export const my_hand = spacetimedb.view(
  { name: 'my_hand', public: true },
  t.array(handCardRow),
  ctx =>
    [...ctx.db.card.owner.filter(ctx.sender)]
      .filter(row => row.in_hand)
      .map(row => {
        const def = CARDS[row.card_index]!;
        return {
          id: row.id,
          game_id: row.game_id,
          name: def.name,
          cost: def.cost,
          kind: { tag: def.kind },
          attack: def.attack,
          hull: def.hull,
          shield: def.shield,
          amount: def.amount,
          holo: row.holo,
        };
      })
);

function secondsFromNow(ctx: Ctx, seconds: number) {
  return new Timestamp(
    ctx.timestamp.microsSinceUnixEpoch + BigInt(Math.round(seconds * 1e6))
  );
}

function schedule(
  ctx: Ctx,
  gameId: bigint,
  turn: number,
  kind: TimerKindTag,
  seconds: number
) {
  ctx.db.gameTimer.insert({
    scheduled_id: 0n,
    scheduled_at: ScheduleAt.time(
      secondsFromNow(ctx, seconds).microsSinceUnixEpoch
    ),
    game_id: gameId,
    turn,
    kind: { tag: kind },
  });
}

function seatsOf(ctx: Ctx, gameId: bigint) {
  return [...ctx.db.seat.game_id.filter(gameId)].sort(
    (a, b) => a.seat_index - b.seat_index
  );
}

function shipsOf(ctx: Ctx, gameId: bigint, seatIndex: number) {
  return [...ctx.db.ship.game_id.filter(gameId)].filter(
    row => row.seat_index === seatIndex
  );
}

function addSeat(
  ctx: Ctx,
  gameId: bigint,
  seatIndex: number,
  identity: Identity,
  name: string,
  isBot: boolean
) {
  ctx.db.seat.insert({
    id: 0n,
    game_id: gameId,
    seat_index: seatIndex,
    identity,
    name,
    is_bot: isBot,
    hull: MOTHERSHIP_HULL,
    energy: 0,
    max_energy: 0,
    hand_count: 0,
    deck_count: CARDS.length * COPIES_PER_CARD,
    fatigue: 0,
    missed_turns: 0,
  });
  CARDS.forEach((_def, cardIndex) => {
    for (let copy = 0; copy < COPIES_PER_CARD; copy++) {
      ctx.db.card.insert({
        id: 0n,
        game_id: gameId,
        owner: identity,
        seat_index: seatIndex,
        card_index: cardIndex,
        holo: ctx.random.integerInRange(1, HOLO_ONE_IN) === 1,
        in_hand: false,
      });
    }
  });
}

// Decks are never stored in order: each draw picks a random card left in the
// deck, so there is no hidden order for anyone to read. Drawing from an empty
// deck damages your mothership instead, a little more each time, so every
// game ends. A full hand skips the draw but not the damage.
function drawCard(ctx: Ctx, seatRow: Seat) {
  const deck = [...ctx.db.card.game_id.filter(seatRow.game_id)].filter(
    row => row.seat_index === seatRow.seat_index && !row.in_hand
  );
  if (deck.length === 0) {
    const fatigue = seatRow.fatigue + 1;
    return ctx.db.seat.id.update({
      ...seatRow,
      fatigue,
      hull: Math.max(0, seatRow.hull - fatigue),
    });
  }
  if (seatRow.hand_count >= MAX_HAND) return seatRow;
  const drawn = deck[ctx.random.integerInRange(0, deck.length - 1)]!;
  ctx.db.card.id.update({ ...drawn, in_hand: true });
  return ctx.db.seat.id.update({
    ...seatRow,
    hand_count: seatRow.hand_count + 1,
    deck_count: seatRow.deck_count - 1,
  });
}

function startGame(ctx: Ctx, gameRow: Game) {
  for (const seatRow of seatsOf(ctx, gameRow.id)) {
    let current = seatRow;
    for (let i = 0; i < STARTING_HAND; i++) current = drawCard(ctx, current);
  }
  startTurn(ctx, gameRow, ctx.random.integerInRange(0, 1), 1);
}

function startTurn(ctx: Ctx, gameRow: Game, seatIndex: number, turn: number) {
  let active = seatsOf(ctx, gameRow.id)[seatIndex]!;
  const maxEnergy = Math.min(active.max_energy + 1, MAX_ENERGY);
  active = ctx.db.seat.id.update({
    ...active,
    max_energy: maxEnergy,
    energy: maxEnergy,
  });
  active = drawCard(ctx, active);
  for (const row of shipsOf(ctx, gameRow.id, seatIndex)) {
    ctx.db.ship.id.update({ ...row, ready: true });
  }

  const started = ctx.db.game.id.update({
    ...gameRow,
    phase: { tag: 'Playing' },
    active_seat: seatIndex,
    turn,
    deadline: secondsFromNow(ctx, TURN_SECONDS),
  });
  if (active.hull === 0) {
    finishGame(ctx, started, 1 - seatIndex);
    return;
  }
  schedule(ctx, gameRow.id, turn, 'TurnTimeout', TURN_SECONDS);
  if (active.is_bot) {
    schedule(ctx, gameRow.id, turn, 'BotTurn', BOT_THINK_SECONDS);
  }
}

function endTurn(ctx: Ctx, gameRow: Game) {
  startTurn(ctx, gameRow, 1 - gameRow.active_seat, gameRow.turn + 1);
}

function finishGame(ctx: Ctx, gameRow: Game, winnerSeat: number) {
  ctx.db.game.id.update({
    ...gameRow,
    phase: { tag: 'Finished' },
    winner_seat: winnerSeat,
    deadline: secondsFromNow(ctx, CLEANUP_SECONDS),
  });
  schedule(ctx, gameRow.id, gameRow.turn, 'Cleanup', CLEANUP_SECONDS);
}

function deleteGame(ctx: Ctx, gameId: bigint) {
  for (const row of [...ctx.db.card.game_id.filter(gameId)]) {
    ctx.db.card.id.delete(row.id);
  }
  for (const row of [...ctx.db.ship.game_id.filter(gameId)]) {
    ctx.db.ship.id.delete(row.id);
  }
  for (const row of [...ctx.db.seat.game_id.filter(gameId)]) {
    ctx.db.seat.id.delete(row.id);
  }
  ctx.db.game.id.delete(gameId);
}

// Finds the caller's game and checks it is their turn. Any move also resets
// their missed-turn count, so only idle players forfeit.
function startMove(ctx: Ctx) {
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

// Finds a card in the player's hand that they can pay for.
function cardInHand(ctx: Ctx, me: Seat, cardId: bigint) {
  const row = ctx.db.card.id.find(cardId);
  if (!row || !row.owner.isEqual(me.identity) || row.game_id !== me.game_id) {
    throw new SenderError('That card is not yours');
  }
  if (!row.in_hand) throw new SenderError('That card is not in your hand');
  const def = CARDS[row.card_index]!;
  if (def.cost > me.energy) throw new SenderError('Not enough energy');
  return { row, def };
}

function playCard(ctx: Ctx, me: Seat, cardId: bigint) {
  const { row, def } = cardInHand(ctx, me, cardId);
  if (def.kind !== 'Ship') throw new SenderError('Cast spells with cast_spell');
  if (shipsOf(ctx, me.game_id, me.seat_index).length >= MAX_SHIPS_IN_PLAY) {
    throw new SenderError(`You can have at most ${MAX_SHIPS_IN_PLAY} ships`);
  }

  ctx.db.card.id.delete(row.id);
  ctx.db.ship.insert({
    id: 0n,
    game_id: me.game_id,
    seat_index: me.seat_index,
    name: def.name,
    cost: def.cost,
    attack: def.attack,
    hull: def.hull,
    max_hull: def.hull,
    shield: def.shield,
    holo: row.holo,
    ready: false,
  });
  return ctx.db.seat.id.update({
    ...me,
    energy: me.energy - def.cost,
    hand_count: me.hand_count - 1,
  });
}

function damageShip(
  ctx: Ctx,
  target: Infer<typeof ship.rowType>,
  amount: number
) {
  const hull = Math.max(0, target.hull - amount);
  if (hull === 0) ctx.db.ship.id.delete(target.id);
  else ctx.db.ship.id.update({ ...target, hull });
}

// Casts a spell from the player's hand. A spell that needs a target takes an
// enemy ship (Damage) or one of your ships (Repair); leave out
// `targetShipId` to aim it at a mothership instead.
function castSpell(
  ctx: Ctx,
  gameRow: Game,
  me: Seat,
  cardId: bigint,
  targetShipId: bigint | undefined
) {
  const { row, def } = cardInHand(ctx, me, cardId);
  if (def.kind === 'Ship') throw new SenderError('Play ships with play_card');
  const enemySeat = 1 - me.seat_index;

  let target: Infer<typeof ship.rowType> | undefined;
  if (targetShipId !== undefined) {
    if (def.kind === 'DamageAll') {
      throw new SenderError(`${def.name} does not take a target`);
    }
    target = ctx.db.ship.id.find(targetShipId) ?? undefined;
    const wanted = def.kind === 'Damage' ? enemySeat : me.seat_index;
    if (
      !target ||
      target.game_id !== gameRow.id ||
      target.seat_index !== wanted
    ) {
      throw new SenderError(
        def.kind === 'Damage' ? 'Pick an enemy ship' : 'Pick one of your ships'
      );
    }
  }

  ctx.db.card.id.delete(row.id);
  me = ctx.db.seat.id.update({
    ...me,
    energy: me.energy - def.cost,
    hand_count: me.hand_count - 1,
  });

  switch (def.kind) {
    case 'Damage': {
      if (target) {
        damageShip(ctx, target, def.amount);
        return;
      }
      const enemy = seatsOf(ctx, gameRow.id)[enemySeat]!;
      const hull = Math.max(0, enemy.hull - def.amount);
      ctx.db.seat.id.update({ ...enemy, hull });
      if (hull === 0) finishGame(ctx, gameRow, me.seat_index);
      return;
    }
    case 'DamageAll':
      for (const enemyShip of shipsOf(ctx, gameRow.id, enemySeat)) {
        damageShip(ctx, enemyShip, def.amount);
      }
      return;
    case 'Repair':
      if (target) {
        const hull = Math.min(target.max_hull, target.hull + def.amount);
        ctx.db.ship.id.update({ ...target, hull });
      } else {
        const hull = Math.min(MOTHERSHIP_HULL, me.hull + def.amount);
        ctx.db.seat.id.update({ ...me, hull });
      }
      return;
  }
}

function resolveAttack(
  ctx: Ctx,
  gameRow: Game,
  me: Seat,
  shipId: bigint,
  targetShipId: bigint | undefined
) {
  const attacker = ctx.db.ship.id.find(shipId);
  if (
    !attacker ||
    attacker.game_id !== gameRow.id ||
    attacker.seat_index !== me.seat_index
  ) {
    throw new SenderError('That ship is not yours');
  }
  if (!attacker.ready) throw new SenderError('That ship cannot attack yet');

  const enemySeat = 1 - me.seat_index;
  const shieldUp = shipsOf(ctx, gameRow.id, enemySeat).some(row => row.shield);

  if (targetShipId === undefined) {
    if (shieldUp) throw new SenderError('Destroy the Shield ships first');
    ctx.db.ship.id.update({ ...attacker, ready: false });
    const enemy = seatsOf(ctx, gameRow.id)[enemySeat]!;
    const hull = Math.max(0, enemy.hull - attacker.attack);
    ctx.db.seat.id.update({ ...enemy, hull });
    if (hull === 0) finishGame(ctx, gameRow, me.seat_index);
    return;
  }

  const target = ctx.db.ship.id.find(targetShipId);
  if (
    !target ||
    target.game_id !== gameRow.id ||
    target.seat_index !== enemySeat
  ) {
    throw new SenderError('Pick an enemy ship to attack');
  }
  if (shieldUp && !target.shield) {
    throw new SenderError('Destroy the Shield ships first');
  }

  // Ships trade damage. A ship at 0 hull is destroyed.
  damageShip(ctx, target, attacker.attack);
  damageShip(ctx, { ...attacker, ready: false }, target.attack);
}

const isFinished = (ctx: Ctx, gameId: bigint) =>
  ctx.db.game.id.find(gameId)?.phase.tag === 'Finished';

// How the computer casts a spell: a strike destroys the strongest enemy ship
// it can, or hits the mothership; flak waits for two targets; repairs go to
// its own mothership once it has lost enough hull. Otherwise it holds the
// card.
function botCastSpell(ctx: Ctx, gameRow: Game, me: Seat, cardId: bigint) {
  const def = CARDS[ctx.db.card.id.find(cardId)!.card_index]!;
  const enemyShips = shipsOf(ctx, gameRow.id, 1 - me.seat_index);
  switch (def.kind) {
    case 'Damage': {
      const kill = enemyShips
        .filter(row => row.hull <= def.amount)
        .sort((a, b) => b.attack - a.attack)[0];
      castSpell(ctx, gameRow, me, cardId, kill?.id);
      return;
    }
    case 'DamageAll':
      if (enemyShips.length >= 2) {
        castSpell(ctx, gameRow, me, cardId, undefined);
      }
      return;
    case 'Repair':
      if (me.hull <= MOTHERSHIP_HULL - def.amount) {
        castSpell(ctx, gameRow, me, cardId, undefined);
      }
      return;
  }
}

// The computer opponent: play the most expensive cards it can afford, then
// attack with every ready ship, Shield ships first.
function playBotTurn(ctx: Ctx, gameRow: Game) {
  const seatIndex = gameRow.active_seat;
  const hand = [...ctx.db.card.game_id.filter(gameRow.id)]
    .filter(row => row.seat_index === seatIndex && row.in_hand)
    .sort((a, b) => CARDS[b.card_index]!.cost - CARDS[a.card_index]!.cost);
  for (const row of hand) {
    const me = seatsOf(ctx, gameRow.id)[seatIndex]!;
    const def = CARDS[row.card_index]!;
    if (def.cost > me.energy) continue;
    if (def.kind !== 'Ship') {
      botCastSpell(ctx, gameRow, me, row.id);
      if (isFinished(ctx, gameRow.id)) return;
    } else if (shipsOf(ctx, gameRow.id, seatIndex).length < MAX_SHIPS_IN_PLAY) {
      playCard(ctx, me, row.id);
    }
  }
  const me = seatsOf(ctx, gameRow.id)[seatIndex]!;

  for (const attacker of shipsOf(ctx, gameRow.id, me.seat_index)) {
    if (!attacker.ready) continue;
    const shield = shipsOf(ctx, gameRow.id, 1 - me.seat_index).find(
      row => row.shield
    );
    resolveAttack(ctx, gameRow, me, attacker.id, shield?.id);
    if (isFinished(ctx, gameRow.id)) return;
  }
  endTurn(ctx, gameRow);
}

export const set_name = spacetimedb.reducer(
  { name: t.string() },
  (ctx, { name }) => {
    const trimmed = name.trim();
    if (trimmed.length === 0 || trimmed.length > 20) {
      throw new SenderError('Names must be between 1 and 20 characters');
    }
    const existing = ctx.db.player.identity.find(ctx.sender);
    if (existing) ctx.db.player.identity.update({ ...existing, name: trimmed });
    else ctx.db.player.insert({ identity: ctx.sender, name: trimmed });
  }
);

// Join a player who is waiting, or wait for one. If nobody joins within a
// few seconds, the computer takes the empty seat.
export const find_game = spacetimedb.reducer(ctx => {
  const me = ctx.db.player.identity.find(ctx.sender);
  if (!me) throw new SenderError('Choose a name first');

  for (const seatRow of ctx.db.seat.identity.filter(ctx.sender)) {
    const gameRow = ctx.db.game.id.find(seatRow.game_id);
    if (gameRow && gameRow.phase.tag !== 'Finished') {
      throw new SenderError('You are already in a game');
    }
  }

  const waiting = [...ctx.db.game.iter()].find(
    row => row.phase.tag === 'Waiting'
  );
  if (waiting) {
    addSeat(ctx, waiting.id, 1, ctx.sender, me.name, false);
    startGame(ctx, waiting);
    return;
  }

  const created = ctx.db.game.insert({
    id: 0n,
    phase: { tag: 'Waiting' },
    active_seat: 0,
    turn: 0,
    deadline: secondsFromNow(ctx, BOT_JOIN_SECONDS),
    winner_seat: undefined,
  });
  addSeat(ctx, created.id, 0, ctx.sender, me.name, false);
  schedule(ctx, created.id, 0, 'BotJoin', BOT_JOIN_SECONDS);
});

export const play_card = spacetimedb.reducer(
  { card_id: t.u64() },
  (ctx, { card_id }) => {
    const { me } = startMove(ctx);
    playCard(ctx, me, card_id);
  }
);

// Leave out `target_ship_id` to aim the spell at a mothership: the enemy's
// for Missile Strike, yours for Repair Drones. Flak Burst takes no target.
export const cast_spell = spacetimedb.reducer(
  { card_id: t.u64(), target_ship_id: t.u64().optional() },
  (ctx, { card_id, target_ship_id }) => {
    const { gameRow, me } = startMove(ctx);
    castSpell(ctx, gameRow, me, card_id, target_ship_id);
  }
);

// Leave out `target_ship_id` to attack the enemy mothership.
export const attack = spacetimedb.reducer(
  { ship_id: t.u64(), target_ship_id: t.u64().optional() },
  (ctx, { ship_id, target_ship_id }) => {
    const { gameRow, me } = startMove(ctx);
    resolveAttack(ctx, gameRow, me, ship_id, target_ship_id);
  }
);

export const end_turn = spacetimedb.reducer(ctx => {
  const { gameRow } = startMove(ctx);
  endTurn(ctx, gameRow);
});

export const concede = spacetimedb.reducer(ctx => {
  for (const seatRow of ctx.db.seat.identity.filter(ctx.sender)) {
    const gameRow = ctx.db.game.id.find(seatRow.game_id);
    if (gameRow?.phase.tag === 'Playing') {
      finishGame(ctx, gameRow, 1 - seatRow.seat_index);
      return;
    }
    if (gameRow?.phase.tag === 'Waiting') {
      deleteGame(ctx, gameRow.id);
      return;
    }
  }
  throw new SenderError('You are not in a game');
});

export const run_timer = spacetimedb.reducer(
  { onSchedule: gameTimer },
  { arg: gameTimer.rowType },
  (ctx, { arg }) => {
    if (!ctx.sender.isEqual(ctx.identity)) {
      throw new SenderError('Timers can only be run by the scheduler');
    }
    const gameRow = ctx.db.game.id.find(arg.game_id);
    if (!gameRow) return;

    switch (arg.kind.tag) {
      case 'BotJoin':
        if (gameRow.phase.tag !== 'Waiting') return;
        addSeat(ctx, gameRow.id, 1, ctx.identity, 'Fleet AI', true);
        startGame(ctx, gameRow);
        return;
      case 'BotTurn':
        if (gameRow.phase.tag !== 'Playing' || gameRow.turn !== arg.turn)
          return;
        playBotTurn(ctx, gameRow);
        return;
      case 'TurnTimeout': {
        if (gameRow.phase.tag !== 'Playing' || gameRow.turn !== arg.turn)
          return;
        const active = seatsOf(ctx, gameRow.id)[gameRow.active_seat]!;
        const missed = active.missed_turns + 1;
        ctx.db.seat.id.update({ ...active, missed_turns: missed });
        if (missed >= MAX_MISSED_TURNS) {
          finishGame(ctx, gameRow, 1 - active.seat_index);
        } else {
          endTurn(ctx, gameRow);
        }
        return;
      }
      case 'Cleanup':
        if (gameRow.phase.tag === 'Finished') deleteGame(ctx, gameRow.id);
        return;
    }
  }
);
