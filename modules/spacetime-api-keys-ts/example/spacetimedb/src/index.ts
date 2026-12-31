import {
  Router,
  SenderError,
  t,
  type Request,
  type SyncResponse,
} from 'spacetimedb/server';
import type { Identity } from 'spacetimedb';
import * as apiKeys from '@spacetimedb/api-keys/submodule';
import * as gridSubmodule from '@spacetimedb/grid/submodule';
import {
  GRID_KIND_SQUARE,
  GRID_MODE_OWNER,
  GRID_ORIENTATION_FLAT,
} from '@spacetimedb/grid/submodule';
import * as presence from '@spacetimedb/presence/submodule';
import { spacetimedb, type HttpCtx, type ReadCtx, type Tx } from './schema';
import {
  asI32,
  asObject,
  asOptionalString,
  asString,
  errorResponse,
  jsonResponse,
  readBearer,
  safeJson,
} from './http';
import {
  SCOPE_BUILD,
  SCOPE_PLANT,
  SCOPE_TERRAFORM,
  SCOPE_VIEW,
  roleLabel,
} from './roles';

const COLONY_WIDTH = 12;
const COLONY_HEIGHT = 8;
const EVENT_RETAIN = 120;
const PRESENCE_TTL_SECONDS = 35;
const PRESENCE_NAME_MAX = 64;
const PRESENCE_COLOR_PATTERN = /^#[0-9a-fA-F]{6}$/;

export default spacetimedb;

// The default terrain has no row.
const DEFAULT_TERRAIN = 'regolith';
const terrainCost: Record<string, number> = {
  rock: 0,
  grass: 1,
  water: 1,
  soil: 1,
};
const validTerrain = new Set([DEFAULT_TERRAIN, ...Object.keys(terrainCost)]);

const STRUCTURE_KINDS = new Set(['dome', 'pod', 'solar', 'road']);
const NATURE_KINDS = new Set(['tree', 'shrub', 'boulder']);

export const init = spacetimedb.init(ctx => {
  apiKeys.install(ctx.as.apiKeys);
  presence.install(ctx.as.presence);
});

function senderSubject(ctx: { sender: Identity }): string {
  return ctx.sender.toHexString();
}

function assertInBounds(x: number, y: number): void {
  if (x < 0 || y < 0 || x >= COLONY_WIDTH || y >= COLONY_HEIGHT) {
    throw new SenderError(`world.out_of_bounds:${x},${y}`);
  }
}

function ensureWorldTx(tx: Tx, ownerSubject: string) {
  const existing = tx.db.world.ownerSubject.find(ownerSubject);
  if (existing) return existing;

  const grid = tx.db.grid.grid.insert({
    id: 0n,
    ownerUserId: ownerSubject,
    name: 'Colony Grid',
    kind: GRID_KIND_SQUARE,
    orientation: GRID_ORIENTATION_FLAT,
    width: COLONY_WIDTH,
    height: COLONY_HEIGHT,
    defaultCost: 1,
    connectivity: 4,
    mode: GRID_MODE_OWNER,
    createdAt: tx.timestamp,
    updatedAt: tx.timestamp,
  });

  const row = tx.db.world.insert({
    ownerSubject,
    gridId: grid.id,
    name: 'Colony',
    createdAt: tx.timestamp,
    updatedAt: tx.timestamp,
  });
  seedGrid(tx, grid.id, ownerSubject);
  insertEvent(
    tx,
    ownerSubject,
    '',
    'colony.created',
    true,
    'created',
    'Colony founded'
  );
  return row;
}

function seedGrid(tx: Tx, gridId: bigint, ownerSubject: string): void {
  const seedCells = [
    [2, 1, 'grass'],
    [3, 1, 'grass'],
    [2, 2, 'grass'],
    [8, 2, 'water'],
    [9, 2, 'water'],
    [10, 5, 'rock'],
    [10, 6, 'rock'],
    [3, 6, 'rock'],
  ] as const;
  for (const [x, y, terrain] of seedCells) {
    tx.db.grid.cellState.insert({
      id: 0n,
      gridId,
      x,
      y,
      cost: terrainCost[terrain],
      terrain,
    });
  }

  tx.db.grid.gridEntity.insert({
    id: 0n,
    gridId,
    ownerUserId: ownerSubject,
    x: 5,
    y: 3,
    kind: 'dome',
    blocksMovement: false,
    label: 'Landing Dome',
    createdAt: tx.timestamp,
    updatedAt: tx.timestamp,
  });
}

function insertEvent(
  tx: Tx,
  ownerSubject: string,
  keyPrefix: string,
  action: string,
  allowed: boolean,
  reason: string,
  message: string
): void {
  tx.db.worldEvent.insert({
    eventId: 0n,
    ownerSubject,
    keyPrefix,
    action,
    allowed,
    reason,
    message,
    createdAt: tx.timestamp,
  });

  // Rejected attempts must not push real activity out of the feed.
  const rows = [...tx.db.worldEvent.ownerSubject.filter(ownerSubject)].filter(
    row => row.allowed === allowed
  );
  if (rows.length <= EVENT_RETAIN) return;
  rows.sort((a, b) => {
    const av = a.createdAt.microsSinceUnixEpoch as bigint;
    const bv = b.createdAt.microsSinceUnixEpoch as bigint;
    return av < bv ? -1 : av > bv ? 1 : 0;
  });
  for (const row of rows.slice(0, rows.length - EVENT_RETAIN))
    tx.db.worldEvent.delete(row);
}

function findCell(tx: Tx, gridId: bigint, x: number, y: number) {
  for (const row of tx.db.grid.cellState.gridId.filter(gridId)) {
    if (row.x === x && row.y === y) return row;
  }
  return undefined;
}

function findEntityAt(tx: Tx, gridId: bigint, x: number, y: number) {
  for (const row of tx.db.grid.gridEntity.gridId.filter(gridId)) {
    if (row.x === x && row.y === y) return row;
  }
  return undefined;
}

function upsertTerrain(
  tx: Tx,
  gridId: bigint,
  x: number,
  y: number,
  terrain: string
): void {
  assertInBounds(x, y);
  if (!validTerrain.has(terrain))
    throw new SenderError(`world.invalid_terrain:${terrain}`);
  const existing = findCell(tx, gridId, x, y);
  if (terrain === DEFAULT_TERRAIN) {
    if (existing) tx.db.grid.cellState.delete(existing);
    return;
  }
  const cost = terrainCost[terrain];
  if (existing) tx.db.grid.cellState.id.update({ ...existing, cost, terrain });
  else tx.db.grid.cellState.insert({ id: 0n, gridId, x, y, cost, terrain });
}

// `keyPrefix` is empty for owner edits.

function doTerraform(
  tx: Tx,
  ownerSubject: string,
  keyPrefix: string,
  x: number,
  y: number,
  terrain: string
) {
  const w = ensureWorldTx(tx, ownerSubject);
  upsertTerrain(tx, w.gridId, x, y, terrain);
  insertEvent(
    tx,
    ownerSubject,
    keyPrefix,
    'terraform',
    true,
    'allowed',
    `Terraformed ${terrain} at ${x},${y}`
  );
  return { x, y, terrain };
}

function mergeRoadMask(a: string, b: string): string {
  const out: string[] = [];
  for (const ch of a + b)
    if ('nesw'.includes(ch) && !out.includes(ch)) out.push(ch);
  return out.join('');
}

function doBuild(
  tx: Tx,
  ownerSubject: string,
  keyPrefix: string,
  x: number,
  y: number,
  kind: string,
  label?: string
) {
  assertInBounds(x, y);
  if (!STRUCTURE_KINDS.has(kind))
    throw new SenderError(`world.invalid_kind:${kind}`);
  const w = ensureWorldTx(tx, ownerSubject);
  const occupant = findEntityAt(tx, w.gridId, x, y);
  if (occupant) {
    // Dragging a road into an existing road links them.
    if (kind === 'road' && occupant.kind === 'road') {
      const merged = mergeRoadMask(occupant.label ?? '', label ?? '');
      if (merged !== (occupant.label ?? '')) {
        tx.db.grid.gridEntity.id.update({
          ...occupant,
          label: merged,
          updatedAt: tx.timestamp,
        });
      }
      return { entityId: occupant.id, x, y, kind };
    }
    throw new SenderError(`world.cell_occupied:${x},${y}`);
  }
  // A road stores which sides link, as n/e/s/w letters.
  const entity = tx.db.grid.gridEntity.insert({
    id: 0n,
    gridId: w.gridId,
    ownerUserId: ownerSubject,
    x,
    y,
    kind,
    blocksMovement: false,
    label: kind === 'road' ? mergeRoadMask('', label ?? '') : kind,
    createdAt: tx.timestamp,
    updatedAt: tx.timestamp,
  });
  insertEvent(
    tx,
    ownerSubject,
    keyPrefix,
    'build',
    true,
    'allowed',
    `Built ${kind} at ${x},${y}`
  );
  return { entityId: entity.id, x, y, kind };
}

function doUnbuild(
  tx: Tx,
  ownerSubject: string,
  keyPrefix: string,
  x: number,
  y: number
) {
  assertInBounds(x, y);
  const w = ensureWorldTx(tx, ownerSubject);
  const entity = findEntityAt(tx, w.gridId, x, y);
  if (!entity || !STRUCTURE_KINDS.has(entity.kind))
    throw new SenderError(`world.nothing_to_remove:${x},${y}`);
  tx.db.grid.gridEntity.delete(entity);
  insertEvent(
    tx,
    ownerSubject,
    keyPrefix,
    'unbuild',
    true,
    'allowed',
    `Removed ${entity.kind} at ${x},${y}`
  );
  return { x, y };
}

function doPlant(
  tx: Tx,
  ownerSubject: string,
  keyPrefix: string,
  x: number,
  y: number,
  kind: string
) {
  assertInBounds(x, y);
  if (!NATURE_KINDS.has(kind))
    throw new SenderError(`world.invalid_kind:${kind}`);
  const w = ensureWorldTx(tx, ownerSubject);
  if (findEntityAt(tx, w.gridId, x, y))
    throw new SenderError(`world.cell_occupied:${x},${y}`);
  const entity = tx.db.grid.gridEntity.insert({
    id: 0n,
    gridId: w.gridId,
    ownerUserId: ownerSubject,
    x,
    y,
    kind,
    blocksMovement: false,
    label: kind,
    createdAt: tx.timestamp,
    updatedAt: tx.timestamp,
  });
  insertEvent(
    tx,
    ownerSubject,
    keyPrefix,
    'plant',
    true,
    'allowed',
    `Planted ${kind} at ${x},${y}`
  );
  return { entityId: entity.id, x, y, kind };
}

function doClear(
  tx: Tx,
  ownerSubject: string,
  keyPrefix: string,
  x: number,
  y: number
) {
  assertInBounds(x, y);
  const w = ensureWorldTx(tx, ownerSubject);
  const entity = findEntityAt(tx, w.gridId, x, y);
  if (!entity || !NATURE_KINDS.has(entity.kind))
    throw new SenderError(`world.nothing_to_clear:${x},${y}`);
  tx.db.grid.gridEntity.delete(entity);
  insertEvent(
    tx,
    ownerSubject,
    keyPrefix,
    'clear',
    true,
    'allowed',
    `Cleared ${entity.kind} at ${x},${y}`
  );
  return { x, y };
}

function readWorldSnapshot(tx: Tx, ownerSubject: string) {
  const w = ensureWorldTx(tx, ownerSubject);
  return {
    world: w,
    grid: tx.db.grid.grid.id.find(w.gridId),
    cells: [...tx.db.grid.cellState.gridId.filter(w.gridId)],
    entities: [...tx.db.grid.gridEntity.gridId.filter(w.gridId)],
  };
}

// Only denials that prove the caller holds the real key. Otherwise anyone who
// saw a key prefix could fill the feed.
const LOGGED_DENIALS = new Set(['revoked', 'expired', 'scope_denied']);

function verifyKey(
  tx: Tx,
  key: string | undefined,
  requiredScope: string,
  action: string
) {
  if (!key) return { allowed: false, reason: 'missing_bearer' } as const;
  const result = apiKeys.verifyApiKey(tx.as.apiKeys, {
    key,
    requiredScope,
    action,
  });
  if (!result.allowed) {
    // verifyApiKey does not return the owner of a denied key.
    const ownerSubject =
      LOGGED_DENIALS.has(result.reason) && result.prefix
        ? tx.db.apiKeys.apiKey.prefix.find(result.prefix)?.ownerSubject
        : undefined;
    if (ownerSubject) {
      insertEvent(
        tx,
        ownerSubject,
        result.prefix ?? '',
        action,
        false,
        result.reason,
        `${action} denied: ${result.reason}`
      );
    }
    return { allowed: false, reason: result.reason } as const;
  }
  return result;
}

function handleAuthedWorldAction(
  ctx: HttpCtx,
  req: Request,
  requiredScope: string,
  action: string,
  fn: (
    tx: Tx,
    ownerSubject: string,
    keyPrefix: string,
    scopes: string[]
  ) => unknown
): SyncResponse {
  try {
    const out = ctx.withTx((tx: Tx) => {
      const auth = verifyKey(tx, readBearer(req), requiredScope, action);
      if (!auth.allowed) {
        return {
          error: auth.reason,
          status: auth.reason === 'scope_denied' ? 403 : 401,
        };
      }
      return {
        ok: true,
        value: fn(tx, auth.ownerSubject, auth.prefix, auth.scopes),
      };
    });
    if (out?.error) return errorResponse(out.error, out.status);
    return jsonResponse({ ok: true, result: out?.value ?? null });
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    return errorResponse(message, err instanceof SenderError ? 400 : 500);
  }
}

export const ensureWorld = spacetimedb.procedure(
  {},
  t.object('EnsureWorldResult', { ownerSubject: t.string(), gridId: t.u64() }),
  ctx =>
    ctx.withTx(tx => {
      const w = ensureWorldTx(tx, senderSubject(ctx));
      return { ownerSubject: w.ownerSubject, gridId: w.gridId };
    })
);

export const resetWorld = spacetimedb.reducer({}, ctx => {
  const ownerSubject = senderSubject(ctx);
  const world = ctx.db.world.ownerSubject.find(ownerSubject);
  if (world) {
    // Keep the grid ID so connected clients keep their subscriptions.
    ctx.db.grid.cellState.gridId.delete(world.gridId);
    ctx.db.grid.gridEntity.gridId.delete(world.gridId);
    seedGrid(ctx, world.gridId, ownerSubject);
    ctx.db.world.ownerSubject.update({ ...world, updatedAt: ctx.timestamp });
  } else {
    ensureWorldTx(ctx, ownerSubject);
  }
  insertEvent(
    ctx,
    ownerSubject,
    '',
    'colony.reset',
    true,
    'reset',
    'Colony reset'
  );
});

export const clearWorldEvents = spacetimedb.reducer({}, ctx => {
  const ownerSubject = senderSubject(ctx);
  for (const row of [...ctx.db.worldEvent.ownerSubject.filter(ownerSubject)]) {
    ctx.db.worldEvent.delete(row);
  }
});

export const terraform = spacetimedb.reducer(
  { x: t.i32(), y: t.i32(), terrain: t.string() },
  (ctx, args) => {
    doTerraform(ctx, senderSubject(ctx), '', args.x, args.y, args.terrain);
  }
);

export const build = spacetimedb.reducer(
  { x: t.i32(), y: t.i32(), kind: t.string(), label: t.option(t.string()) },
  (ctx, args) => {
    doBuild(ctx, senderSubject(ctx), '', args.x, args.y, args.kind, args.label);
  }
);

export const unbuild = spacetimedb.reducer(
  { x: t.i32(), y: t.i32() },
  (ctx, args) => {
    doUnbuild(ctx, senderSubject(ctx), '', args.x, args.y);
  }
);

export const plant = spacetimedb.reducer(
  { x: t.i32(), y: t.i32(), kind: t.option(t.string()) },
  (ctx, args) => {
    doPlant(ctx, senderSubject(ctx), '', args.x, args.y, args.kind ?? 'tree');
  }
);

export const clear = spacetimedb.reducer(
  { x: t.i32(), y: t.i32() },
  (ctx, args) => {
    doClear(ctx, senderSubject(ctx), '', args.x, args.y);
  }
);

// presenceHeartbeat derives the role from the key saved here.
export const joinColony = spacetimedb.procedure(
  { key: t.string() },
  t.object('JoinColonyResult', {
    ownerSubject: t.string(),
    gridId: t.u64(),
    scopes: t.array(t.string()),
  }),
  (ctx, args) => {
    // Return the denial so its usage row and feed event commit.
    const out = ctx.withTx(tx => {
      const auth = verifyKey(tx, args.key.trim(), SCOPE_VIEW, 'join');
      if (!auth.allowed) return { error: auth.reason };
      const w = ensureWorldTx(tx, auth.ownerSubject);
      const member = {
        memberKey: `${senderSubject(ctx)}/${auth.ownerSubject}`,
        keyId: auth.keyId,
        prefix: auth.prefix,
      };
      if (tx.db.colonyMember.memberKey.find(member.memberKey)) {
        tx.db.colonyMember.memberKey.update(member);
      } else {
        tx.db.colonyMember.insert(member);
      }
      return {
        result: {
          ownerSubject: auth.ownerSubject,
          gridId: w.gridId,
          scopes: auth.scopes,
        },
      };
    });
    if (!out.result) throw new SenderError(`world.access_denied:${out.error}`);
    return out.result;
  }
);

function presenceRole(ctx: Tx, scope: string): string {
  const subject = senderSubject(ctx);
  if (subject === scope) return 'Owner';
  const member = ctx.db.colonyMember.memberKey.find(`${subject}/${scope}`);
  if (!member) throw new SenderError('presence.not_member');
  const key = ctx.db.apiKeys.apiKey.keyId.find(member.keyId);
  if (!key || key.prefix !== member.prefix || key.status.tag !== 'Active') {
    throw new SenderError('presence.key_revoked');
  }
  if (
    key.expiresAt &&
    key.expiresAt.microsSinceUnixEpoch <= ctx.timestamp.microsSinceUnixEpoch
  ) {
    throw new SenderError('presence.key_expired');
  }
  return roleLabel(key.scopes);
}

export const presenceHeartbeat = spacetimedb.reducer(
  {
    scope: t.string(),
    name: t.string(),
    color: t.string(),
    cx: t.f64(),
    cy: t.f64(),
    onGrid: t.bool(),
  },
  (ctx, args) => {
    const scope = args.scope.trim();
    const name = args.name.trim();
    const role = presenceRole(ctx, scope);
    if (!name || name.length > PRESENCE_NAME_MAX) {
      throw new SenderError('presence.invalid_name');
    }
    if (!PRESENCE_COLOR_PATTERN.test(args.color)) {
      throw new SenderError('presence.invalid_color');
    }
    if (
      !Number.isFinite(args.cx) ||
      !Number.isFinite(args.cy) ||
      args.cx < -1 ||
      args.cx > COLONY_WIDTH + 1 ||
      args.cy < -1 ||
      args.cy > COLONY_HEIGHT + 1
    ) {
      throw new SenderError('presence.invalid_cursor');
    }
    presence.upsertPresence(ctx.as.presence, {
      scope,
      subject: senderSubject(ctx),
      status: 'online',
      activity: role,
      payloadJson: JSON.stringify({
        name,
        role,
        color: args.color.toLowerCase(),
        cx: args.cx,
        cy: args.cy,
        onGrid: args.onGrid,
      }),
      ttlSeconds: PRESENCE_TTL_SECONDS,
    });
  }
);

function allGridIds(ctx: ReadCtx): Set<bigint> {
  const ids = new Set<bigint>();
  for (const w of ctx.db.world.iter()) ids.add(w.gridId);
  return ids;
}

export const colonyGrid = spacetimedb.view(
  { name: 'colony_grid', public: true },
  t.array(gridSubmodule.grid.rowType),
  ctx => {
    const out = [];
    for (const id of allGridIds(ctx)) {
      const g = ctx.db.grid.grid.id.find(id);
      if (g) out.push(g);
    }
    return out;
  }
);

export const colonyCells = spacetimedb.view(
  { name: 'colony_cells', public: true },
  t.array(gridSubmodule.cellState.rowType),
  ctx => {
    const out = [];
    for (const id of allGridIds(ctx)) {
      for (const c of ctx.db.grid.cellState.gridId.filter(id)) out.push(c);
    }
    return out;
  }
);

export const colonyEntities = spacetimedb.view(
  { name: 'colony_entities', public: true },
  t.array(gridSubmodule.gridEntity.rowType),
  ctx => {
    const out = [];
    for (const id of allGridIds(ctx)) {
      for (const e of ctx.db.grid.gridEntity.gridId.filter(id)) out.push(e);
    }
    return out;
  }
);

export const colonyPresence = spacetimedb.view(
  { name: 'colony_presence', public: true },
  t.array(presence.presenceMember),
  ctx => {
    const out = [];
    for (const w of ctx.db.world.iter()) {
      for (const p of ctx.db.presence.presenceEntry.scope.filter(
        w.ownerSubject
      )) {
        out.push(p);
      }
    }
    return out;
  }
);

export const colonySnapshot = spacetimedb.httpHandler((ctx, req) =>
  handleAuthedWorldAction(
    ctx,
    req,
    SCOPE_VIEW,
    'snapshot',
    (tx, ownerSubject, _keyPrefix, scopes) => {
      const snapshot = readWorldSnapshot(tx, ownerSubject);
      return { ...snapshot, ownerSubject, scopes };
    }
  )
);

export const colonyTerraform = spacetimedb.httpHandler((ctx, req) =>
  handleAuthedWorldAction(
    ctx,
    req,
    SCOPE_TERRAFORM,
    'terraform',
    (tx, ownerSubject, keyPrefix) => {
      const body = asObject(safeJson(req));
      return doTerraform(
        tx,
        ownerSubject,
        keyPrefix,
        asI32(body.x, 'x'),
        asI32(body.y, 'y'),
        asString(body.terrain, 'terrain')
      );
    }
  )
);

export const colonyBuild = spacetimedb.httpHandler((ctx, req) =>
  handleAuthedWorldAction(
    ctx,
    req,
    SCOPE_BUILD,
    'build',
    (tx, ownerSubject, keyPrefix) => {
      const body = asObject(safeJson(req));
      return doBuild(
        tx,
        ownerSubject,
        keyPrefix,
        asI32(body.x, 'x'),
        asI32(body.y, 'y'),
        asString(body.kind, 'kind'),
        asOptionalString(body.label)
      );
    }
  )
);

export const colonyUnbuild = spacetimedb.httpHandler((ctx, req) =>
  handleAuthedWorldAction(
    ctx,
    req,
    SCOPE_BUILD,
    'unbuild',
    (tx, ownerSubject, keyPrefix) => {
      const body = asObject(safeJson(req));
      return doUnbuild(
        tx,
        ownerSubject,
        keyPrefix,
        asI32(body.x, 'x'),
        asI32(body.y, 'y')
      );
    }
  )
);

export const colonyPlant = spacetimedb.httpHandler((ctx, req) =>
  handleAuthedWorldAction(
    ctx,
    req,
    SCOPE_PLANT,
    'plant',
    (tx, ownerSubject, keyPrefix) => {
      const body = asObject(safeJson(req));
      return doPlant(
        tx,
        ownerSubject,
        keyPrefix,
        asI32(body.x, 'x'),
        asI32(body.y, 'y'),
        asOptionalString(body.kind) ?? 'tree'
      );
    }
  )
);

export const colonyClear = spacetimedb.httpHandler((ctx, req) =>
  handleAuthedWorldAction(
    ctx,
    req,
    SCOPE_PLANT,
    'clear',
    (tx, ownerSubject, keyPrefix) => {
      const body = asObject(safeJson(req));
      return doClear(
        tx,
        ownerSubject,
        keyPrefix,
        asI32(body.x, 'x'),
        asI32(body.y, 'y')
      );
    }
  )
);

export const router = spacetimedb.httpRouter(
  new Router()
    .get('/api/colony/snapshot', colonySnapshot)
    .post('/api/colony/terraform', colonyTerraform)
    .post('/api/colony/build', colonyBuild)
    .post('/api/colony/unbuild', colonyUnbuild)
    .post('/api/colony/plant', colonyPlant)
    .post('/api/colony/clear', colonyClear)
);
