import assert from 'node:assert/strict';
import { Timestamp } from 'spacetimedb';
import { Range } from 'spacetimedb/server';
import {
  createApiKeyInTx,
  revokeApiKeyInTx,
  rotateApiKeyInTx,
  sweep,
  verifyApiKey,
} from '../src/submodule/operations.ts';

const SECOND = 1_000_000n;
const key = v =>
  v instanceof Timestamp ? v.microsSinceUnixEpoch : (v?.tag ?? v);
const inBound = (v, b, above) =>
  b.tag === 'unbounded' ||
  (above
    ? b.tag === 'included'
      ? key(v) >= key(b.value)
      : key(v) > key(b.value)
    : b.tag === 'included'
      ? key(v) <= key(b.value)
      : key(v) < key(b.value));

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
    [pk]: {
      find: id => rows.get(id),
      update: row => (rows.set(row[pk], row), row),
    },
  };
  for (const [name, columns] of Object.entries(indexes)) {
    api[name] = {
      find: v => [...rows.values()].find(r => r[columns[0]] === v),
      filter: prefix =>
        [...rows.values()].filter(row =>
          [prefix]
            .flat()
            .every((v, i) =>
              v instanceof Range
                ? inBound(row[columns[i]], v.from, true) &&
                  inBound(row[columns[i]], v.to, false)
                : key(row[columns[i]]) === key(v)
            )
        ),
    };
  }
  return api;
}

let now = 1000n * SECOND;
let uuid = 0;
const config = {
  singleton: true,
  secret: 'x'.repeat(32),
  counter: 0n,
  retentionSeconds: 3600,
};
const db = {
  apiKeyConfig: {
    singleton: {
      find: () => config,
      update: row => Object.assign(config, row),
    },
  },
  apiKeyAdminIdentity: { identity: { find: () => undefined } },
  apiKey: table('keyId', {
    prefix: ['prefix'],
    byOwnerStatus: ['owner', 'status'],
    byStatusExpiresAt: ['status', 'expiresAt'],
    byStatusUpdatedAt: ['status', 'updatedAt'],
  }),
  apiKeyUsage: table('usageId', { usedAt: ['usedAt'] }, true),
};
const tx = {
  get timestamp() {
    return new Timestamp(now);
  },
  sender: { toHexString: () => 'owner' },
  newUuidV7: () => `u${uuid++}`,
  db,
};
const create = (extra = {}) =>
  createApiKeyInTx(tx, {
    owner: 'owner',
    name: 'k',
    scopes: [' files:* ', 'files:*'],
    ...extra,
  });

// Rotation keeps the key's prefix unless a new one is given.
const test = create({ keyPrefix: 'stdb_test' });
const rotated = rotateApiKeyInTx(tx, { keyId: test.keyId });
assert.match(rotated.key, /^stdb_test_[0-9a-f]{64}$/);
assert.equal(verifyApiKey(tx, { key: test.key }).reason, 'unknown_key');
const access = verifyApiKey(tx, {
  key: rotated.key,
  requiredScope: 'files:read',
});
assert.equal(access.allowed, true);
assert.deepEqual(access.scopes, ['files:*']);
assert.equal(access.owner, 'owner');
const denied = verifyApiKey(tx, { key: rotated.key, requiredScope: 'admin' });
assert.equal(denied.reason, 'scope_denied');
assert.equal(denied.owner, 'owner');
// A wrong secret under a real prefix does not reveal the owner.
const forged = verifyApiKey(tx, {
  key: rotated.key.slice(0, -1) + (rotated.key.endsWith('0') ? '1' : '0'),
});
assert.equal(forged.reason, 'invalid_key');
assert.equal(forged.owner, undefined);

// Malformed keys and unknown prefixes leave no audit row.
const usageBefore = db.apiKeyUsage.rows.size;
verifyApiKey(tx, { key: `${rotated.key.slice(0, -1)}Z` });
verifyApiKey(tx, { key: 'stdb_test_short' });
assert.equal(db.apiKeyUsage.rows.size, usageBefore);

// Verifying an expired key marks it Expired.
const shortLived = create({ expiresInSeconds: 1 });
now += 2n * SECOND;
assert.equal(verifyApiKey(tx, { key: shortLived.key }).reason, 'expired');
assert.equal(db.apiKey.keyId.find(shortLived.keyId).status.tag, 'Expired');

// Expired keys do not count toward the active-key limit.
for (let i = 0; i < 49; i++) create({ expiresInSeconds: 1 });
now += 2n * SECOND;
for (let i = 0; i < 49; i++) create();
assert.equal(
  [...db.apiKey.rows.values()].filter(k => k.status.tag === 'Expired').length,
  50
);
assert.throws(
  () => create(),
  e => e.message === 'api_keys.active_key_limit_reached'
);

// The sweep deletes old usage rows and dead keys, and keeps recent ones.
revokeApiKeyInTx(tx, { keyId: test.keyId });
now += 3601n * SECOND;
const fresh = create({ name: 'fresh' });
revokeApiKeyInTx(tx, { keyId: fresh.keyId });
const idle = create({ expiresInSeconds: 1 });
now += SECOND;
sweep(tx);
assert.equal(db.apiKey.keyId.find(idle.keyId).status.tag, 'Expired');
assert.equal(
  [...db.apiKey.rows.values()].filter(row => row.status.tag === 'Active')
    .length,
  49
);
assert.equal(db.apiKey.keyId.find(test.keyId), undefined);
assert.equal(db.apiKey.keyId.find(shortLived.keyId), undefined);
assert.equal(db.apiKey.keyId.find(fresh.keyId).status.tag, 'Revoked');
assert.ok(
  [...db.apiKeyUsage.rows.values()].every(
    row => row.usedAt.microsSinceUnixEpoch >= now - 3600n * SECOND
  )
);

process.stdout.write('api-keys operation tests passed\n');
