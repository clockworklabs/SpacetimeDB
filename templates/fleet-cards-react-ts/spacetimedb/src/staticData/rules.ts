import { DeckCode, nameOf } from '../codes';
import type { Rules } from '../schema';
import { code, fail, only, record, seconds, whole } from './parse';
import type { Kind } from './types';

export type RulesFile = Omit<Rules, 'id' | 'deck'> & { deck: DeckCode };

export const rules: Kind = {
  clear: ctx => ctx.db.rules.clear(),
  load(ctx, value) {
    if (ctx.db.rules.id.find(0)) fail('there can be one rules file');
    const file = record(value, 'rules');
    const row = {
      id: 0,
      deck: code(file.deck, 'deck', DeckCode, 65535),
      mothershipHull: whole(file.mothershipHull, 'mothershipHull', 1),
      maxEnergy: whole(file.maxEnergy, 'maxEnergy', 1),
      startingHand: whole(file.startingHand, 'startingHand'),
      maxHand: whole(file.maxHand, 'maxHand', 1),
      slots: whole(file.slots, 'slots', 1),
      holoOneIn: whole(file.holoOneIn, 'holoOneIn', 1),
      maxMissedTurns: whole(file.maxMissedTurns, 'maxMissedTurns', 1),
      turnSeconds: whole(file.turnSeconds, 'turnSeconds', 1, 65535),
      cleanupSeconds: whole(file.cleanupSeconds, 'cleanupSeconds', 0, 65535),
      botJoinSeconds: seconds(file.botJoinSeconds, 'botJoinSeconds'),
      botThinkSeconds: seconds(file.botThinkSeconds, 'botThinkSeconds'),
      botMoveSeconds: seconds(file.botMoveSeconds, 'botMoveSeconds'),
    };
    only(
      file,
      'rules',
      Object.keys(row).filter(key => key !== 'id')
    );
    ctx.db.rules.insert(row);
  },
  check(ctx) {
    const row = ctx.db.rules.id.find(0);
    if (!row) fail('rules: missing');
    if (!ctx.db.deckDefinition.id.find(row.deck)) {
      fail(`rules: there is no deck ${nameOf(DeckCode, row.deck)}`);
    }
  },
};
