import { Range } from 'spacetimedb/server';
import {
  BOARD_ROWS_PER_SWEEP,
  IMAGE_BYTES_PER_SWEEP,
  IDLE_TIME,
  PLAYER_IDLE_TIME,
  PLAYERS_PER_SWEEP,
  TABS_PER_SWEEP,
} from '../limits';
import type { Ctx, Player, PresencePrivate } from '../schema';
import { ago } from './access';
import { deleteBoard, touchBoard } from './boards';
import { leavePresence } from './presence';

const before = <T>(value: T) =>
  new Range<T>({ tag: 'unbounded' }, { tag: 'excluded', value });

/**
 * Frees selections of idle tabs and forgets tabs that didn't rejoin. Open idle
 * tabs with nothing selected go to the back of the line.
 */
export const sweepTabs = (ctx: Ctx) => {
  const tabs: PresencePrivate[] = [];
  const idle = before(ago(ctx, IDLE_TIME));
  for (const tab of ctx.db.presencePrivate.lastActive.filter(idle)) {
    if (tabs.length >= TABS_PER_SWEEP) break;
    tabs.push(tab);
  }
  for (const tab of tabs) {
    const id = tab.presenceId;
    if (!ctx.db.presence.id.find(id)) leavePresence(ctx, id);
    else if (!ctx.db.selection.presenceId.filter(id).next().done)
      ctx.db.selection.presenceId.delete(id);
    else
      ctx.db.presencePrivate.presenceId.update({
        ...tab,
        lastActive: ctx.timestamp,
      });
  }
};

/** Deletes expired boards nobody is on, and puts off the rest. */
export const sweepBoards = (ctx: Ctx) => {
  const unused: bigint[] = [];
  const inUse: bigint[] = [];
  let rows = 0;
  let bytes = 0;
  const due = before(ctx.timestamp);
  for (const usage of ctx.db.boardUsage.expiresAt.filter(due)) {
    if (rows >= BOARD_ROWS_PER_SWEEP || bytes >= IMAGE_BYTES_PER_SWEEP) break;
    if (ctx.db.presence.boardId.filter(usage.boardId).next().done) {
      unused.push(usage.boardId);
      rows += 1 + usage.items + usage.links + usage.images;
      bytes += usage.imageBytes;
    } else {
      inUse.push(usage.boardId);
      rows += 1;
    }
  }
  unused.forEach(boardId => deleteBoard(ctx, boardId));
  inUse.forEach(boardId => touchBoard(ctx, boardId));
};

/** Forgets names not seen for a while, but not those of tabs still around. */
export const sweepPlayers = (ctx: Ctx) => {
  const players: Player[] = [];
  const unseen = before(ago(ctx, PLAYER_IDLE_TIME));
  for (const player of ctx.db.player.lastSeen.filter(unseen)) {
    if (players.length >= PLAYERS_PER_SWEEP) break;
    players.push(player);
  }
  for (const player of players) {
    if (ctx.db.presencePrivate.identity.filter(player.identity).next().done)
      ctx.db.player.identity.delete(player.identity);
    else ctx.db.player.identity.update({ ...player, lastSeen: ctx.timestamp });
  }
};
