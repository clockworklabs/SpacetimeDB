import { SenderError } from 'spacetimedb/server';
import { schedule, secondsFromNow } from '../game/board';
import { finishGame } from '../game/effects';
import { startMove } from '../game/moves';
import * as turns from '../game/turns';
import spacetimedb from '../schema';

export const findGame = spacetimedb.reducer(ctx => {
  const me = ctx.db.player.identity.find(ctx.sender);
  if (!me) throw new SenderError('Choose a name first');
  const rules = ctx.db.rules.id.find(0);
  if (!rules) throw new SenderError('Game data is not uploaded yet');

  for (const seatRow of ctx.db.seat.identity.filter(ctx.sender)) {
    const gameRow = ctx.db.game.id.find(seatRow.gameId);
    if (gameRow && gameRow.phase.tag !== 'Finished') {
      throw new SenderError('You are already in a game');
    }
  }

  for (const waiting of ctx.db.game.phase.filter({ tag: 'Waiting' })) {
    turns.addSeat(ctx, waiting.id, 1, ctx.sender, me.name, false);
    turns.startGame(ctx, waiting);
    return;
  }

  const created = ctx.db.game.insert({
    id: 0n,
    phase: { tag: 'Waiting' },
    activeSeat: 0,
    turn: 0,
    deadline: secondsFromNow(ctx, rules.botJoinSeconds),
    winnerSeat: undefined,
  });
  turns.addSeat(ctx, created.id, 0, ctx.sender, me.name, false);
  schedule(ctx, created.id, 0, 'BotJoin', rules.botJoinSeconds);
});

export const endTurn = spacetimedb.reducer(ctx => {
  const { gameRow } = startMove(ctx);
  turns.endTurn(ctx, gameRow.id);
});

export const concede = spacetimedb.reducer(ctx => {
  for (const seatRow of ctx.db.seat.identity.filter(ctx.sender)) {
    const gameRow = ctx.db.game.id.find(seatRow.gameId);
    if (gameRow?.phase.tag === 'Playing') {
      finishGame(ctx, gameRow.id, 1 - seatRow.seatIndex);
      return;
    }
    if (gameRow?.phase.tag === 'Waiting') {
      turns.deleteGame(ctx, gameRow.id);
      return;
    }
  }
  throw new SenderError('You are not in a game');
});
