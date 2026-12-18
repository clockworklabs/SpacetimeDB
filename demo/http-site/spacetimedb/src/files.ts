import { sha256 } from '@noble/hashes/sha2.js';
import { bytesToHex } from '@noble/hashes/utils.js';
import { SenderError, SyncResponse, t } from 'spacetimedb/server';
import { etagMatches, rel, requestQuery, textResponse } from './http';
import { requireOwner } from './owner';
import { ROUTES } from './routes';
import spacetimedb, { siteHandler, type SiteTx } from './schema';

const FILE_BYTES_MAX = 4_000_000;
const PATH_MAX = 512;
const VERSION_CHARS = 16;
const CONTENT_TYPE = /^[a-z0-9.+-]+\/[a-z0-9.+-]+(; charset=utf-8)?$/;

const ASSET_PATHS = {
  css: '/css/site.css',
  js: '/js/app.js',
  logo: '/img/logo.svg',
} as const;

type VersionedFile = { path: string; etag: string };

export type SiteAssets = { [K in keyof typeof ASSET_PATHS]?: VersionedFile };

function isValidPath(path: string) {
  const segments = path.split('/').slice(1);

  return (
    path.startsWith('/') &&
    path.length <= PATH_MAX &&
    /^[!-~]+$/.test(path) &&
    segments.every(
      segment => segment !== '' && segment !== '.' && segment !== '..'
    )
  );
}

export const putFile = spacetimedb.reducer(
  { path: t.string(), contentType: t.string(), bytes: t.byteArray() },
  (ctx, { path, contentType, bytes }) => {
    requireOwner(ctx);

    if (!isValidPath(path)) {
      throw new SenderError(`invalid path: ${path}`);
    }

    if (!CONTENT_TYPE.test(contentType)) {
      throw new SenderError(`invalid content type: ${contentType}`);
    }

    if (bytes.length > FILE_BYTES_MAX) {
      throw new SenderError(
        `file too large: ${bytes.length} > ${FILE_BYTES_MAX}`
      );
    }

    // replaces the file if it exists
    ctx.db.siteFile.path.delete(path);
    ctx.db.siteFileBlob.path.delete(path);

    ctx.db.siteFile.insert({
      path,
      contentType,
      size: bytes.length,
      etag: bytesToHex(sha256(bytes)),
      updatedAt: ctx.timestamp,
    });
    ctx.db.siteFileBlob.insert({ path, bytes });
  }
);

export const pruneFiles = spacetimedb.reducer(
  { keep: t.array(t.string()) },
  (ctx, { keep }) => {
    requireOwner(ctx);

    const kept = new Set(keep);
    const stale = Array.from(ctx.db.siteFile.iter()).filter(
      file => !kept.has(file.path)
    );

    stale.forEach(file => {
      ctx.db.siteFile.path.delete(file.path);
      ctx.db.siteFileBlob.path.delete(file.path);
    });
  }
);

const version = (etag: string) => etag.slice(0, VERSION_CHARS);

// the hash in the url is what makes immutable caching safe
export function fileUrl(from: string, file: VersionedFile) {
  return `${rel(from, ROUTES.files)}?path=${encodeURIComponent(file.path)}&v=${version(file.etag)}`;
}

// call inside the page transaction, so html and assets match mid deploy
export function findAssets(tx: SiteTx): SiteAssets {
  return {
    css: tx.db.siteFile.path.find(ASSET_PATHS.css) ?? undefined,
    js: tx.db.siteFile.path.find(ASSET_PATHS.js) ?? undefined,
    logo: tx.db.siteFile.path.find(ASSET_PATHS.logo) ?? undefined,
  };
}

export const fileServe = siteHandler((ctx, req) => {
  const query = requestQuery(req);
  const path = query?.get('path');

  if (!query || !path) {
    return textResponse(400, 'expected ?path=/some/file');
  }

  const isHead = req.method === 'HEAD';
  const ifNoneMatch = req.headers.get('if-none-match');

  const found = ctx.withTx(tx => {
    const file = tx.db.siteFile.path.find(path);

    if (!file) {
      return undefined;
    }

    const notModified = etagMatches(ifNoneMatch, `"${file.etag}"`);

    if (notModified || isHead) {
      return { file, notModified, bytes: null };
    }

    const blob = tx.db.siteFileBlob.path.find(path);

    return blob ? { file, notModified, bytes: blob.bytes } : undefined;
  });

  if (!found) {
    return textResponse(404, `no file at ${path}`);
  }

  const { file, notModified, bytes } = found;
  const headers = {
    etag: `"${file.etag}"`,
    'cache-control':
      query.get('v') === version(file.etag)
        ? 'public, max-age=31536000, immutable'
        : 'public, max-age=0, must-revalidate',
  };

  if (notModified) {
    return new SyncResponse(null, { status: 304, headers });
  }

  // keeps an uploaded svg from running script on the shared origin, as @spacetimedb/files does
  const documentPolicy: Record<string, string> = file.contentType.startsWith(
    'text/html'
  )
    ? {}
    : { 'content-security-policy': 'sandbox' };

  return new SyncResponse(bytes, {
    headers: {
      ...headers,
      ...documentPolicy,
      'content-type': file.contentType,
      'content-length': String(file.size),
      'x-content-type-options': 'nosniff',
    },
  });
});
