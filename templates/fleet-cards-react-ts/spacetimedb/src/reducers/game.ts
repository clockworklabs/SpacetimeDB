import { SenderError } from 'spacetimedb/server';
import { currentGame } from '../game/board';
import { finishGame } from '../game/effects';
import { addSeat, deleteGame, startGame } from '../game/games';
import { startMove } from '../game/moves';
import * as turns from '../game/turns';
import spacetimedb from '../schema';
import { schedule, secondsFromNow } from '../timers/schedule';

export const findGame = spacetimedb.reducer(ctx => {
  const me = ctx.db.player.identity.find(ctx.sender);
  if (!me) throw new SenderError('Choose a name first');
  const rules = ctx.db.rules.id.find(0);
  if (!rules) throw new SenderError('Game data is not uploaded yet');
  if (currentGame(ctx)) throw new SenderError('You are already in a game');

  for (const waiting of ctx.db.game.phase.filter({ tag: 'Waiting' })) {
    addSeat(ctx, waiting.id, 1, ctx.sender, me.name, false);
    startGame(ctx, waiting);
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
  addSeat(ctx, created.id, 0, ctx.sender, me.name, false);
  schedule(ctx, created.id, 0, 'BotJoin', rules.botJoinSeconds);
});

// Nobody should be matched with a player who has left.
export const onDisconnect = spacetimedb.clientDisconnected(ctx => {
  const current = currentGame(ctx);
  if (current?.gameRow.phase.tag === 'Waiting') {
    deleteGame(ctx, current.gameRow.id);
  }
});

export const endTurn = spacetimedb.reducer(ctx => {
  const { gameRow } = startMove(ctx);
  turns.endTurn(ctx, gameRow.id);
});

export const concede = spacetimedb.reducer(ctx => {
  const current = currentGame(ctx);
  if (!current) throw new SenderError('You are not in a game');
  const { seatRow, gameRow } = current;
  if (gameRow.phase.tag === 'Playing') {
    finishGame(ctx, gameRow.id, 1 - seatRow.seatIndex);
  } else {
    deleteGame(ctx, gameRow.id);
  }
});
