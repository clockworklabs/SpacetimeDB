import { fail, record, seconds, text, whole } from './parse';
import type { Rules } from '../schema';
import type { Kind } from './types';

export type RulesFile = Omit<Rules, 'id'>;

export const rules: Kind = {
  clear: ctx => ctx.db.rules.clear(),
  load(ctx, _key, value) {
    if (ctx.db.rules.id.find(0)) fail('there can be one rules file');
    const file = record(value, 'rules');
    ctx.db.rules.insert({
      id: 0,
      deck: text(file.deck, 'deck'),
      mothership_hull: whole(file.mothership_hull, 'mothership_hull', 1),
      max_energy: whole(file.max_energy, 'max_energy', 1),
      starting_hand: whole(file.starting_hand, 'starting_hand'),
      max_hand: whole(file.max_hand, 'max_hand', 1),
      slots: whole(file.slots, 'slots', 1),
      holo_one_in: whole(file.holo_one_in, 'holo_one_in', 1),
      max_missed_turns: whole(file.max_missed_turns, 'max_missed_turns', 1),
      turn_seconds: whole(file.turn_seconds, 'turn_seconds', 1, 65535),
      cleanup_seconds: whole(file.cleanup_seconds, 'cleanup_seconds', 0, 65535),
      bot_join_seconds: seconds(file.bot_join_seconds, 'bot_join_seconds'),
      bot_think_seconds: seconds(file.bot_think_seconds, 'bot_think_seconds'),
      bot_move_seconds: seconds(file.bot_move_seconds, 'bot_move_seconds'),
    });
  },
  check(ctx) {
    const row = ctx.db.rules.id.find(0);
    if (!row) fail('rules: missing');
    if (!ctx.db.deckDefinition.id.find(row.deck)) {
      fail(`rules: there is no deck ${row.deck}`);
    }
  },
};
