import * as auth from '@spacetimedb/auth/submodule';
import * as files from '@spacetimedb/files/submodule';
import * as presence from '@spacetimedb/presence/submodule';
import * as rateLimit from '@spacetimedb/rate-limit/submodule';
import { schema, type InferSchema } from 'spacetimedb/server';
import {
  attachment,
  chatUser,
  message,
  messageReaction,
  messageThread,
  room,
  roomMember,
  roomReadCursor,
  server,
  serverMember,
  threadMessage,
} from './model';

export const spacetimedb = schema({
  auth,
  files,
  rateLimit,
  presence,
  chatUser,
  server,
  serverMember,
  room,
  roomMember,
  message,
  messageReaction,
  messageThread,
  threadMessage,
  attachment,
  roomReadCursor,
});

export type DbSchema = InferSchema<typeof spacetimedb>;
