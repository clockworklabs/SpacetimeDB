import { Timestamp } from 'spacetimedb';
import { SenderError, t } from 'spacetimedb/server';
import { NAME_LENGTH } from '../limits';
import spacetimedb from '../schema';

export const setName = spacetimedb.reducer(
  { name: t.string() },
  (ctx, { name }) => {
    const trimmed = name.trim();
    if (trimmed.length === 0 || trimmed.length > NAME_LENGTH) {
      throw new SenderError(`Names are 1 to ${NAME_LENGTH} characters`);
    }
    const player = ctx.db.player.identity.find(ctx.sender);
    if (player) {
      ctx.db.player.identity.update({
        ...player,
        name: trimmed,
        lastSeen: ctx.timestamp,
      });
    } else {
      ctx.db.player.insert({
        identity: ctx.sender,
        name: trimmed,
        lastSeen: ctx.timestamp,
        lastBoardAt: Timestamp.UNIX_EPOCH,
      });
    }

    for (const mine of ctx.db.presencePrivate.identity.filter(ctx.sender)) {
      const row = ctx.db.presence.id.find(mine.presenceId);
      if (row) ctx.db.presence.id.update({ ...row, name: trimmed });
    }
  }
);
