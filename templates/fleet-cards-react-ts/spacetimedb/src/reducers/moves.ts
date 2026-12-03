import { t } from 'spacetimedb/server';
import { castSpell, playCard, resolveAttack, startMove } from '../game/moves';
import spacetimedb from '../schema';

export const play_card = spacetimedb.reducer(
  { card_id: t.u64(), slot: t.u8() },
  (ctx, { card_id, slot }) => {
    const { me } = startMove(ctx);
    playCard(ctx, me, card_id, slot);
  }
);

export const cast_spell = spacetimedb.reducer(
  { card_id: t.u64(), target_ship_id: t.u64().optional() },
  (ctx, { card_id, target_ship_id }) => {
    const { me } = startMove(ctx);
    castSpell(ctx, me, card_id, target_ship_id);
  }
);

export const attack = spacetimedb.reducer(
  { ship_id: t.u64(), target_ship_id: t.u64().optional() },
  (ctx, { ship_id, target_ship_id }) => {
    const { me } = startMove(ctx);
    resolveAttack(ctx, me, ship_id, target_ship_id);
  }
);
