import { SenderError } from 'spacetimedb/server';
import { schedule, secondsFromNow } from '../game/board';
import { finishGame } from '../game/effects';
import { startMove } from '../game/moves';
import { addSeat, deleteGame, endTurn, startGame } from '../game/turns';
import spacetimedb from '../schema';

export const find_game = spacetimedb.reducer(ctx => {
  const me = ctx.db.player.identity.find(ctx.sender);
  if (!me) throw new SenderError('Choose a name first');
  const rules = ctx.db.rules.id.find(0);
  if (!rules) throw new SenderError('Game data is not uploaded yet');

  for (const seatRow of ctx.db.seat.identity.filter(ctx.sender)) {
    const gameRow = ctx.db.game.id.find(seatRow.game_id);
    if (gameRow && gameRow.phase.tag !== 'Finished') {
      throw new SenderError('You are already in a game');
    }
  }

  for (const waiting of ctx.db.game.phase.filter({ tag: 'Waiting' })) {
    addSeat(ctx, waiting.id, 1, ctx.sender, me.name, false);
    startGame(ctx, waiting);
    return;
  }

  const created = ctx.db.game.insert({
    id: 0n,
    phase: { tag: 'Waiting' },
    active_seat: 0,
    turn: 0,
    deadline: secondsFromNow(ctx, rules.bot_join_seconds),
    winner_seat: undefined,
  });
  addSeat(ctx, created.id, 0, ctx.sender, me.name, false);
  schedule(ctx, created.id, 0, 'BotJoin', rules.bot_join_seconds);
});

export const end_turn = spacetimedb.reducer(ctx => {
  const { gameRow } = startMove(ctx);
  endTurn(ctx, gameRow.id);
});

export const concede = spacetimedb.reducer(ctx => {
  for (const seatRow of ctx.db.seat.identity.filter(ctx.sender)) {
    const gameRow = ctx.db.game.id.find(seatRow.game_id);
    if (gameRow?.phase.tag === 'Playing') {
      finishGame(ctx, gameRow.id, 1 - seatRow.seat_index);
      return;
    }
    if (gameRow?.phase.tag === 'Waiting') {
      deleteGame(ctx, gameRow.id);
      return;
    }
  }
  throw new SenderError('You are not in a game');
});
