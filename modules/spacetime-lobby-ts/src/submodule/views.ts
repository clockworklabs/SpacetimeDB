import {
  Range,
  type ArrayBuilder,
  type Infer,
  type ViewCtx,
  type ViewExport,
} from 'spacetimedb/server';
import {
  RoomStatus,
  TicketStatus,
  lobbyMatchResult,
  lobbyQueueTicket,
  lobbyRoom,
  lobbyRoomSeat,
  queueSummaryRow,
  rankedRatingRow,
  spacetimedb,
  t,
  type ViewModuleCtx,
} from './schema.js';
import { isAdmin, take } from './operations.js';

const MAX_SUMMARY_ROWS = 5000;
const MAX_VIEW_ROWS = 500;

function subjectForSender(ctx: ViewModuleCtx): string {
  return ctx.sender.toHexString();
}

function newestFirst<T extends { createdAt: { microsSinceUnixEpoch: bigint } }>(
  rows: T[]
): T[] {
  return rows.sort((a, b) => {
    const av = a.createdAt.microsSinceUnixEpoch;
    const bv = b.createdAt.microsSinceUnixEpoch;
    return av < bv ? 1 : av > bv ? -1 : 0;
  });
}

function selectTopRows<T>(
  rows: Iterable<T>,
  limit: number,
  compare: (a: T, b: T) => number
): T[] {
  const selected: T[] = [];
  for (const row of rows) {
    let low = 0;
    let high = selected.length;
    while (low < high) {
      const mid = (low + high) >>> 1;
      if (compare(row, selected[mid]!) < 0) high = mid;
      else low = mid + 1;
    }
    if (low >= limit) continue;
    selected.splice(low, 0, row);
    if (selected.length > limit) selected.pop();
  }
  return selected;
}

function newestRowsBy<T>(
  rows: Iterable<T>,
  limit: number,
  timestamp: (row: T) => bigint
): T[] {
  return selectTopRows(rows, limit, (a, b) => {
    const av = timestamp(a);
    const bv = timestamp(b);
    return av < bv ? 1 : av > bv ? -1 : 0;
  });
}

function newestRows<T extends { createdAt: { microsSinceUnixEpoch: bigint } }>(
  rows: Iterable<T>,
  limit: number
): T[] {
  return newestRowsBy(rows, limit, row => row.createdAt.microsSinceUnixEpoch);
}

const myLobbyTicketsResult: ArrayBuilder<typeof lobbyQueueTicket.rowType> =
  t.array(lobbyQueueTicket.rowType);
export const myLobbyTickets: ViewExport<
  (
    ctx: ViewCtx<typeof spacetimedb.schemaType>
  ) => Infer<typeof myLobbyTicketsResult>
> = spacetimedb.view(
  { name: 'my_lobby_tickets', public: true },
  myLobbyTicketsResult,
  ctx =>
    newestRows(
      ctx.db.lobbyQueueTicket.bySubject.filter(subjectForSender(ctx)),
      MAX_VIEW_ROWS
    )
);

const myLobbyRatingsResult: ArrayBuilder<typeof rankedRatingRow> =
  t.array(rankedRatingRow);
export const myLobbyRatings: ViewExport<
  (
    ctx: ViewCtx<typeof spacetimedb.schemaType>
  ) => Infer<typeof myLobbyRatingsResult>
> = spacetimedb.view(
  { name: 'my_lobby_ratings', public: true },
  myLobbyRatingsResult,
  ctx =>
    selectTopRows(
      ctx.db.lobbySubjectRating.bySubject.filter(subjectForSender(ctx)),
      MAX_VIEW_ROWS,
      (a, b) => a.pool.localeCompare(b.pool)
    ).map(row => ({
      pool: row.pool,
      subject: row.subject,
      rating: row.rating,
      wins: row.wins,
      losses: row.losses,
      draws: row.draws,
      matches: row.matches,
    }))
);

const myLobbyRoomSeatsResult: ArrayBuilder<typeof lobbyRoomSeat.rowType> =
  t.array(lobbyRoomSeat.rowType);
export const myLobbyRoomSeats: ViewExport<
  (
    ctx: ViewCtx<typeof spacetimedb.schemaType>
  ) => Infer<typeof myLobbyRoomSeatsResult>
> = spacetimedb.view(
  { name: 'my_lobby_room_seats', public: true },
  myLobbyRoomSeatsResult,
  ctx =>
    newestRowsBy(
      ctx.db.lobbyRoomSeat.bySubject.filter(subjectForSender(ctx)),
      MAX_VIEW_ROWS,
      row => row.updatedAt.microsSinceUnixEpoch
    )
);

const myLobbyRoomsResult: ArrayBuilder<typeof lobbyRoom.rowType> = t.array(
  lobbyRoom.rowType
);
export const myLobbyRooms: ViewExport<
  (
    ctx: ViewCtx<typeof spacetimedb.schemaType>
  ) => Infer<typeof myLobbyRoomsResult>
> = spacetimedb.view(
  { name: 'my_lobby_rooms', public: true },
  myLobbyRoomsResult,
  ctx => {
    const subject = subjectForSender(ctx);
    const seen = new Set<string>();
    const rooms = [];
    for (const seat of newestRowsBy(
      ctx.db.lobbyRoomSeat.bySubject.filter(subject),
      MAX_VIEW_ROWS,
      row => row.updatedAt.microsSinceUnixEpoch
    )) {
      const key = seat.roomId.toString();
      if (seen.has(key)) continue;
      seen.add(key);
      const room = ctx.db.lobbyRoom.roomId.find(seat.roomId);
      if (room) rooms.push(room);
    }
    return newestFirst(rooms);
  }
);

const lobbyQueueSummaryResult: ArrayBuilder<typeof queueSummaryRow> =
  t.array(queueSummaryRow);
export const lobbyQueueSummary: ViewExport<
  (
    ctx: ViewCtx<typeof spacetimedb.schemaType>
  ) => Infer<typeof lobbyQueueSummaryResult>
> = spacetimedb.view(
  { name: 'lobby_queue_summary', public: true },
  lobbyQueueSummaryResult,
  ctx => {
    type Counts = Omit<Infer<typeof queueSummaryRow>, 'partial'>;
    const summary = new Map<string, Counts>();
    let partial = false;
    function count(
      rows: Iterable<{ pool: string }>,
      field: 'queuedTickets' | 'readyRooms' | 'activeRooms'
    ) {
      let seen = 0;
      for (const { pool } of rows) {
        if (seen++ === MAX_SUMMARY_ROWS) {
          partial = true;
          break;
        }
        let row = summary.get(pool);
        if (!row) {
          row = { pool, queuedTickets: 0, readyRooms: 0, activeRooms: 0 };
          summary.set(pool, row);
        }
        row[field]++;
      }
    }
    count(
      ctx.db.lobbyQueueTicket.byStatus.filter(TicketStatus.Queued),
      'queuedTickets'
    );
    count(ctx.db.lobbyRoom.byStatus.filter(RoomStatus.Ready), 'readyRooms');
    count(ctx.db.lobbyRoom.byStatus.filter(RoomStatus.Active), 'activeRooms');
    return [...summary.values()]
      .map(row => ({ ...row, partial }))
      .sort((a, b) => a.pool.localeCompare(b.pool));
  }
);

const lobbyRankedLeaderboardResult: ArrayBuilder<typeof rankedRatingRow> =
  t.array(rankedRatingRow);
export const lobbyRankedLeaderboard: ViewExport<
  (
    ctx: ViewCtx<typeof spacetimedb.schemaType>
  ) => Infer<typeof lobbyRankedLeaderboardResult>
> = spacetimedb.view(
  { name: 'lobby_ranked_leaderboard', public: true },
  lobbyRankedLeaderboardResult,
  ctx =>
    take(
      ctx.db.lobbySubjectRating.byLeaderboardOrder.filter(new Range()),
      500
    ).map(row => ({
      pool: row.pool,
      subject: row.subject,
      rating: row.rating,
      wins: row.wins,
      losses: row.losses,
      draws: row.draws,
      matches: row.matches,
    }))
);

const lobbyAdminTicketsResult: ArrayBuilder<typeof lobbyQueueTicket.rowType> =
  t.array(lobbyQueueTicket.rowType);
export const lobbyAdminTickets: ViewExport<
  (
    ctx: ViewCtx<typeof spacetimedb.schemaType>
  ) => Infer<typeof lobbyAdminTicketsResult>
> = spacetimedb.view(
  { name: 'lobby_admin_tickets', public: true },
  lobbyAdminTicketsResult,
  ctx =>
    isAdmin(ctx)
      ? newestRows(
          ctx.db.lobbyQueueTicket.byCreatedAt.filter(new Range()),
          MAX_VIEW_ROWS
        )
      : []
);

const lobbyAdminRoomsResult: ArrayBuilder<typeof lobbyRoom.rowType> = t.array(
  lobbyRoom.rowType
);
export const lobbyAdminRooms: ViewExport<
  (
    ctx: ViewCtx<typeof spacetimedb.schemaType>
  ) => Infer<typeof lobbyAdminRoomsResult>
> = spacetimedb.view(
  { name: 'lobby_admin_rooms', public: true },
  lobbyAdminRoomsResult,
  ctx =>
    isAdmin(ctx)
      ? newestRows(
          ctx.db.lobbyRoom.byCreatedAt.filter(new Range()),
          MAX_VIEW_ROWS
        )
      : []
);

const lobbyAdminRoomSeatsResult: ArrayBuilder<typeof lobbyRoomSeat.rowType> =
  t.array(lobbyRoomSeat.rowType);
export const lobbyAdminRoomSeats: ViewExport<
  (
    ctx: ViewCtx<typeof spacetimedb.schemaType>
  ) => Infer<typeof lobbyAdminRoomSeatsResult>
> = spacetimedb.view(
  { name: 'lobby_admin_room_seats', public: true },
  lobbyAdminRoomSeatsResult,
  ctx => (isAdmin(ctx) ? take(ctx.db.lobbyRoomSeat.iter(), 1000) : [])
);

const lobbyAdminMatchResultsResult: ArrayBuilder<
  typeof lobbyMatchResult.rowType
> = t.array(lobbyMatchResult.rowType);
export const lobbyAdminMatchResults: ViewExport<
  (
    ctx: ViewCtx<typeof spacetimedb.schemaType>
  ) => Infer<typeof lobbyAdminMatchResultsResult>
> = spacetimedb.view(
  { name: 'lobby_admin_match_results', public: true },
  lobbyAdminMatchResultsResult,
  ctx =>
    isAdmin(ctx)
      ? selectTopRows(
          ctx.db.lobbyMatchResult.byReportedAt.filter(new Range()),
          500,
          (a, b) => {
            const av = a.reportedAt.microsSinceUnixEpoch;
            const bv = b.reportedAt.microsSinceUnixEpoch;
            return av < bv ? 1 : av > bv ? -1 : 0;
          }
        )
      : []
);
