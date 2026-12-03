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
// The pause between the computer's moves.
const BOT_MOVE_SECONDS = 1.6;
const CLEANUP_SECONDS = 60;

// A card is either a ship, which stays in play, or a spell, which takes
// effect once and is gone. What a card does beyond a ship's attack and hull
// is in its abilities. Each ability has:
//
// A trigger, the moment it goes off:
// - Play: when the card is played. A spell does everything it does this way.
// - Destroyed: when the ship is destroyed.
// - TurnStart, TurnEnd: at the start or end of its player's turn, while the
//   ship is in play.
//
// An action, done `amount` times over:
// - Damage: deal damage. Shield does not stop it.
// - Repair: restore hull, up to the most the target can have.
// - Boost: give a ship +amount attack and +amount hull. It only acts on the
//   ships the card names, never on a Chosen target.
// - Draw: draw cards. It has no target.
//
// A target:
// - Chosen: one target the player picks when they cast the spell. Only a
//   spell can have it, on one ability. A damage ability takes an enemy ship
//   or the enemy mothership, and a repair one of your ships or your
//   mothership.
// - EnemyShips, FriendlyShips: every ship on that side.
// - RandomEnemy: a random enemy ship, or the enemy mothership if there are
//   no enemy ships.
// - EnemyMothership, MyMothership.
// - Self: the ship that has the ability.
//
// A new action or target needs a case in `targetsOf` or `act`, and in
// `sentence` for the card text. A new action that can take a Chosen target
// also needs a case in `aimOf`, which says which side the player picks
// from, and in `act`, which says which side it works against. `act` also
// adds what it did to the move's effects, which is all the client shows of
// it. Nothing else changes: the client reads what a card does from the text
// and `aim` that the server sends with it.
type Trigger = 'Play' | 'Destroyed' | 'TurnStart' | 'TurnEnd';
type Target =
  | 'Chosen'
  | 'EnemyShips'
  | 'FriendlyShips'
  | 'RandomEnemy'
  | 'EnemyMothership'
  | 'MyMothership'
  | 'Self';
type ShipTarget = 'EnemyShips' | 'FriendlyShips' | 'Self';
type Ability =
  | {
      trigger: Trigger;
      action: 'Damage' | 'Repair';
      target: Target;
      amount: number;
    }
  | {
      trigger: Trigger;
      action: 'Boost';
      target: ShipTarget;
      amount: number;
    }
  | { trigger: Trigger; action: 'Draw'; amount: number };

const damage = (trigger: Trigger, target: Target, amount: number): Ability => ({
  trigger,
  action: 'Damage',
  target,
  amount,
});
const repair = (trigger: Trigger, target: Target, amount: number): Ability => ({
  trigger,
  action: 'Repair',
  target,
  amount,
});
const boost = (
  trigger: Trigger,
  target: ShipTarget,
  amount: number
): Ability => ({
  trigger,
  action: 'Boost',
  target,
  amount,
});
const draw = (trigger: Trigger, amount: number): Ability => ({
  trigger,
  action: 'Draw',
  amount,
});

// Keywords change how a ship plays:
// - Shield: while a player has a Shield ship in play, the other player's
//   ships must attack a Shield ship.
// - Charge: the ship can attack on the turn it arrives.
type Keyword = 'Shield' | 'Charge';

const CardKind = t.enum('CardKind', ['Ship', 'Spell']);
type CardKindTag = Infer<typeof CardKind>['tag'];

// What a player picks when they cast a spell: nothing, an enemy ship or the
// enemy mothership, or one of their ships or their mothership. It follows
// from the spell's Chosen ability.
const Aim = t.enum('Aim', ['None', 'Enemy', 'Friendly']);
type AimTag = Infer<typeof Aim>['tag'];

type CardDef = {
  name: string;
  cost: number;
  kind: CardKindTag;
  attack: number;
  hull: number;
  keywords: Keyword[];
  abilities: Ability[];
};

// A ship card: its name, cost, attack and hull, then any keywords and
// abilities.
function shipCard(
  name: string,
  cost: number,
  attack: number,
  hull: number,
  ...extras: (Keyword | Ability)[]
): CardDef {
  return {
    name,
    cost,
    kind: 'Ship',
    attack,
    hull,
    keywords: extras.filter(extra => typeof extra === 'string'),
    abilities: extras.filter(extra => typeof extra !== 'string'),
  };
}

function spellCard(
  name: string,
  cost: number,
  ...abilities: Ability[]
): CardDef {
  return {
    name,
    cost,
    kind: 'Spell',
    attack: 0,
    hull: 0,
    keywords: [],
    abilities,
  };
}

// Every player gets two copies of each card. Each card's drawing is looked up
// by its name in src/art/Ships.tsx or src/art/Spells.tsx.
// prettier-ignore
const CARDS: readonly CardDef[] = [
  shipCard('Scrap Drone', 1, 1, 2, repair('Destroyed', 'MyMothership', 2)),
  shipCard('Laser Scout', 1, 2, 1, 'Charge'),
  shipCard('Shotgun Corvette', 2, 2, 3, draw('Play', 1)),
  shipCard('Shield Tender', 2, 1, 4, 'Shield', repair('TurnEnd', 'FriendlyShips', 1)),
  shipCard('Missile Frigate', 3, 3, 3, damage('Play', 'RandomEnemy', 2)),
  shipCard('Sniper', 4, 5, 2, boost('Play', 'FriendlyShips', 1)),
  shipCard('Armored Cruiser', 5, 3, 7, 'Shield', boost('TurnStart', 'Self', 1)),
  shipCard('Bomber', 6, 6, 5, damage('Play', 'EnemyShips', 1)),
  spellCard('Repair Drones', 1, repair('Play', 'Chosen', 4)),
  spellCard('Missile Strike', 2, damage('Play', 'Chosen', 3)),
  spellCard('Flak Burst', 4, damage('Play', 'EnemyShips', 2)),
];
const COPIES_PER_CARD = 2;
// About one card in this many is a holographic edition. It looks special
// and plays the same.
const HOLO_ONE_IN = 10;

const aimOf = (def: CardDef): AimTag => {
  const chosen = def.abilities.find(
    ability => ability.action !== 'Draw' && ability.target === 'Chosen'
  );
  if (!chosen) return 'None';
  return chosen.action === 'Damage' ? 'Enemy' : 'Friendly';
};

const has = (def: CardDef, keyword: Keyword) => def.keywords.includes(keyword);

// A card's text, written from its abilities, so it is always what the card
// does. A ship's abilities say when they go off; a spell's all go off when it
// is played.
const WHOM: Record<Exclude<Target, 'Chosen'>, string> = {
  EnemyShips: 'every enemy ship',
  FriendlyShips: 'your ships',
  RandomEnemy: 'a random enemy',
  EnemyMothership: 'the enemy mothership',
  MyMothership: 'your mothership',
  Self: 'this ship',
};
const WHEN: Record<Trigger, string> = {
  Play: 'Played',
  Destroyed: 'Destroyed',
  TurnStart: 'Turn start',
  TurnEnd: 'Turn end',
};

function sentence(ability: Ability) {
  if (ability.action === 'Draw') {
    return ability.amount === 1
      ? 'draw a card'
      : `draw ${ability.amount} cards`;
  }
  const to = ability.target === 'Chosen' ? '' : ` to ${WHOM[ability.target]}`;
  switch (ability.action) {
    case 'Damage':
      return `deal ${ability.amount} damage${to}`;
    case 'Repair':
      return `restore ${ability.amount} hull${to}`;
    case 'Boost':
      return `give ${WHOM[ability.target]} +${ability.amount}/+${ability.amount}`;
  }
}

function textOf(def: CardDef) {
  return def.abilities
    .map(ability => {
      const words = sentence(ability);
      return def.kind === 'Spell'
        ? words[0]!.toUpperCase() + words.slice(1)
        : `${WHEN[ability.trigger]}: ${words}`;
    })
    .join('. ');
}

// A card that breaks the rules above would do nothing, or something no
// player could aim, so the module refuses to start with one. Its text must
// also fit on the card: a ship's under its drawing, a spell's in its foot.
const ROOM = { Ship: 66, Spell: 50 };

function problemWith(def: CardDef) {
  const aimed = def.abilities.filter(
    ability => ability.action !== 'Draw' && ability.target === 'Chosen'
  );
  const onSelf = def.abilities.filter(
    ability => ability.action !== 'Draw' && ability.target === 'Self'
  );
  if (def.kind === 'Ship' && aimed.length > 0) {
    return 'only a spell can have a Chosen target';
  }
  if (aimed.length > 1) return 'a spell can have one Chosen target at most';
  if (def.kind === 'Spell' && def.abilities.some(a => a.trigger !== 'Play')) {
    return 'a spell only acts when it is played';
  }
  if (def.kind === 'Spell' && onSelf.length > 0) {
    return 'a spell is not a ship, so it cannot act on Self';
  }
  if (onSelf.some(ability => ability.trigger === 'Destroyed')) {
    return 'a destroyed ship is gone, so it cannot act on Self';
  }
  if (def.abilities.some(ability => ability.amount < 1)) {
    return 'every amount must be at least 1';
  }
  if (textOf(def).length > ROOM[def.kind]) {
    return `its text is longer than the ${ROOM[def.kind]} letters that fit`;
  }
  return undefined;
}

for (const def of CARDS) {
  const problem = problemWith(def);
  if (problem) throw new Error(`${def.name}: ${problem}`);
}

const GamePhase = t.enum('GamePhase', ['Waiting', 'Playing', 'Finished']);
const TimerKind = t.enum('TimerKind', [
  'BotJoin',
  'BotTurn',
  'TurnTimeout',
  'Cleanup',
]);

// Every table but `move` is private. Clients see their own games through
// the views below.
const player = table(
  { name: 'player' },
  {
    identity: t.identity().primaryKey(),
    name: t.string(),
  }
);

// One row per match. `deadline` is when the bot joins (Waiting) or when the
// current turn times out (Playing).
const game = table(
  { name: 'game' },
  {
    id: t.u64().primaryKey().autoInc(),
    phase: GamePhase,
    active_seat: t.u8(),
    turn: t.u32(),
    deadline: t.timestamp(),
    winner_seat: t.u8().optional(),
  }
);

// Each player's mothership and resources. Both players see hand and deck
// sizes, but not the cards themselves. `fatigue` counts the draws a player has
// tried with an empty deck; each one costs that much hull.
const seat = table(
  { name: 'seat' },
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

// Ships in play. Both players see them. Each ship sits
// in the `slot` of its fleet's row (0 to MAX_SHIPS_IN_PLAY - 1) that its
// player chose, and stays there until it is destroyed.
const ship = table(
  { name: 'ship' },
  {
    id: t.u64().primaryKey().autoInc(),
    game_id: t.u64().index('btree'),
    seat_index: t.u8(),
    slot: t.u8(),
    // The card it was played from, in CARDS, which holds its abilities.
    card_index: t.u8(),
    name: t.string(),
    attack: t.u8(),
    hull: t.u8(),
    max_hull: t.u8(),
    shield: t.bool(),
    // What its abilities do, in words.
    text: t.string(),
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

// What it takes to draw a card's face. A card in your hand has these
// columns, and so does a card that was played.
const cardFace = () => ({
  name: t.string(),
  cost: t.u8(),
  kind: CardKind,
  attack: t.u8(),
  hull: t.u8(),
  shield: t.bool(),
  charge: t.bool(),
  // What its abilities do, in words.
  text: t.string(),
  // It deals damage, so the client draws it in red.
  harm: t.bool(),
  holo: t.bool(),
});

function faceOf(def: CardDef, holo: boolean) {
  return {
    name: def.name,
    cost: def.cost,
    kind: { tag: def.kind },
    attack: def.attack,
    hull: def.hull,
    shield: has(def, 'Shield'),
    charge: has(def, 'Charge'),
    text: textOf(def),
    harm: def.abilities.some(ability => ability.action === 'Damage'),
    holo,
  };
}

// One thing a move did to a ship, or to the mothership of `seat_index` when
// there is no `ship_id`:
// - Damage: `amount` damage was dealt, however much hull was left to take it.
// - Repair: `amount` hull was restored.
// - Boost: it got +amount attack and +amount hull.
// - Destroyed: the ship was destroyed.
// `source_ship_id` is the ship whose ability did it. It is empty for what a
// spell or an attack did itself, and for drawing from an empty deck.
const EffectKind = t.enum('EffectKind', [
  'Damage',
  'Repair',
  'Boost',
  'Destroyed',
]);
const Effect = t.object('Effect', {
  kind: EffectKind,
  seat_index: t.u8(),
  ship_id: t.u64().optional(),
  amount: t.u8(),
  source_ship_id: t.u64().optional(),
});
type Effect = Infer<typeof Effect>;

// What a move was: a card, and the ship it became if it was a ship card; an
// attack, on the enemy mothership when there is no `target_ship_id`; or the
// end of a turn, which also starts the next player's.
const MoveKind = t.enum('MoveKind', {
  Card: t.object('CardMove', {
    card_id: t.u64(),
    ...cardFace(),
    ship_id: t.u64().optional(),
  }),
  Attack: t.object('AttackMove', {
    ship_id: t.u64(),
    target_ship_id: t.u64().optional(),
  }),
  TurnEnd: t.unit(),
});

// Every move, with what it did in the order it happened, so both players can
// watch it. This is an event table: each row is sent to the clients that are
// subscribed, and the table never keeps it. The other tables hold the result.
const move = table(
  { name: 'move', public: true, event: true },
  {
    game_id: t.u64(),
    seat_index: t.u8(),
    kind: MoveKind,
    effects: t.array(Effect),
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

const spacetimedb = schema({
  player,
  game,
  seat,
  ship,
  card,
  move,
  gameTimer,
});
export default spacetimedb;

type Ctx = ReducerCtx<typeof spacetimedb.schemaType>;
type Game = Infer<typeof game.rowType>;
type Seat = Infer<typeof seat.rowType>;
type TimerKindTag = Infer<typeof TimerKind>['tag'];
type CardRow = Infer<typeof card.rowType>;
type ShipRow = Infer<typeof ship.rowType>;

// A card in your hand: its face, and what you pick when you cast it.
const handCardRow = t.row('HandCard', {
  id: t.u64(),
  game_id: t.u64(),
  ...cardFace(),
  aim: Aim,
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
          ...faceOf(def, row.holo),
          aim: { tag: aimOf(def) },
        };
      })
);

// What each player sees of their own games. Spacetime works out a view for
// each player who subscribes to it, and sends them only its rows.
export const my_player = spacetimedb.view(
  { name: 'my_player', public: true },
  t.array(player.rowType),
  ctx => ctx.from.player.where(row => row.identity.eq(ctx.sender))
);

// The games you have a seat in.
export const my_games = spacetimedb.view(
  { name: 'my_games', public: true },
  t.array(game.rowType),
  ctx =>
    ctx.from.seat
      .where(row => row.identity.eq(ctx.sender))
      .rightSemijoin(ctx.from.game, (mine, row) => mine.game_id.eq(row.id))
);

// Every seat in those games, yours and your opponent's. A query cannot join
// a table to itself, so this view looks the seats up by game instead.
export const my_seats = spacetimedb.view(
  { name: 'my_seats', public: true },
  t.array(seat.rowType),
  ctx =>
    [...ctx.db.seat.identity.filter(ctx.sender)].flatMap(mine => [
      ...ctx.db.seat.game_id.filter(mine.game_id),
    ])
);

// Every ship in those games.
export const my_ships = spacetimedb.view(
  { name: 'my_ships', public: true },
  t.array(ship.rowType),
  ctx =>
    ctx.from.seat
      .where(row => row.identity.eq(ctx.sender))
      .rightSemijoin(ctx.from.ship, (mine, row) => mine.game_id.eq(row.game_id))
);

// The game's fixed numbers, for the client to draw the board by. A view is
// worked out from this code, so a new number here reaches every client on
// the next publish, with no copy to keep in step.
const rulesRow = t.row('RuleSet', {
  mothership_hull: t.u8(),
  max_energy: t.u8(),
  slots: t.u8(),
  turn_seconds: t.u16(),
});

export const rules = spacetimedb.anonymousView(
  { name: 'rules', public: true },
  t.option(rulesRow),
  () => ({
    mothership_hull: MOTHERSHIP_HULL,
    max_energy: MAX_ENERGY,
    slots: MAX_SHIPS_IN_PLAY,
    turn_seconds: TURN_SECONDS,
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
// deck. Drawing from an empty deck damages your mothership instead, a little
// more each time, so every game ends. A full hand skips the draw but not the
// damage.
function drawCard(ctx: Ctx, seatRow: Seat, effects: Effect[]) {
  const deck = [...ctx.db.card.game_id.filter(seatRow.game_id)].filter(
    row => row.seat_index === seatRow.seat_index && !row.in_hand
  );
  if (deck.length === 0) {
    const fatigue = seatRow.fatigue + 1;
    ctx.db.seat.id.update({ ...seatRow, fatigue });
    damageMothership(
      ctx,
      seatRow.game_id,
      seatRow.seat_index,
      fatigue,
      undefined,
      effects
    );
    return;
  }
  if (seatRow.hand_count >= MAX_HAND) return;
  const drawn = deck[ctx.random.integerInRange(0, deck.length - 1)]!;
  ctx.db.card.id.update({ ...drawn, in_hand: true });
  ctx.db.seat.id.update({
    ...seatRow,
    hand_count: seatRow.hand_count + 1,
    deck_count: seatRow.deck_count - 1,
  });
}

// Abilities can change anything, so after anything that may set one off,
// rows are read again rather than reused.
const seatOf = (ctx: Ctx, gameId: bigint, seatIndex: number) =>
  seatsOf(ctx, gameId)[seatIndex]!;
const finished = (ctx: Ctx, gameId: bigint) =>
  ctx.db.game.id.find(gameId)?.phase.tag !== 'Playing';

function startGame(ctx: Ctx, gameRow: Game) {
  for (let i = 0; i < STARTING_HAND; i++) {
    for (const seatRow of seatsOf(ctx, gameRow.id)) drawCard(ctx, seatRow, []);
  }
  startTurn(ctx, gameRow.id, ctx.random.integerInRange(0, 1), 1, []);
}

// Runs the abilities of every ship a player has in play that go off on
// `when`, until the game ends.
function fleetAbilities(
  ctx: Ctx,
  gameId: bigint,
  seatIndex: number,
  when: Trigger,
  effects: Effect[]
) {
  for (const { id } of shipsOf(ctx, gameId, seatIndex)) {
    const row = ctx.db.ship.id.find(id);
    if (!row || finished(ctx, gameId)) continue;
    const def = CARDS[row.card_index]!;
    runAbilities(ctx, gameId, seatIndex, def, when, effects, row.id);
  }
}

function startTurn(
  ctx: Ctx,
  gameId: bigint,
  seatIndex: number,
  turn: number,
  effects: Effect[]
) {
  const active = seatOf(ctx, gameId, seatIndex);
  const maxEnergy = Math.min(active.max_energy + 1, MAX_ENERGY);
  drawCard(
    ctx,
    ctx.db.seat.id.update({
      ...active,
      max_energy: maxEnergy,
      energy: maxEnergy,
    }),
    effects
  );
  // Drawing from an empty deck can end the game.
  const gameRow = ctx.db.game.id.find(gameId)!;
  if (gameRow.phase.tag === 'Finished') return;
  for (const row of shipsOf(ctx, gameId, seatIndex)) {
    ctx.db.ship.id.update({ ...row, ready: true });
  }
  ctx.db.game.id.update({
    ...gameRow,
    phase: { tag: 'Playing' },
    active_seat: seatIndex,
    turn,
    deadline: secondsFromNow(ctx, TURN_SECONDS),
  });
  fleetAbilities(ctx, gameId, seatIndex, 'TurnStart', effects);
  if (finished(ctx, gameId)) return;
  schedule(ctx, gameId, turn, 'TurnTimeout', TURN_SECONDS);
  if (active.is_bot) {
    schedule(ctx, gameId, turn, 'BotTurn', BOT_THINK_SECONDS);
  }
}

function endTurn(ctx: Ctx, gameId: bigint) {
  const { active_seat, turn } = ctx.db.game.id.find(gameId)!;
  const effects: Effect[] = [];
  fleetAbilities(ctx, gameId, active_seat, 'TurnEnd', effects);
  if (!finished(ctx, gameId)) {
    startTurn(ctx, gameId, 1 - active_seat, turn + 1, effects);
  }
  ctx.db.move.insert({
    game_id: gameId,
    seat_index: active_seat,
    kind: { tag: 'TurnEnd' },
    effects,
  });
}

// Ends the game. If one move destroys both motherships, the first to reach
// 0 hull loses: the game is over by the time the second one does.
function finishGame(ctx: Ctx, gameId: bigint, winnerSeat: number) {
  const gameRow = ctx.db.game.id.find(gameId);
  if (!gameRow || gameRow.phase.tag === 'Finished') return;
  ctx.db.game.id.update({
    ...gameRow,
    phase: { tag: 'Finished' },
    winner_seat: winnerSeat,
    deadline: secondsFromNow(ctx, CLEANUP_SECONDS),
  });
  schedule(ctx, gameId, gameRow.turn, 'Cleanup', CLEANUP_SECONDS);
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

// Records a card that was played, and the ship it became if it was a ship.
function recordCard(
  ctx: Ctx,
  me: Seat,
  row: CardRow,
  def: CardDef,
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

// Takes a card out of the hand and pays for it.
function spend(ctx: Ctx, me: Seat, row: CardRow, def: CardDef) {
  ctx.db.card.id.delete(row.id);
  ctx.db.seat.id.update({
    ...me,
    energy: me.energy - def.cost,
    hand_count: me.hand_count - 1,
  });
}

function playCard(ctx: Ctx, me: Seat, cardId: bigint, slot: number) {
  const { row, def } = cardInHand(ctx, me, cardId);
  if (def.kind !== 'Ship') throw new SenderError('Cast spells with cast_spell');
  if (slot >= MAX_SHIPS_IN_PLAY) throw new SenderError('There is no such slot');
  const fleet = shipsOf(ctx, me.game_id, me.seat_index);
  if (fleet.length >= MAX_SHIPS_IN_PLAY) {
    throw new SenderError(`You can have at most ${MAX_SHIPS_IN_PLAY} ships`);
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
    card_index: row.card_index,
    name: def.name,
    attack: def.attack,
    hull: def.hull,
    max_hull: def.hull,
    shield: has(def, 'Shield'),
    text: textOf(def),
    holo: row.holo,
    ready: has(def, 'Charge'),
  });
  const effects: Effect[] = [];
  runAbilities(
    ctx,
    me.game_id,
    me.seat_index,
    def,
    'Play',
    effects,
    arrived.id
  );
  recordCard(ctx, me, row, def, arrived.id, effects);
}

// Runs the abilities of `def` that go off on `when`, for the player in seat
// `seatIndex`, and adds what they do to `effects`. `self` is the ship that
// has them, if it is a ship, and `chosen` the ship the player picked for a
// spell, or undefined for a mothership.
function runAbilities(
  ctx: Ctx,
  gameId: bigint,
  seatIndex: number,
  def: CardDef,
  when: Trigger,
  effects: Effect[],
  self?: bigint,
  chosen?: bigint
) {
  for (const ability of def.abilities) {
    if (ability.trigger !== when || finished(ctx, gameId)) continue;
    act(ctx, gameId, seatIndex, ability, self, chosen, effects);
  }
}

// The ships and motherships an ability acts on: ships by id, motherships by
// seat.
function targetsOf(
  ctx: Ctx,
  gameId: bigint,
  seatIndex: number,
  target: Target,
  harmful: boolean,
  self: bigint | undefined,
  chosen: bigint | undefined
): { ships: bigint[]; motherships: number[] } {
  const enemy = 1 - seatIndex;
  const ids = (side: number) => shipsOf(ctx, gameId, side).map(row => row.id);
  switch (target) {
    case 'Chosen':
      return chosen !== undefined
        ? { ships: [chosen], motherships: [] }
        : { ships: [], motherships: [harmful ? enemy : seatIndex] };
    case 'EnemyShips':
      return { ships: ids(enemy), motherships: [] };
    case 'FriendlyShips':
      return { ships: ids(seatIndex), motherships: [] };
    case 'RandomEnemy': {
      const ships = ids(enemy);
      return ships.length > 0
        ? {
            ships: [ships[ctx.random.integerInRange(0, ships.length - 1)]!],
            motherships: [],
          }
        : { ships: [], motherships: [enemy] };
    }
    case 'EnemyMothership':
      return { ships: [], motherships: [enemy] };
    case 'MyMothership':
      return { ships: [], motherships: [seatIndex] };
    case 'Self':
      return { ships: self !== undefined ? [self] : [], motherships: [] };
  }
}

// Does what one ability does, and adds it to `effects`.
function act(
  ctx: Ctx,
  gameId: bigint,
  seatIndex: number,
  ability: Ability,
  self: bigint | undefined,
  chosen: bigint | undefined,
  effects: Effect[]
) {
  const { amount } = ability;
  if (ability.action === 'Draw') {
    for (let i = 0; i < amount && !finished(ctx, gameId); i++) {
      drawCard(ctx, seatOf(ctx, gameId, seatIndex), effects);
    }
    return;
  }
  const harmful = ability.action === 'Damage';
  const targets = targetsOf(
    ctx,
    gameId,
    seatIndex,
    ability.target,
    harmful,
    self,
    chosen
  );
  for (const id of targets.ships) {
    // An earlier hit, or what it set off, may have destroyed the ship.
    const target = ctx.db.ship.id.find(id);
    if (!target) continue;
    switch (ability.action) {
      case 'Damage':
        damageShip(ctx, target, amount, self, effects);
        break;
      case 'Repair': {
        const hull = Math.min(target.max_hull, target.hull + amount);
        ctx.db.ship.id.update({ ...target, hull });
        effects.push({
          kind: { tag: 'Repair' },
          seat_index: target.seat_index,
          ship_id: id,
          amount: hull - target.hull,
          source_ship_id: self,
        });
        break;
      }
      case 'Boost':
        ctx.db.ship.id.update({
          ...target,
          attack: target.attack + amount,
          hull: target.hull + amount,
          max_hull: target.max_hull + amount,
        });
        effects.push({
          kind: { tag: 'Boost' },
          seat_index: target.seat_index,
          ship_id: id,
          amount,
          source_ship_id: self,
        });
        break;
    }
  }
  for (const side of targets.motherships) {
    if (harmful) {
      damageMothership(ctx, gameId, side, amount, self, effects);
    } else {
      const seatRow = seatOf(ctx, gameId, side);
      const hull = Math.min(MOTHERSHIP_HULL, seatRow.hull + amount);
      ctx.db.seat.id.update({ ...seatRow, hull });
      effects.push({
        kind: { tag: 'Repair' },
        seat_index: side,
        ship_id: undefined,
        amount: hull - seatRow.hull,
        source_ship_id: self,
      });
    }
  }
}

// A ship at 0 hull is destroyed, and its Destroyed abilities go off.
// `source` is the ship whose ability does the damage, if one does.
function damageShip(
  ctx: Ctx,
  target: ShipRow,
  amount: number,
  source: bigint | undefined,
  effects: Effect[]
) {
  const { id, game_id, seat_index, card_index } = target;
  const effect = {
    seat_index,
    ship_id: id,
    source_ship_id: source,
  };
  effects.push({ ...effect, kind: { tag: 'Damage' }, amount });
  const hull = Math.max(0, target.hull - amount);
  if (hull > 0) {
    ctx.db.ship.id.update({ ...target, hull });
    return;
  }
  ctx.db.ship.id.delete(id);
  effects.push({ ...effect, kind: { tag: 'Destroyed' }, amount: 0 });
  const def = CARDS[card_index]!;
  runAbilities(ctx, game_id, seat_index, def, 'Destroyed', effects, id);
}

// A mothership at 0 hull loses the game.
function damageMothership(
  ctx: Ctx,
  gameId: bigint,
  seatIndex: number,
  amount: number,
  source: bigint | undefined,
  effects: Effect[]
) {
  const seatRow = seatOf(ctx, gameId, seatIndex);
  const hull = Math.max(0, seatRow.hull - amount);
  ctx.db.seat.id.update({ ...seatRow, hull });
  effects.push({
    kind: { tag: 'Damage' },
    seat_index: seatIndex,
    ship_id: undefined,
    amount,
    source_ship_id: source,
  });
  if (hull === 0) finishGame(ctx, gameId, 1 - seatIndex);
}

// Casts a spell from the player's hand. `targetShipId` is the ship the
// player picked for the spell's Chosen ability; leave it out to pick the
// mothership on that side instead, or for a spell that takes no aim.
function castSpell(
  ctx: Ctx,
  me: Seat,
  cardId: bigint,
  targetShipId: bigint | undefined
) {
  const { row, def } = cardInHand(ctx, me, cardId);
  if (def.kind === 'Ship') throw new SenderError('Play ships with play_card');
  const aim = aimOf(def);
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
    ctx,
    me.game_id,
    me.seat_index,
    def,
    'Play',
    effects,
    undefined,
    targetShipId
  );
  recordCard(ctx, me, row, def, undefined, effects);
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
  const target =
    targetShipId === undefined ? undefined : ctx.db.ship.id.find(targetShipId);
  if (targetShipId !== undefined) {
    if (
      !target ||
      target.game_id !== gameRow.id ||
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
    damageMothership(ctx, gameRow.id, enemySeat, dealt, undefined, effects);
  } else {
    // Ships trade damage. What the first blow sets off may already have
    // destroyed the attacker.
    damageShip(ctx, target, dealt, undefined, effects);
    const after = ctx.db.ship.id.find(attacker.id);
    if (after) damageShip(ctx, after, target.attack, undefined, effects);
  }
  ctx.db.move.insert({
    game_id: gameRow.id,
    seat_index: me.seat_index,
    kind: {
      tag: 'Attack',
      value: { ship_id: attacker.id, target_ship_id: target?.id },
    },
    effects,
  });
}

// Where the computer would aim a spell now, or null to keep it for later.
// A target of undefined is a mothership, or no target for a spell that
// takes none. It destroys the strongest enemy ship a damage spell can, or
// else hits the mothership; repairs its mothership once that has lost
// enough hull, or else a ship that has; and keeps a spell that hits every
// enemy ship until there are two.
function botAim(
  ctx: Ctx,
  gameId: bigint,
  me: Seat,
  def: CardDef
): { target: bigint | undefined } | null {
  const enemyShips = shipsOf(ctx, gameId, 1 - me.seat_index);
  const myShips = shipsOf(ctx, gameId, me.seat_index);
  const amount =
    def.abilities.find(
      ability => ability.action !== 'Draw' && ability.target === 'Chosen'
    )?.amount ?? 0;
  switch (aimOf(def)) {
    case 'None': {
      const sweep = def.abilities.some(
        ability => ability.action !== 'Draw' && ability.target === 'EnemyShips'
      );
      return sweep && enemyShips.length < 2 ? null : { target: undefined };
    }
    case 'Enemy': {
      const kill = enemyShips
        .filter(row => row.hull <= amount)
        .sort((a, b) => b.attack - a.attack)[0];
      return { target: kill?.id };
    }
    case 'Friendly': {
      if (me.hull <= MOTHERSHIP_HULL - amount) return { target: undefined };
      const hurt = myShips.find(row => row.max_hull - row.hull >= amount);
      return hurt ? { target: hurt.id } : null;
    }
  }
}

// Where the computer puts a new ship: the free slot nearest the middle.
function botSlot(ctx: Ctx, gameId: bigint, seatIndex: number) {
  const taken = shipsOf(ctx, gameId, seatIndex).map(ship => ship.slot);
  const middle = (MAX_SHIPS_IN_PLAY - 1) / 2;
  return Array.from({ length: MAX_SHIPS_IN_PLAY }, (_, slot) => slot)
    .filter(slot => !taken.includes(slot))
    .sort((a, b) => Math.abs(a - middle) - Math.abs(b - middle))[0]!;
}

// The computer opponent makes one move at a time, a little apart, so the
// other player can watch each one. It plays the most expensive card it has a
// use for, then attacks with each ready ship, at a Shield ship while there is
// one, then ends its turn.
function playBotMove(ctx: Ctx, gameRow: Game) {
  const seatIndex = gameRow.active_seat;
  // Like a player's move, each of the computer's moves resets its missed
  // turns, so a long turn cut short by the timer never forfeits the game.
  const me = ctx.db.seat.id.update({
    ...seatOf(ctx, gameRow.id, seatIndex),
    missed_turns: 0,
  });
  const nextMove = () =>
    schedule(ctx, gameRow.id, gameRow.turn, 'BotTurn', BOT_MOVE_SECONDS);

  const hand = [...ctx.db.card.game_id.filter(gameRow.id)]
    .filter(row => row.seat_index === seatIndex && row.in_hand)
    .sort((a, b) => CARDS[b.card_index]!.cost - CARDS[a.card_index]!.cost);
  for (const row of hand) {
    const def = CARDS[row.card_index]!;
    if (def.cost > me.energy) continue;
    if (def.kind === 'Ship') {
      if (shipsOf(ctx, gameRow.id, seatIndex).length >= MAX_SHIPS_IN_PLAY) {
        continue;
      }
      playCard(ctx, me, row.id, botSlot(ctx, gameRow.id, seatIndex));
    } else {
      const aim = botAim(ctx, gameRow.id, me, def);
      if (!aim) continue;
      castSpell(ctx, me, row.id, aim.target);
    }
    nextMove();
    return;
  }

  const attacker = shipsOf(ctx, gameRow.id, seatIndex).find(row => row.ready);
  if (attacker) {
    const shield = shipsOf(ctx, gameRow.id, 1 - seatIndex).find(
      row => row.shield
    );
    resolveAttack(ctx, gameRow, me, attacker.id, shield?.id);
    nextMove();
    return;
  }
  endTurn(ctx, gameRow.id);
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

// `slot` is where the ship goes in your row, from 0 on the left.
export const play_card = spacetimedb.reducer(
  { card_id: t.u64(), slot: t.u8() },
  (ctx, { card_id, slot }) => {
    const { me } = startMove(ctx);
    playCard(ctx, me, card_id, slot);
  }
);

// Leave out `target_ship_id` to aim the spell at a mothership: the enemy's
// for Missile Strike, yours for Repair Drones. A spell whose card has no
// Chosen target, such as Flak Burst, takes none.
export const cast_spell = spacetimedb.reducer(
  { card_id: t.u64(), target_ship_id: t.u64().optional() },
  (ctx, { card_id, target_ship_id }) => {
    const { me } = startMove(ctx);
    castSpell(ctx, me, card_id, target_ship_id);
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
  endTurn(ctx, gameRow.id);
});

export const concede = spacetimedb.reducer(ctx => {
  for (const seatRow of ctx.db.seat.identity.filter(ctx.sender)) {
    const gameRow = ctx.db.game.id.find(seatRow.game_id);
    if (gameRow?.phase.tag === 'Playing') {
      finishGame(ctx, gameRow.id, 1 - seatRow.seat_index);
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
        playBotMove(ctx, gameRow);
        return;
      case 'TurnTimeout': {
        if (gameRow.phase.tag !== 'Playing' || gameRow.turn !== arg.turn)
          return;
        const active = seatsOf(ctx, gameRow.id)[gameRow.active_seat]!;
        const missed = active.missed_turns + 1;
        ctx.db.seat.id.update({ ...active, missed_turns: missed });
        if (missed >= MAX_MISSED_TURNS) {
          finishGame(ctx, gameRow.id, 1 - active.seat_index);
        } else {
          endTurn(ctx, gameRow.id);
        }
        return;
      }
      case 'Cleanup':
        if (gameRow.phase.tag === 'Finished') deleteGame(ctx, gameRow.id);
        return;
    }
  }
);
