import { SenderError, t } from 'spacetimedb/server';
import spacetimedb, { type Ctx } from '../schema';
import { KINDS } from '../staticData';

const StagedFile = t.object('StagedFile', {
  kind: t.string(),
  key: t.string(),
  json: t.string(),
});

function requireAdmin(ctx: Ctx) {
  if (!ctx.db.admin.identity.find(ctx.sender)) {
    throw new SenderError('Only an admin can upload game data');
  }
}

export const init = spacetimedb.init(ctx => {
  ctx.db.admin.insert({ identity: ctx.sender });
});

export const clear_staged_data = spacetimedb.reducer(ctx => {
  requireAdmin(ctx);
  ctx.db.stagedData.clear();
});

export const stage_data = spacetimedb.reducer(
  { files: t.array(StagedFile) },
  (ctx, { files }) => {
    requireAdmin(ctx);
    for (const file of files) ctx.db.stagedData.insert({ id: 0n, ...file });
  }
);

// Replaces all game data at once, or changes nothing.
export const commit_staged_data = spacetimedb.reducer(ctx => {
  requireAdmin(ctx);
  for (const file of ctx.db.stagedData.iter()) {
    if (!KINDS[file.kind]) {
      throw new SenderError(`${file.kind}/${file.key}: unknown kind`);
    }
  }
  for (const kind of Object.values(KINDS)) kind.clear(ctx);
  for (const [name, kind] of Object.entries(KINDS)) {
    for (const file of ctx.db.stagedData.kind.filter(name)) {
      try {
        kind.load(ctx, file.key, JSON.parse(file.json));
      } catch (error) {
        const message = error instanceof Error ? error.message : error;
        throw new SenderError(`${name}/${file.key}: ${message}`);
      }
    }
  }
  for (const kind of Object.values(KINDS)) kind.check?.(ctx);
  ctx.db.stagedData.clear();
});
