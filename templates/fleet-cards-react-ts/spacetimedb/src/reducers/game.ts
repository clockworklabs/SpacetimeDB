import { SenderError } from 'spacetimedb/server';
import { currentGame } from '../game/board';
import { finishGame } from '../game/effects';
import { addSeat, deleteGame, startGame } from '../game/games';
import { startMove } from '../game/moves';
import * as turns from '../game/turns';
import spacetimedb from '../schema';
import { schedule, secondsFromNow } from '../timers/schedule';

const EPHEMERAL_CALL_MICROS = 50_000n;

export const onConnect = spacetimedb.clientConnected(ctx => {
  if (!ctx.connectionId) return;
  ctx.db.clientConnection.insert({
    connectionId: ctx.connectionId,
    connectedAt: ctx.timestamp,
    waitingGameId: undefined,
    waitingSince: undefined,
  });
});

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

  if (ctx.connectionId) {
    const session = ctx.db.clientConnection.connectionId.find(ctx.connectionId);
    if (session) {
      ctx.db.clientConnection.connectionId.update({
        ...session,
        waitingGameId: created.id,
        waitingSince: ctx.timestamp,
      });
    }
  }
});

export const onDisconnect = spacetimedb.clientDisconnected(ctx => {
  if (!ctx.connectionId) return;
  const session = ctx.db.clientConnection.connectionId.find(ctx.connectionId);
  ctx.db.clientConnection.connectionId.delete(ctx.connectionId);
  if (!session?.waitingGameId || !session.waitingSince) return;

  // HTTP reducer calls (`spacetime call find_game`) run connect -> call -> disconnect
  // back-to-back on an ephemeral connectionId; leave those waiting games open.
  const beforeCall =
    session.waitingSince.microsSinceUnixEpoch -
    session.connectedAt.microsSinceUnixEpoch;
  const afterCall =
    ctx.timestamp.microsSinceUnixEpoch -
    session.waitingSince.microsSinceUnixEpoch;
  if (beforeCall < EPHEMERAL_CALL_MICROS && afterCall < EPHEMERAL_CALL_MICROS) {
    return;
  }

  const waiting = ctx.db.game.id.find(session.waitingGameId);
  if (waiting?.phase.tag === 'Waiting') {
    deleteGame(ctx, waiting.id);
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
