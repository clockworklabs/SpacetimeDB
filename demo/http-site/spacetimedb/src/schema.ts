import {
  schema,
  table,
  t,
  type HandlerContext,
  type InferSchema,
  type ReducerCtx,
  type Request,
  type SyncResponse,
  type TransactionCtx,
} from 'spacetimedb/server';
import { guard } from './http';

const postOptions = { name: 'post', public: true } as const;
const commentOptions = { name: 'comment', public: true } as const;
const siteFileOptions = { name: 'site_file' } as const;
const siteFileBlobOptions = { name: 'site_file_blob' } as const;
const siteOwnerOptions = { name: 'site_owner' } as const;

export const post = table(postOptions, {
  slug: t.string().primaryKey(),
  title: t.string(),
  body: t.string(),
  publishedAt: t.timestamp(),
});

export const comment = table(commentOptions, {
  id: t.u64().primaryKey().autoInc(),
  postSlug: t.string().index('btree'),
  name: t.string(),
  message: t.string(),
  createdAt: t.timestamp(),
});

export const siteFile = table(siteFileOptions, {
  path: t.string().primaryKey(),
  contentType: t.string(),
  size: t.u32(),
  etag: t.string(),
  updatedAt: t.timestamp(),
});

// separate table so HEAD and 304 never load the bytes
export const siteFileBlob = table(siteFileBlobOptions, {
  path: t.string().primaryKey(),
  bytes: t.byteArray(),
});

// single row, whoever published the database
export const siteOwner = table(siteOwnerOptions, {
  singleton: t.bool().primaryKey(),
  identity: t.identity(),
});

const tables = { post, comment, siteFile, siteFileBlob, siteOwner };

// the tables the database view lists
export const catalog = [
  { accessor: 'post', options: postOptions, table: post },
  { accessor: 'comment', options: commentOptions, table: comment },
  { accessor: 'siteFile', options: siteFileOptions, table: siteFile },
  {
    accessor: 'siteFileBlob',
    options: siteFileBlobOptions,
    table: siteFileBlob,
  },
  { accessor: 'siteOwner', options: siteOwnerOptions, table: siteOwner },
] as const;

const spacetimedb = schema(tables);

export default spacetimedb;

type SiteSchema = InferSchema<typeof spacetimedb>;

export type SiteReducerCtx = ReducerCtx<SiteSchema>;
export type SiteHandlerCtx = HandlerContext<SiteSchema>;
export type SiteTx = TransactionCtx<SiteSchema>;

// every handler goes through guard
export const siteHandler = (
  handle: (ctx: SiteHandlerCtx, req: Request) => SyncResponse
) => spacetimedb.httpHandler(guard(handle));
