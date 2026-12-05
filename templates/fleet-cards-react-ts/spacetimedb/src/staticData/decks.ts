import { CardCode, DeckCode, nameOf } from '../codes';
import { code, fail, list, only, record, whole } from './parse';
import type { Kind } from './types';

export type DeckFile = {
  id: DeckCode;
  cards: { card: CardCode; copies: number }[];
};

export const decks: Kind = {
  clear: ctx => ctx.db.deckDefinition.clear(),
  load(ctx, value) {
    const file = only(record(value, 'deck'), 'deck', ['id', 'cards']);
    const id = code(file.id, 'id', DeckCode, 65535);
    if (ctx.db.deckDefinition.id.find(id)) {
      fail(`id ${nameOf(DeckCode, id)} is also used by another deck`);
    }
    const cards = list(file.cards, 'cards').map((value, i) => {
      const name = `cards[${i}]`;
      const row = only(record(value, name), name, ['card', 'copies']);
      const definitionId = code(row.card, `${name}.card`, CardCode, 65535);
      if (!ctx.db.cardDefinition.id.find(definitionId)) {
        fail(`${name}: there is no card ${nameOf(CardCode, definitionId)}`);
      }
      return { definitionId, copies: whole(row.copies, `${name}.copies`, 1) };
    });
    const ids = cards.map(card => card.definitionId);
    const twice = ids.find((card, i) => ids.indexOf(card) !== i);
    if (twice) fail(`card ${nameOf(CardCode, twice)} is listed twice`);
    const size = cards.reduce((sum, card) => sum + card.copies, 0);
    // seat.deckCount is a u8.
    whole(size, 'the deck size', 1, 255);
    ctx.db.deckDefinition.insert({ id, cards });
  },
};
