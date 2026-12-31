import assert from 'node:assert/strict';
import { Timestamp } from 'spacetimedb';
import { Range } from 'spacetimedb/server';
import {
  chooseManeuver,
  duelSweep,
  joinDuelRoom,
  onConnect,
  onDisconnect,
} from '../example/spacetimedb/src/index.ts';
import { TicketStatus } from '../src/submodule/schema.ts';
import {
  cancelTicketForSubject,
  joinQueueForSubject,
  joinRankedQueueForSubject,
  joinRoomForSubject,
  leaveRoomForSubject,
  reportMatchResult,
  sweep,
} from '../src/submodule/operations.ts';

const SECOND = 1_000_000n;

function key(value) {
  if (value instanceof Timestamp) return value.microsSinceUnixEpoch;
  if (value && typeof value === 'object' && 'tag' in value) return value.tag;
  return value;
}

function inBound(value, bound, above) {
  if (bound.tag === 'unbounded') return true;
  const v = key(value);
  const b = key(bound.value);
  if (above) return bound.tag === 'included' ? v >= b : v > b;
  return bound.tag === 'included' ? v <= b : v < b;
}

function matches(row, columns, prefix) {
  const values = Array.isArray(prefix) ? prefix : [prefix];
  return values.every((value, i) =>
    value instanceof Range
      ? inBound(row[columns[i]], value.from, true) &&
        inBound(row[columns[i]], value.to, false)
      : key(row[columns[i]]) === key(value)
  );
}

function table(pk, indexes = {}, autoInc = false) {
  const rows = new Map();
  let next = 1n;
  const api = {
    rows,
    insert(row) {
      const out = autoInc && row[pk] === 0n ? { ...row, [pk]: next++ } : row;
      rows.set(out[pk], out);
      return out;
    },
    delete: row => rows.delete(row[pk]),
    count: () => BigInt(rows.size),
    iter: () => rows.values(),
    [pk]: {
      find: id => rows.get(id),
      update: row => (rows.set(row[pk], row), row),
      delete: id => rows.delete(id),
    },
  };
  for (const [name, columns] of Object.entries(indexes)) {
    api[name] = {
      delete(prefix) {
        for (const row of this.filter(prefix)) api.delete(row);
      },
      filter: prefix =>
        [...rows.values()]
          .filter(row => matches(row, columns, prefix))
          .sort((a, b) => {
            for (const c of columns) {
              const x = key(a[c]);
              const y = key(b[c]);
              if (x < y) return -1;
              if (x > y) return 1;
            }
            return 0;
          })
          .values(),
    };
  }
  return api;
}

let now = 0n;
let uuid = 0;
const config = {
  singleton: true,
  defaultTicketTtlSeconds: 600,
  maxMatchSize: 16,
  readyTimeoutSeconds: 120,
  activeTimeoutSeconds: 3600,
  retentionSeconds: 3600,
};
const db = {
  lobbyConfig: {
    singleton: {
      find: () => config,
      update: row => Object.assign(config, row),
    },
  },
  lobbyQueueTicket: table('ticketId', {
    bySubjectStatus: ['subject', 'status'],
    byQueue: [
      'status',
      'ranked',
      'pool',
      'ratingPool',
      'matchSize',
      'createdAt',
    ],
    byStatusExpiresAt: ['status', 'expiresAt'],
    byStatusUpdatedAt: ['status', 'updatedAt'],
  }),
  lobbyRoom: table(
    'roomId',
    { byStatusUpdatedAt: ['status', 'updatedAt'] },
    true
  ),
  lobbyRoomSeat: table(
    'seatId',
    {
      byRoom: ['roomId'],
      byRoomSubject: ['roomId', 'subject'],
      bySubject: ['subject'],
    },
    true
  ),
  lobbySubjectRating: table('ratingId'),
  lobbyMatchResult: table('resultId', { byReportedAt: ['reportedAt'] }, true),
};
const tx = {
  get timestamp() {
    return new Timestamp(now);
  },
  newUuidV7: () => `u${uuid++}`,
  db,
};
const at = seconds => (now = BigInt(seconds) * SECOND);
const room = id => db.lobbyRoom.roomId.find(id);
const ticket = id => db.lobbyQueueTicket.ticketId.find(id);
const rated = (pool, subject, ratingPool) =>
  joinRankedQueueForSubject(tx, { pool, subject, ratingPool });
const throwsCode = (fn, code) =>
  assert.throws(fn, error => error.message === code);

// Unranked queues need at least two players.
throwsCode(
  () => joinQueueForSubject(tx, { pool: 'solo', subject: 'x', matchSize: 1 }),
  'lobby.invalid_match_size'
);

const queued = rated('cancel', ' pilot ');
cancelTicketForSubject(tx, { ticketId: queued.ticketId, subject: ' pilot ' });
assert.equal(ticket(queued.ticketId).status.tag, 'Cancelled');

// A ranked match runs, and a player who left still receives the result.
at(1);
rated('duel', ' alice ');
const duel = rated('duel', 'bob');
assert.notEqual(duel.roomId, undefined);
joinRoomForSubject(tx, { roomId: duel.roomId, subject: ' alice ' });
assert.equal(room(duel.roomId).status.tag, 'Ready');
joinRoomForSubject(tx, { roomId: duel.roomId, subject: 'bob' });
assert.equal(room(duel.roomId).status.tag, 'Active');
leaveRoomForSubject(tx, { roomId: duel.roomId, subject: ' bob ' });
assert.equal(room(duel.roomId).status.tag, 'Active');
reportMatchResult(tx, { roomId: duel.roomId, winnerSubject: 'alice' });
assert.equal(room(duel.roomId).status.tag, 'Closed');
assert.ok(db.lobbySubjectRating.ratingId.find('4:duel3:bob').rating < 1000);
throwsCode(
  () => reportMatchResult(tx, { roomId: duel.roomId, winnerSubject: 'bob' }),
  'lobby.room_not_active'
);

// Unranked rooms close without a rating change.
joinQueueForSubject(tx, {
  pool: 'spaceship_duel',
  subject: 'carol',
  matchSize: 2,
});
const casual = joinQueueForSubject(tx, {
  pool: 'spaceship_duel',
  subject: 'dave',
  matchSize: 2,
});
joinRoomForSubject(tx, { roomId: casual.roomId, subject: 'carol' });
joinRoomForSubject(tx, { roomId: casual.roomId, subject: 'dave' });
throwsCode(
  () => reportMatchResult(tx, { roomId: casual.roomId }),
  'lobby.room_not_ranked'
);

const pilot = {
  ...tx,
  sender: { toHexString: () => 'carol' },
  as: { lobby: tx },
  db: { lobby: db, pilot: table('subject'), duel: table('roomId') },
};
for (const existing of [false, true]) {
  if (existing)
    pilot.db.duel.insert({ roomId: casual.roomId, status: { tag: 'Active' } });
  throwsCode(
    () => joinDuelRoom(pilot, { roomId: casual.roomId }),
    'duel.room_not_found'
  );
}

// A move before the sweep must settle an earlier departure first.
{
  const pool = 'spaceship_duel';
  rated(pool, 'carol', pool);
  const { roomId } = rated(pool, 'dave', pool);
  for (const subject of ['carol', 'dave'])
    joinRoomForSubject(tx, { roomId, subject });
  pilot.db.duel.insert({ roomId, status: { tag: 'Active' }, round: 0 });
  pilot.db.duelCombatant = table('combatantId');
  pilot.db.duelRoundLog = table('logId');
  leaveRoomForSubject(tx, { roomId, subject: 'dave' });
  chooseManeuver(pilot, { roomId, round: 1, slot: { tag: 'Primary' } });
  assert.equal(pilot.db.duel.roomId.find(roomId).winnerSubject, 'carol');
}

// Repeated and late moves change nothing.
{
  const pool = 'spaceship_duel';
  rated(pool, 'carol', pool);
  const { roomId } = rated(pool, 'dave', pool);
  for (const subject of ['carol', 'dave'])
    joinRoomForSubject(tx, { roomId, subject });
  pilot.db.duel.insert({ roomId, status: { tag: 'Active' }, round: 1 });
  const choice = {
    choiceId: `${roomId}:2:carol`,
    roomId,
    slot: { tag: 'Primary' },
  };
  pilot.db.duelManeuver = table('choiceId');
  pilot.db.duelManeuver.insert(choice);
  for (const round of [1, 2])
    chooseManeuver(pilot, { roomId, round, slot: { tag: 'Defensive' } });
  assert.deepEqual([...pilot.db.duelManeuver.iter()], [choice]);
}

// Expired tickets never match.
at(100);
const first = joinQueueForSubject(tx, {
  pool: 'arena',
  subject: 'erin',
  matchSize: 2,
  ttlSeconds: 5,
});
assert.equal(
  ticket(first.ticketId).expiresAt.microsSinceUnixEpoch,
  105n * SECOND
);
at(106);
const second = joinQueueForSubject(tx, {
  pool: 'arena',
  subject: 'frank',
  matchSize: 2,
});
assert.equal(second.roomId, undefined);

// A newcomer that completes an older pair gets its own ticket back, unmatched.
at(200);
rated('ladder', 'p1000');
db.lobbySubjectRating.insert({ ratingId: '6:ladder5:p1150', rating: 1150 });
db.lobbySubjectRating.insert({ ratingId: '6:ladder5:p2000', rating: 2000 });
assert.equal(rated('ladder', 'p1150').roomId, undefined);
at(220);
const late = rated('ladder', 'p2000');
assert.equal(late.roomId, undefined);
assert.equal(ticket(late.ticketId).status.tag, 'Queued');
const paired = [...db.lobbyQueueTicket.rows.values()].filter(
  t => t.pool === 'ladder' && t.status.tag === 'Matched'
);
assert.deepEqual(paired.map(t => t.subject).sort(), ['p1000', 'p1150']);

// The sweep matches players whose bands widened while nobody joined.
at(300);
for (let i = 0; i < 500; i++) {
  joinQueueForSubject(tx, {
    subject: `user${i}`,
    pool: `casual${i}`,
    matchSize: 2,
    ttlSeconds: 300,
  });
}
db.lobbySubjectRating.insert({ ratingId: '5:elo3005:p1300', rating: 1300 });
rated('elo300', 'p1000');
rated('elo300', 'p1300');
at(340);
sweep(tx);
assert.equal(
  [...db.lobbyQueueTicket.rows.values()].filter(
    t => t.pool === 'elo300' && t.status.tag === TicketStatus.Matched.tag
  ).length,
  2
);

// Busy ranked pools cannot keep later pools out of the next sweep.
for (let i = 0; i < 500; i++) rated('duels', `player${i}`, `a${i}`);
db.lobbySubjectRating.insert({ ratingId: '4:last3:far', rating: 1150 });
const waiting = rated('duels', 'near', 'last');
rated('duels', 'far', 'last');
at(355);
sweep(tx);
at(370);
sweep(tx);
assert.equal(ticket(waiting.ticketId).status.tag, 'Matched');

// A join after the ready timeout fails, even before the sweep abandons the room.
at(400);
rated('late', 'gina');
const lateRoom = rated('late', 'hank').roomId;
at(400 + config.readyTimeoutSeconds);
throwsCode(
  () => joinRoomForSubject(tx, { roomId: lateRoom, subject: 'gina' }),
  'lobby.room_closed'
);

// The sweep abandons rooms past the ready and active timeouts.
sweep(tx);
assert.equal(room(lateRoom).status.tag, 'Abandoned');
at(1000 + config.activeTimeoutSeconds);
sweep(tx);
assert.equal(room(casual.roomId).status.tag, 'Abandoned');

// Unrelated rating pools must not use up the candidate limit.
const seed = ticket(rated('league', 'seed', 'first').ticketId);
for (let i = 1; i < 5000; i++) {
  db.lobbyQueueTicket.insert({
    ...seed,
    ticketId: `seed${i}`,
    subject: `s${i}`,
    ratingPool: `r${i}`,
  });
}
const target = rated('league', 'one', 'target');
assert.equal(target.roomId, undefined);
const match = rated('league', 'two', 'target');
assert.equal(room(match.roomId)?.capacity, 2);
assert.equal(ticket(target.ticketId).roomId, match.roomId);

// A reconnect cancels the old deadline. A second disconnect starts a new one.
{
  const forfeitCheck = table('scheduledId', { subject: ['subject'] }, true);
  const ctx = {
    ...tx,
    sender: { toHexString: () => 'pilot' },
    connectionId: 1n,
    db: {
      forfeitCheck,
      pilotConnection: table('connectionId', { bySubject: ['subject'] }),
    },
  };
  onConnect(ctx);
  onDisconnect(ctx);
  assert.equal(forfeitCheck.count(), 1n);
  ctx.timestamp = new Timestamp(now + 20n * SECOND);
  ctx.connectionId = 2n;
  onConnect(ctx);
  assert.equal(forfeitCheck.count(), 0n);
  ctx.timestamp = new Timestamp(now + 25n * SECOND);
  onDisconnect(ctx);
  const [check] = forfeitCheck.iter();
  assert.equal(
    check.scheduledAt.value.microsSinceUnixEpoch,
    now + 55n * SECOND
  );
}

// Check room 201 on the second tick, then revisit room 1 as new rooms arrive.
{
  const duel = table('roomId', {
    byStatusRoom: ['status', 'roomId'],
    byStatusUpdatedAt: ['status', 'updatedAt'],
  });
  const lobbyRoom = table('roomId');
  let arg = { afterActive: 0n, afterConfiguring: 0n, remaining: 0n };
  const ctx = {
    ...tx,
    db: {
      lobby: { ...db, lobbyRoom },
      duel,
      duelSweepTick: { scheduledId: { update: row => (arg = row) } },
      duelRoundLog: table('logId'),
    },
  };
  const tick = () => duelSweep(ctx, { arg });
  const add = roomId => {
    duel.insert({ roomId, status: { tag: 'Active' } });
    lobbyRoom.insert({
      roomId,
      pool: 'spaceship_duel',
      ratingPool: 'spaceship_duel',
      capacity: 2,
      status: { tag: 'Active' },
    });
  };
  for (let i = 1n; i <= 201n; i++) add(i);
  lobbyRoom.roomId.update({
    ...lobbyRoom.roomId.find(201n),
    status: { tag: 'Closed' },
  });
  tick();
  assert.equal(duel.roomId.find(201n).status.tag, 'Active');
  lobbyRoom.roomId.update({
    ...lobbyRoom.roomId.find(1n),
    ratingPool: undefined,
  });
  for (let i = 202n; i <= 401n; i++) add(i);
  tick();
  assert.equal(duel.roomId.find(201n).status.tag, 'Abandoned');
  tick();
  assert.equal(duel.roomId.find(1n).status.tag, 'Abandoned');
}

process.stdout.write('lobby room tests passed\n');
