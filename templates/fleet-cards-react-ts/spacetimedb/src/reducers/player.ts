import { SenderError, t } from 'spacetimedb/server';
import spacetimedb from '../schema';

export const set_name = spacetimedb.reducer(
  { name: t.string() },
  (ctx, { name }) => {
    const trimmed = name.trim();
    if (trimmed.length === 0 || trimmed.length > 20) {
      throw new SenderError('Names must be between 1 and 20 characters');
    }
    const existing = ctx.db.player.identity.find(ctx.sender);
    if (existing) ctx.db.player.identity.update({ ...existing, name: trimmed });
    else ctx.db.player.insert({ identity: ctx.sender, name: trimmed });
  }
);
