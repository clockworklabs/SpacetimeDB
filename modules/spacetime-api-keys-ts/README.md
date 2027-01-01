# @spacetimedb/api-keys

Create and manage API keys for your SpacetimeDB application.

Create keys with permissions and an expiration time, check them before an
operation, and revoke or replace them when needed. Your application defines
what each permission allows. A key is shown only when you create or replace it,
so copy it then.

## Install

Run this in your SpacetimeDB TypeScript module directory:

```bash
npm install @spacetimedb/api-keys
```

Requires SpacetimeDB SDK, CLI, and server 2.12 or later.

## Integrate into an application

Add API Keys to your module and initialize it:

```ts
import { schema, SenderError, t } from 'spacetimedb/server';
import * as apiKeys from '@spacetimedb/api-keys/submodule';

const spacetimedb = schema({
  apiKeys,
});

export const init = spacetimedb.init(ctx => {
  apiKeys.install(ctx.as.apiKeys);
});

export default spacetimedb;
```

`install` makes the publishing identity the first API key administrator and
schedules the usage sweep.

### Configure the secret

Before creating API keys, an administrator must configure a secret used to
generate them. Generate that secret outside the module and set it after
publishing:

```bash
spacetime call <database> api_keys.set_api_keys_config \
  "[0, \"$(openssl rand -hex 32)\"]" "[1, []]"
```

The secret must be at least 32 characters. Later calls may pass `none` for the
secret to keep the stored one. Until a secret is stored, key creation and
rotation fail with `api_keys.config_missing`.

### Verify keys in host operations

Check the API key in the operation it protects. This example requires the
`files:write` permission before uploading a file. Apply your request limits
before verification, and keep the key check and file write in the same
transaction:

```ts
export const uploadWithApiKey = spacetimedb.procedure(
  { apiKey: t.string(), path: t.string(), bytes: t.array(t.u8()) },
  t.u64(),
  (ctx, args) => {
    const fileId = ctx.withTx(tx => {
      const access = apiKeys.verifyApiKey(tx.as.apiKeys, {
        key: args.apiKey,
        requiredScope: 'files:write',
        action: 'upload_file',
      });
      if (!access.allowed) return undefined;
      return writeAuthorizedFile(tx, access.owner, args.path, args.bytes);
    });
    if (fileId === undefined) throw new SenderError('api_key.unauthorized');
    return fileId;
  }
);
```

Return a denial from `withTx` and throw after it. Throwing inside rolls back the
transaction, including the denial's audit row.

`writeAuthorizedFile` stands for your own function, which saves the file under
the key's owner. The generated client calls your procedure:

```ts
const fileId = await conn.procedures.uploadWithApiKey({
  apiKey,
  path: '/reports/latest.json',
  bytes,
});
```

Scope matching supports exact scopes, `*`, and prefix wildcards like
`files:*`. The complete [Colony host module](https://github.com/clockworklabs/SpacetimeDB/tree/master/modules/spacetime-api-keys-ts/example/spacetimedb) shows
scoped HTTP routes and one-time key delivery.

### Control who can create keys

Mounting the whole submodule lets any client call `create_api_key` and give its
key any scope, including `*`. That is safe when a key only acts on its owner's
data, as in the upload example. If a scope grants more than that, leave
`createApiKey` out of the mount:

```ts
import * as apiKeysModule from '@spacetimedb/api-keys/submodule';

const { createApiKey, ...apiKeys } = apiKeysModule;
const spacetimedb = schema({ apiKeys });
```

Create keys from your own procedure, after checking that the caller may have
those scopes:

```ts
export const createDeployKey = spacetimedb.procedure(
  apiKeys.apiKeyCreateResult,
  ctx =>
    ctx.withTx(tx => {
      if (!isDeployer(tx)) throw new SenderError('deploy.not_allowed');
      return apiKeys.createApiKeyInTx(tx.as.apiKeys, {
        owner: ctx.sender.toHexString(),
        name: 'Deploy',
        scopes: ['deploy:write'],
      });
    })
);
```

Clients can still list, rotate, and revoke their own keys. Rotating a key keeps
its scopes.

## API

### Client operations

`create_api_key` creates a key for the caller's SpacetimeDB identity and returns
the raw key once. Only the hash and lookup prefix are stored. Give the key
straight to its holder, and keep it out of logs.

```ts
const { key } = await conn.procedures.apiKeys.createApiKey({
  name: 'Deploy Bot',
  scopes: ['files:read', 'files:write'],
  metadataJson: JSON.stringify({ environment: 'prod' }),
  expiresInSeconds: 60 * 60 * 24 * 90,
  keyPrefix: 'stdb_live',
});
```

- `rotate_api_key({ keyId, expiresInSeconds, keyPrefix })` replaces the secret
  of a caller-owned active, unexpired key and returns the new raw key once.
  Omitting `expiresInSeconds` keeps the current expiration, and omitting
  `keyPrefix` keeps the current prefix.
- `revoke_api_key({ keyId })` revokes a caller-owned key.

Administrators can rotate or revoke any key.

### Administrator operations

- `create_api_key_for_owner` takes the `create_api_key` arguments and an `owner`.
- `set_api_keys_config({ secret, retentionSeconds })` stores the secret and how
  long usage rows and revoked or expired keys are kept (default
  30 days, at least one hour).
- `add_api_keys_admin({ identity })` and `remove_api_keys_admin({ identity })`
  manage the administrator allowlist. The last administrator cannot be
  removed.

### Host helpers

`createApiKeyInTx`, `rotateApiKeyInTx`, `revokeApiKeyInTx`, and `verifyApiKey`
take `tx.as.apiKeys` and run in the caller's transaction. Rotation and
revocation accept an `owner` so hosts can manage keys for application user IDs.
Check `result.allowed` after verification. On success, use `result.owner` and
`result.scopes`. On denial, `result.reason` explains why, and `result.owner` is
set if the key is real but revoked, expired, or missing the scope.

Each owner may have up to 50 active, unexpired keys. Expiration may be set up to
10 years from creation or rotation.

Package entrypoints:

- `@spacetimedb/api-keys` exports `errors` and the host helpers.
- `@spacetimedb/api-keys/submodule` supplies the submodule namespace,
  `install`, helpers, operations, and views for host applications.
- [`spacetimedb/`](https://github.com/clockworklabs/SpacetimeDB/tree/master/modules/spacetime-api-keys-ts/spacetimedb) publishes the submodule as a standalone
  database.

## Tables and views

Private tables:

- `api_key`: key hash, prefix, owner, scopes, status, expiration, timestamps.
- `api_key_admin_identity`: submodule admins.
- `api_key_config`: secret, key counter, and retention.
- `api_key_usage`: audit rows for verification, creation, rotation, and
  revocation.

Public views:

- `my_api_keys`: up to 500 current-identity key summaries, active keys first,
  with no hashes or raw keys.
- `api_keys_admin`: up to 200 recent key summaries for submodule admins.
- `api_key_usage_admin`: recent usage/audit rows for submodule admins.

Verification rejects a key as soon as it expires. Every 10 seconds, the sweep
marks up to 5,000 idle keys as `Expired`. It also deletes up to 5,000 usage
rows, 5,000 revoked keys, and 5,000 expired keys past the retention window.

## Security model

- Each key is a 256-bit HMAC-SHA256 output, made from the configured secret over a stored counter and the transaction timestamp.
- Audit rows cover recognized keys, including wrong secrets for a known prefix
  and expired, revoked, and scope-denied keys. Malformed keys and unknown
  prefixes are rejected without an audit row.

## Testing

```bash
pnpm test
pnpm run typecheck
```

## License

Apache-2.0. See the [license](https://github.com/clockworklabs/SpacetimeDB/blob/master/licenses/apache2.txt).
