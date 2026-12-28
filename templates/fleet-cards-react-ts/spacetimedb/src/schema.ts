import type { Infer } from 'spacetimedb';
import {
  schema,
  t,
  table,
  type InferSchema,
  type ReducerCtx,
} from 'spacetimedb/server';

const CardType = t.enum('CardType', ['Ship', 'Spell']);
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
  definitionId: t.u16(),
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
    mothershipHull: t.u8(),
    maxEnergy: t.u8(),
    startingHand: t.u8(),
    maxHand: t.u8(),
    slots: t.u8(),
    holoOneIn: t.u8(),
    maxMissedTurns: t.u8(),
    turnSeconds: t.u16(),
    cleanupSeconds: t.u16(),
    botJoinSeconds: t.f32(),
    botThinkSeconds: t.f32(),
    botMoveSeconds: t.f32(),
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

const clientConnection = table(
  { name: 'client_connection' },
  {
    connectionId: t.connectionId().primaryKey(),
    connectedAt: t.timestamp(),
    waitingGameId: t.u64().optional(),
    waitingSince: t.timestamp().optional(),
  }
);

const game = table(
  { name: 'game' },
  {
    id: t.u64().primaryKey().autoInc(),
    phase: GamePhase.index('btree'),
    activeSeat: t.u8(),
    turn: t.u32(),
    deadline: t.timestamp(),
    winnerSeat: t.u8().optional(),
  }
);

const seat = table(
  { name: 'seat' },
  {
    id: t.u64().primaryKey().autoInc(),
    gameId: t.u64().index('btree'),
    seatIndex: t.u8(),
    identity: t.identity().index('btree'),
    name: t.string(),
    isBot: t.bool(),
    hull: t.u8(),
    energy: t.u8(),
    maxEnergy: t.u8(),
    handCount: t.u8(),
    deckCount: t.u8(),
    fatigue: t.u8(),
    missedTurns: t.u8(),
  }
);

const ship = table(
  { name: 'ship' },
  {
    id: t.u64().primaryKey().autoInc(),
    gameId: t.u64().index('btree'),
    seatIndex: t.u8(),
    slot: t.u8(),
    definitionId: t.u16().index('hash'),
    name: t.string(),
    attack: t.u8(),
    hull: t.u8(),
    maxHull: t.u8(),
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
    gameId: t.u64().index('btree'),
    identity: t.identity().index('btree'),
    seatIndex: t.u8(),
    definitionId: t.u16().index('hash'),
    holo: t.bool(),
    inHand: t.bool(),
  }
);

export const cardFace = () => ({
  definitionId: t.u16(),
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
  seatIndex: t.u8(),
  // None: the mothership.
  shipId: t.u64().optional(),
  amount: t.u8(),
  sourceShipId: t.u64().optional(),
});

const MoveKind = t.enum('MoveKind', {
  Card: t.object('CardMove', {
    cardId: t.u64(),
    ...cardFace(),
    shipId: t.u64().optional(),
  }),
  Attack: t.object('AttackMove', {
    shipId: t.u64(),
    targetShipId: t.u64().optional(),
  }),
  TurnEnd: t.unit(),
});

const move = table(
  { name: 'move', public: true, event: true },
  {
    gameId: t.u64(),
    seatIndex: t.u8(),
    kind: MoveKind,
    effects: t.array(Effect),
  }
);

export const gameTimer = table(
  { name: 'game_timer' },
  {
    scheduledId: t.u64().primaryKey().autoInc(),
    scheduledAt: t.scheduleAt(),
    gameId: t.u64(),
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
  clientConnection,
  game,
  seat,
  ship,
  card,
  move,
  gameTimer,
});
export default spacetimedb;

export { player, game, seat, ship };
export type Ctx = ReducerCtx<InferSchema<typeof spacetimedb>>;
export type Rules = Infer<typeof rules.rowType>;
export type CardDefinition = Infer<typeof cardDefinition.rowType>;
export type Ability = Infer<typeof Ability>;
export type Game = Infer<typeof game.rowType>;
export type Seat = Infer<typeof seat.rowType>;
export type ShipRow = Infer<typeof ship.rowType>;
export type CardRow = Infer<typeof card.rowType>;
export type Effect = Infer<typeof Effect>;
export type CardTypeTag = Infer<typeof CardType>['tag'];
export type AimTag = Infer<typeof Aim>['tag'];
export type TimerKindTag = Infer<typeof TimerKind>['tag'];
