import { Range, SenderError } from 'spacetimedb/server';
import { ago } from '../board/access';
import { deleteBoard, touchBoard } from '../board/boards';
import { leavePresence } from '../board/presence';
import {
  BOARD_ROWS_PER_SWEEP,
  IMAGE_BYTES_PER_SWEEP,
  IDLE_TIME,
  PLAYER_IDLE_TIME,
  PLAYERS_PER_SWEEP,
  TABS_PER_SWEEP,
} from '../limits';
import spacetimedb, { sweepTimer, type Ctx, type Player } from '../schema';

const before = <T>(value: T) =>
  new Range<T>({ tag: 'unbounded' }, { tag: 'excluded', value });

/** Frees selections of idle tabs and forgets tabs that didn't rejoin. */
const sweepTabs = (ctx: Ctx) => {
  // Counts only tabs with work, so open idle tabs can't hold back the rest.
  const release: bigint[] = [];
  const forget: bigint[] = [];
  const idle = before(ago(ctx, IDLE_TIME));
  for (const tab of ctx.db.presencePrivate.lastActive.filter(idle)) {
    if (release.length + forget.length >= TABS_PER_SWEEP) break;
    const id = tab.presenceId;
    if (!ctx.db.presence.id.find(id)) forget.push(id);
    else if (!ctx.db.selection.presenceId.filter(id).next().done)
      release.push(id);
  }
  release.forEach(id => ctx.db.selection.presenceId.delete(id));
  forget.forEach(id => leavePresence(ctx, id));
};

/** Deletes expired boards nobody is on, and puts off the rest. */
const sweepBoards = (ctx: Ctx) => {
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
const sweepPlayers = (ctx: Ctx) => {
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

export const sweep = spacetimedb.reducer(
  { onSchedule: sweepTimer },
  { timer: sweepTimer.rowType },
  ctx => {
    if (!ctx.senderAuth.isInternal) {
      throw new SenderError('Only the scheduler runs the sweep');
    }
    sweepTabs(ctx);
    sweepBoards(ctx);
    sweepPlayers(ctx);
  }
);
