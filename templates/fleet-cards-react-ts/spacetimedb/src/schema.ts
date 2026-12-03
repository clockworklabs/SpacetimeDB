import type { Infer } from 'spacetimedb';
import { schema, t, table, type ReducerCtx } from 'spacetimedb/server';

export const CardType = t.enum('CardType', ['Ship', 'Spell']);
export const Aim = t.enum('Aim', ['None', 'Enemy', 'Friendly']);
const GamePhase = t.enum('GamePhase', ['Waiting', 'Playing', 'Finished']);
const TimerKind = t.enum('TimerKind', [
  'BotJoin',
  'BotTurn',
  'TurnTimeout',
  'Cleanup',
]);
// Trigger, action and target are codes from `codes.ts`.
const Ability = t.object('Ability', {
  trigger: t.u8(),
  action: t.u8(),
  target: t.u8().optional(),
  amount: t.u8(),
});
const DeckCard = t.object('DeckCard', {
  card_id: t.u16(),
  copies: t.u8(),
});

const admin = table({ name: 'admin' }, { identity: t.identity().primaryKey() });

const stagedData = table(
  { name: 'staged_data' },
  {
    id: t.u64().primaryKey().autoInc(),
    kind: t.string().index('btree'),
    key: t.string(),
    json: t.string(),
  }
);

const rules = table(
  { name: 'rules', public: true },
  {
    id: t.u8().primaryKey(),
    deck: t.u16(),
    mothership_hull: t.u8(),
    max_energy: t.u8(),
    starting_hand: t.u8(),
    max_hand: t.u8(),
    slots: t.u8(),
    holo_one_in: t.u8(),
    max_missed_turns: t.u8(),
    turn_seconds: t.u16(),
    cleanup_seconds: t.u16(),
    bot_join_seconds: t.f32(),
    bot_think_seconds: t.f32(),
    bot_move_seconds: t.f32(),
  }
);

const cardDefinition = table(
  { name: 'card_definition' },
  {
    id: t.u16().primaryKey(),
    name: t.string(),
    type: CardType,
    cost: t.u8(),
    attack: t.u8(),
    hull: t.u8(),
    shield: t.bool(),
    charge: t.bool(),
    abilities: t.array(Ability),
    text: t.string(),
    harm: t.bool(),
    aim: Aim,
  }
);

const deckDefinition = table(
  { name: 'deck_definition' },
  {
    id: t.u16().primaryKey(),
    cards: t.array(DeckCard),
  }
);

const player = table(
  { name: 'player' },
  {
    identity: t.identity().primaryKey(),
    name: t.string(),
  }
);

const game = table(
  { name: 'game' },
  {
    id: t.u64().primaryKey().autoInc(),
    phase: GamePhase.index('btree'),
    active_seat: t.u8(),
    turn: t.u32(),
    deadline: t.timestamp(),
    winner_seat: t.u8().optional(),
  }
);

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

const ship = table(
  { name: 'ship' },
  {
    id: t.u64().primaryKey().autoInc(),
    game_id: t.u64().index('btree'),
    seat_index: t.u8(),
    slot: t.u8(),
    definition_id: t.u16(),
    name: t.string(),
    attack: t.u8(),
    hull: t.u8(),
    max_hull: t.u8(),
    shield: t.bool(),
    text: t.string(),
    holo: t.bool(),
    ready: t.bool(),
  }
);

const card = table(
  { name: 'card' },
  {
    id: t.u64().primaryKey().autoInc(),
    game_id: t.u64().index('btree'),
    owner: t.identity().index('btree'),
    seat_index: t.u8(),
    definition_id: t.u16(),
    holo: t.bool(),
    in_hand: t.bool(),
  }
);

export const cardFace = () => ({
  definition_id: t.u16(),
  name: t.string(),
  cost: t.u8(),
  type: CardType,
  attack: t.u8(),
  hull: t.u8(),
  shield: t.bool(),
  charge: t.bool(),
  text: t.string(),
  harm: t.bool(),
  holo: t.bool(),
});

const EffectKind = t.enum('EffectKind', [
  'Damage',
  'Repair',
  'Boost',
  'Destroyed',
]);
const Effect = t.object('Effect', {
  kind: EffectKind,
  seat_index: t.u8(),
  // None: the mothership was hit.
  ship_id: t.u64().optional(),
  amount: t.u8(),
  source_ship_id: t.u64().optional(),
});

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

const move = table(
  { name: 'move', public: true, event: true },
  {
    game_id: t.u64(),
    seat_index: t.u8(),
    kind: MoveKind,
    effects: t.array(Effect),
  }
);

export const gameTimer = table(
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
  admin,
  stagedData,
  rules,
  cardDefinition,
  deckDefinition,
  player,
  game,
  seat,
  ship,
  card,
  move,
  gameTimer,
});
export default spacetimedb;

export { player, game, seat, ship };
export type Ctx = ReducerCtx<typeof spacetimedb.schemaType>;
export type Rules = Infer<typeof rules.rowType>;
export type CardDefinition = Infer<typeof cardDefinition.rowType>;
export type Ability = Infer<typeof Ability>;
export type DeckCard = Infer<typeof DeckCard>;
export type Game = Infer<typeof game.rowType>;
export type Seat = Infer<typeof seat.rowType>;
export type ShipRow = Infer<typeof ship.rowType>;
export type CardRow = Infer<typeof card.rowType>;
export type Effect = Infer<typeof Effect>;
export type TimerKindTag = Infer<typeof TimerKind>['tag'];
