import type { ReducerModuleCtx } from './schema.js';

export function install(ctx: ReducerModuleCtx) {
  if (ctx.db.resendAdminIdentity.count() > 0n) return;
  ctx.db.resendAdminIdentity.insert({
    identity: ctx.sender,
    addedAt: ctx.timestamp,
  });
}
