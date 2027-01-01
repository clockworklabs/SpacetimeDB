import assert from 'node:assert/strict';
import { generateKeyPairSync } from 'node:crypto';
import { Identity, Timestamp } from 'spacetimedb';
import { Request } from 'spacetimedb/server';
import { client } from '../src/client';
import type { AuthHandlerCtx } from '../src/context';
import {
  linkConnection,
  setAuthConfig,
  updateProfile,
} from '../src/procedures';
import { install } from '../src/submodule/install';

const routes = client({
  sendMail: () => {
    throw new Error('unexpected mail');
  },
});
const ctx = new Proxy({} as AuthHandlerCtx, {
  get() {
    throw new Error('invalid input reached the database');
  },
});
const credentials = { email: 'user@example.com', password: 'password123' };
const cases = [
  { handler: routes.passwordSignup, body: { ...credentials, email: 42 } },
  { handler: routes.passwordSignup, body: { ...credentials, password: [] } },
  { handler: routes.passwordSignup, body: { ...credentials, name: null } },
  { handler: routes.passwordLogin, body: { ...credentials, email: {} } },
  { handler: routes.passwordLogin, body: { ...credentials, password: true } },
  { handler: routes.forgotPassword, body: { email: [] } },
  {
    handler: routes.resetPassword,
    body: { token: {}, newPassword: 'password123' },
  },
  { handler: routes.resetPassword, body: { token: 'token', newPassword: 42 } },
];
for (const { handler, body } of cases) {
  const request = new Request('http://localhost/auth', {
    method: 'POST',
    body: JSON.stringify(body),
  });
  assert.equal(handler(ctx, request).status, 400);
}
process.stdout.write('Auth HTTP input validation passed\n');

// The remaining routes run against in-memory tables.
type Row = Record<string, unknown>;
const same = (a: unknown, b: unknown) =>
  a instanceof Identity && b instanceof Identity ? a.isEqual(b) : a === b;
function memoryTable() {
  const rows: Row[] = [];
  const remove = (row: Row | undefined) => {
    if (row) rows.splice(rows.indexOf(row), 1);
  };
  const own = {
    rows,
    insert: (row: Row) => {
      rows.push(row);
      return row;
    },
    delete: remove,
    count: () => BigInt(rows.length),
  };
  return new Proxy(own as typeof own & Record<string, unknown>, {
    get(target, column: string) {
      if (column in target) return target[column];
      const find = (value: unknown) => rows.find(r => same(r[column], value));
      return {
        find,
        filter: (value: unknown) => rows.filter(r => same(r[column], value)),
        update: (next: Row) => {
          rows[rows.indexOf(find(next[column])!)] = next;
        },
        delete: (value: unknown) => remove(find(value)),
      };
    },
  });
}
const tables: Record<string, ReturnType<typeof memoryTable>> = {};
const db = new Proxy(tables, {
  get: (all, name: string) => (all[name] ??= memoryTable()),
});
const timestamp = new Timestamp(1_800_000_000_000_000n);
function context(id: bigint) {
  const sender = new Identity(id);
  const rateLimit = {
    db,
    sender,
    timestamp,
    withTx: (fn: (tx: unknown) => unknown): unknown => fn(rateLimit),
  };
  const root = {
    db,
    sender,
    timestamp,
    as: { rateLimit },
    http: {
      fetch: (url: string) => ({
        ok: true,
        json: () => (url.endsWith('/token') ? { access_token: 'access' } : {}),
      }),
    },
    withTx: (fn: (tx: unknown) => unknown): unknown => fn(root),
  };
  return root as never;
}

const owner = context(1n);
install(owner);
install(context(2n));
assert.equal(tables.authAdminIdentity.rows.length, 1);
setAuthConfig(owner, {
  issuerUrl: 'https://app.test',
  es256PrivateKeyPem: generateKeyPairSync('ec', {
    namedCurve: 'P-256',
    privateKeyEncoding: { type: 'pkcs8', format: 'pem' },
    publicKeyEncoding: { type: 'spki', format: 'pem' },
  }).privateKey,
} as never);

const mails: Array<{ text: string }> = [];
const live = client({
  sendMail: (_ctx, mail) => mails.push(mail as never),
});
const host = context(99n);
const post = (body: unknown, headers: Record<string, string> = {}) =>
  new Request('http://localhost/auth', {
    method: 'POST',
    body: JSON.stringify(body),
    headers,
  });
const signup = (email: string, name?: string) =>
  live.passwordSignup(host, post({ email, password: 'password1', name }));

for (const email of [
  'nope',
  'a@example.com, b@example.com',
  'a@example.com\r\nBcc: b@example.com',
])
  assert.equal(signup(email).status, 400);

// Repeated verification requests stop sending mail to the same address.
const { token } = JSON.parse(
  signup('victim@example.com', 'n'.repeat(100)).text()
);
const statuses = Array.from(
  { length: 30 },
  () =>
    live.emailVerifyRequest(
      host,
      post({}, { authorization: `Bearer ${token}` })
    ).status
);
assert.equal(statuses[0], 200);
assert.equal(statuses.at(-1), 429);
assert.equal(mails.length, statuses.filter(status => status === 200).length);

// A stored name over the profile limit does not block an image change.
linkConnection(owner, { sessionToken: token } as never);
updateProfile(owner, {
  name: undefined,
  image: 'https://img.test/a.png',
} as never);
assert.equal(
  tables.authUser.rows.find(r => r.email === 'victim@example.com')?.image,
  'https://img.test/a.png'
);

// Someone signs in through a provider with an unverified address they do not
// own. The mailbox owner's password reset removes that sign-in.
const provider = {
  id: 'custom',
  authorizeUrl: 'https://provider.test/authorize',
  tokenUrl: 'https://provider.test/token',
  userInfoUrl: 'https://provider.test/user',
  scope: 'email',
  oidc: false,
  getClientId: () => 'id',
  getClientSecret: () => 'secret',
  parseProfile: () => ({
    sub: 'attacker',
    email: 'bob@example.com',
    emailVerified: false,
  }),
} as never;
const started = live.oauthStart(provider)(
  host,
  new Request('http://localhost/auth/custom/start')
);
const state = new URL(started.headers.get('location')!).searchParams.get(
  'state'
);
live.oauthCallback(provider)(
  host,
  new Request(`http://localhost/auth/custom/callback?code=1&state=${state}`, {
    headers: { cookie: `stdb_auth_oauth_state=${state}` },
  })
);
const providers = () =>
  tables.authAccount.rows
    .filter(
      r =>
        r.userId ===
        tables.authUser.rows.find(u => u.email === 'bob@example.com')?.userId
    )
    .map(r => r.providerId);
assert.deepEqual(providers(), ['custom']);
live.forgotPassword(host, post({ email: 'bob@example.com' }));
const resetToken = /token=([\w.-]+)/.exec(mails.at(-1)!.text)![1];
assert.equal(
  live.resetPassword(
    host,
    post({ token: resetToken, newPassword: 'bobs-password' })
  ).status,
  200
);
assert.deepEqual(providers(), ['password']);

// Cancelling, or using an address that has an account, returns to the app.
const callback = (query: string, redirectTo: string) => {
  const begin = live.oauthStart(provider)(
    host,
    new Request(
      `http://localhost/auth/custom/start?redirectTo=${encodeURIComponent(redirectTo)}`
    )
  );
  const next = new URL(begin.headers.get('location')!).searchParams.get(
    'state'
  );
  return live
    .oauthCallback(provider)(
      host,
      new Request(
        `http://localhost/auth/custom/callback?${query}&state=${next}`,
        { headers: { cookie: `stdb_auth_oauth_state=${next}` } }
      )
    )
    .headers.get('location');
};
assert.equal(
  callback('error=access_denied', '/notes?tab=1'),
  '/notes?tab=1&error=access_denied'
);
assert.equal(callback('code=1', '/'), '/?error=account_link_required');

// Only the person who registered the address can use its verification link.
const mallory = JSON.parse(signup('carol@example.com').text()).token;
const other = JSON.parse(signup('dave@example.com').text()).token;
live.emailVerifyRequest(host, post({}, { authorization: `Bearer ${mallory}` }));
const verifyUrl = /http\S+/.exec(mails.at(-1)!.text)![0];
const openLink = (session?: string) =>
  live
    .emailVerify(
      host,
      new Request(verifyUrl, {
        headers: session ? { cookie: `stdb_auth=${session}` } : {},
      })
    )
    .headers.get('location');
const carolVerified = () =>
  tables.authUser.rows.find(r => r.email === 'carol@example.com')
    ?.emailVerified;
assert.equal(openLink(), '/?error=sign_in_to_verify');
assert.equal(openLink(other), '/?error=sign_in_to_verify');
assert.equal(carolVerified(), false);
assert.equal(openLink(mallory), '/');
assert.equal(carolVerified(), true);
assert.equal(openLink(mallory), '/?error=bad_token');
process.stdout.write('Auth stored account tests passed\n');
