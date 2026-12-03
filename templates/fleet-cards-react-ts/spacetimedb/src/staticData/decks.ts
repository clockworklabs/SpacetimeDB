import { fail, record, whole } from './parse';
import type { Kind } from './types';

// Card id to copies.
export type DeckFile = Record<string, number>;

export const decks: Kind = {
  clear: ctx => ctx.db.deckDefinition.clear(),
  load(ctx, id, value) {
    const cards = Object.entries(record(value, 'deck')).map(
      ([card_id, copies]) => {
        if (!ctx.db.cardDefinition.id.find(card_id)) {
          fail(`there is no card ${card_id}`);
        }
        return { card_id, copies: whole(copies, card_id, 1) };
      }
    );
    const size = cards.reduce((sum, card) => sum + card.copies, 0);
    whole(size, 'the deck size', 1);
    ctx.db.deckDefinition.insert({ id, cards });
  },
};
