import { SenderError } from 'spacetimedb/server';
import spacetimedb, { type SiteReducerCtx } from './schema';

export const init = spacetimedb.init(ctx => {
  ctx.db.siteOwner.insert({ singleton: true, identity: ctx.sender });
});

export function requireOwner(ctx: SiteReducerCtx) {
  const owner = ctx.db.siteOwner.singleton.find(true);

  if (!owner || !owner.identity.isEqual(ctx.sender)) {
    throw new SenderError('only the site owner can deploy');
  }
}
