import { SenderError } from 'spacetimedb/server';
import { rulesOf, seatOf } from '../game/board';
import { playBotMove } from '../game/bot';
import { finishGame } from '../game/effects';
import { addSeat, deleteGame, startGame } from '../game/games';
import { endTurn } from '../game/turns';
import spacetimedb, {
  gameTimer,
  type Ctx,
  type Game,
  type TimerKindTag,
} from '../schema';

type Timer = (ctx: Ctx, gameRow: Game, turn: number) => void;

const TIMERS: Record<TimerKindTag, Timer> = {
  BotJoin(ctx, gameRow) {
    if (gameRow.phase.tag !== 'Waiting') return;
    addSeat(ctx, gameRow.id, 1, ctx.databaseIdentity, 'Fleet AI', true);
    startGame(ctx, gameRow);
  },
  BotTurn(ctx, gameRow, turn) {
    if (gameRow.phase.tag !== 'Playing' || gameRow.turn !== turn) return;
    playBotMove(ctx, gameRow);
  },
  TurnTimeout(ctx, gameRow, turn) {
    if (gameRow.phase.tag !== 'Playing' || gameRow.turn !== turn) return;
    const active = seatOf(ctx, gameRow.id, gameRow.activeSeat);
    const missed = active.missedTurns + 1;
    ctx.db.seat.id.update({ ...active, missedTurns: missed });
    if (missed >= rulesOf(ctx).maxMissedTurns) {
      finishGame(ctx, gameRow.id, 1 - active.seatIndex);
    } else {
      endTurn(ctx, gameRow.id);
    }
  },
  Cleanup(ctx, gameRow) {
    if (gameRow.phase.tag === 'Finished') deleteGame(ctx, gameRow.id);
  },
};

export const runTimer = spacetimedb.reducer(
  { onSchedule: gameTimer },
  { arg: gameTimer.rowType },
  (ctx, { arg }) => {
    if (!ctx.sender.isEqual(ctx.databaseIdentity)) {
      throw new SenderError('Timers can only be run by the scheduler');
    }
    const gameRow = ctx.db.game.id.find(arg.gameId);
    if (gameRow) TIMERS[arg.kind.tag](ctx, gameRow, arg.turn);
  }
);
