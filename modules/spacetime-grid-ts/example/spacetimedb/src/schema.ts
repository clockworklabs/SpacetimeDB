import {
  schema,
  t,
  table,
  type InferSchema,
  type ReducerCtx,
} from 'spacetimedb/server';
import * as auth from '@spacetimedb/auth/submodule';
import * as gridSubmodule from '@spacetimedb/grid/submodule';
import { type SendMailFn, type MailParams } from '@spacetimedb/auth/submodule';

export const consoleSendMail: SendMailFn = (_ctx, params: MailParams) => {
  console.log(
    `[mail] to=${params.to} subject=${params.subject}\n${params.text}`
  );
};

export const unitType = table(
  { name: 'unit_type', public: true },
  {
    typeId: t.string().primaryKey(),
    name: t.string(),
    movement: t.i32(),
    attackRange: t.i32(),
    attackDmg: t.i32(),
    hp: t.i32(),
    glyph: t.string(),
  }
);

export const matchStatus = t.enum('MatchStatus', [
  'Waiting',
  'Active',
  'Ended',
]);
export const MatchStatus = {
  Waiting: { tag: 'Waiting' as const },
  Active: { tag: 'Active' as const },
  Ended: { tag: 'Ended' as const },
};

export const match = table(
  { name: 'match', public: false },
  {
    matchId: t.u64().primaryKey().autoInc(),
    status: matchStatus.index(),
    currentSeatIdx: t.i32(),
    turnNumber: t.i32(),
    winnerUserId: t.option(t.string()),
    gridId: t.u64().index(),
    createdAt: t.timestamp(),
    updatedAt: t.timestamp(),
  }
);

// Allies share a team. In free-for-all each seat has its own.
export const matchParticipant = table(
  { name: 'match_participant', public: false },
  {
    id: t.u64().primaryKey().autoInc(),
    matchId: t.u64().index(),
    userId: t.string().index(),
    seatIdx: t.i32(),
    team: t.i32(),
    joinedAt: t.timestamp(),
  }
);

// actorId shares the auth_user.userId namespace.
export const npcActor = table(
  { name: 'npc_actor', public: true },
  {
    actorId: t.string().primaryKey(),
    name: t.string(),
    image: t.option(t.string()),
    createdAt: t.timestamp(),
  }
);

export const AI_BOT_USER_ID = 'ai-bot-001';
export const AI_BOT_NAME = 'Xeno Garrison';

export const playerUnit = table(
  { name: 'player_unit', public: false },
  {
    entityId: t.u64().primaryKey(), // FK into grid_entity.id
    matchId: t.u64().index(),
    ownerUserId: t.string().index(),
    typeId: t.string().index(),
    currentHp: t.i32(),
    hasMoved: t.bool(),
    hasAttacked: t.bool(),
    createdAt: t.timestamp(),
  }
);

export const aiTurnSchedule = table(
  { name: 'ai_turn_schedule' },
  {
    scheduledId: t.u64().primaryKey().autoInc(),
    scheduledAt: t.scheduleAt(),
    matchId: t.u64(),
  }
);

export const matchExpirySchedule = table(
  { name: 'match_expiry_schedule' },
  {
    scheduledId: t.u64().primaryKey().autoInc(),
    scheduledAt: t.scheduleAt(),
    matchId: t.u64(),
  }
);

// The target snapshot is taken before damage.
export const aiTurnEvent = t.object('AiTurnEvent', {
  entityId: t.u64(),
  movePath: t.option(
    t.array(t.object('AiPathStep', { x: t.i32(), y: t.i32() }))
  ),
  attack: t.option(
    t.object('AiAttackInfo', {
      targetId: t.u64(),
      damage: t.i32(),
      killed: t.bool(),
      targetX: t.i32(),
      targetY: t.i32(),
      targetOwner: t.string(),
      targetTypeId: t.string(),
      targetPreHp: t.i32(),
    })
  ),
});

// The latest AI turn per match.
export const aiTurnLog = table(
  { name: 'ai_turn_log', public: false },
  {
    matchId: t.u64().primaryKey(),
    events: t.array(aiTurnEvent),
  }
);

export const spacetimedb = schema({
  auth,
  grid: gridSubmodule,
  unitType,
  match,
  matchParticipant,
  npcActor,
  playerUnit,
  aiTurnSchedule,
  matchExpirySchedule,
  aiTurnLog,
});
export default spacetimedb;

export type Schema = InferSchema<typeof spacetimedb>;
export type WriteCtx = ReducerCtx<Schema>;
