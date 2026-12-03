import { t } from 'spacetimedb/server';
import * as moves from '../game/moves';
import spacetimedb from '../schema';

export const playCard = spacetimedb.reducer(
  { cardId: t.u64(), slot: t.u8() },
  (ctx, { cardId, slot }) => {
    const { me } = moves.startMove(ctx);
    moves.playCard(ctx, me, cardId, slot);
  }
);

export const castSpell = spacetimedb.reducer(
  { cardId: t.u64(), targetShipId: t.u64().optional() },
  (ctx, { cardId, targetShipId }) => {
    const { me } = moves.startMove(ctx);
    moves.castSpell(ctx, me, cardId, targetShipId);
  }
);

export const attack = spacetimedb.reducer(
  { shipId: t.u64(), targetShipId: t.u64().optional() },
  (ctx, { shipId, targetShipId }) => {
    const { me } = moves.startMove(ctx);
    moves.resolveAttack(ctx, me, shipId, targetShipId);
  }
);
