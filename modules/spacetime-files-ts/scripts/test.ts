import * as assert from 'node:assert/strict';
import { Request } from 'spacetimedb/server';
import { serveFile } from '../src/handlers';
import { prepareFileBytes } from '../src/hash';
import { responseHeaders } from '../src/headers';
import type { FilesHandlerCtx, uploadFile } from '../src/submodule';
import { queryParam } from '../src/query';
import {
  ownerPathKey,
  validateFilePath,
  validateMimeType,
} from '../src/validation';

type UploadBytes = Parameters<typeof uploadFile>[1]['bytes'];
const bytes: UploadBytes = new TextEncoder().encode('_abc_').subarray(1, 4);
const plain: UploadBytes = [97, 98, 99];
const upload = prepareFileBytes(bytes);
assert.strictEqual(upload.bytes, bytes);
assert.deepEqual(prepareFileBytes(plain), upload);
assert.equal(
  upload.sha256Hex,
  'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad'
);
assert.equal(
  prepareFileBytes([]).sha256Hex,
  'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855'
);
assert.equal(queryParam('/files?id=42', 'id'), '42');
assert.equal(queryParam('/files?name=hello+world', 'name'), 'hello world');
assert.equal(queryParam('/files?id=%ZZ', 'id'), undefined);
assert.equal(queryParam('/files?other=1', 'id'), undefined);

assert.notEqual(
  ownerPathKey('owner-a', '/avatar.png'),
  ownerPathKey('owner-b', '/avatar.png')
);
assert.notEqual(ownerPathKey('a:b', '/c'), ownerPathKey('a', '/b/c'));
assert.equal(validateFilePath('/docs/readme.txt'), '/docs/readme.txt');
assert.throws(() => validateFilePath('docs/readme.txt'), /files\.invalid_path/);
assert.throws(() => validateFilePath('/docs/../secret'), /files\.invalid_path/);
assert.throws(
  () => validateFilePath('/docs/blocked\u007f.txt'),
  /files\.invalid_path/
);
assert.equal(validateMimeType('Image/SVG+XML'), 'image/svg+xml');
assert.throws(
  () => validateMimeType('text/plain\r\nx-injected: yes'),
  /files\.invalid_mime_type/
);

const file = {
  mimeType: 'image/png',
  size: 1n,
  sha256Hex: 'x',
  visibility: 'public',
};
const tx = { db: { file: { id: { find: () => file } } } };
const ctx = {
  withTx: <T>(read: (transaction: typeof tx) => T) => read(tx),
} as unknown as FilesHandlerCtx;
const request = new Request('/files?id=1', {
  headers: { 'if-none-match': '"x"' },
});
const cached = serveFile(ctx, request);
assert.equal(cached.status, 304);
assert.equal(cached.headers.get('cache-control'), 'public, no-cache');
file.visibility = 'owner';
assert.equal(serveFile(ctx, request).status, 403);
const authorized = serveFile(ctx, request, () => true);
assert.equal(authorized.status, 304);
assert.equal(authorized.headers.get('cache-control'), 'private, no-store');

const served = (mimeType: string) => responseHeaders({ ...file, mimeType });
assert.equal(served('image/png')['content-disposition'], undefined);
for (const mimeType of ['text/html', 'image/svg+xml', 'application/pdf']) {
  assert.equal(served(mimeType)['content-disposition'], 'attachment');
}
assert.equal(served('image/png')['x-content-type-options'], 'nosniff');
assert.equal(served('text/html')['content-security-policy'], 'sandbox');
