import { useState, type RefObject } from 'react';
import type * as Types from '../module_bindings/types';
import type { Box } from './animate';

// The cards you have played that are still to be seen off, and where on the
// screen each was when you played it. A card stays out of the hand from the
// moment you play it, and is drawn where it was instead.
//
// `send` takes a card and the server's answer to playing it. A card the
// server refuses goes back into the hand. `forget` is for a card that has
// been seen off.
export function useSentCards(board: RefObject<HTMLElement>) {
  const [sent, setSent] = useState<{ card: Types.HandCard; from: Box }[]>([]);

  const forget = (cardId: bigint) =>
    setSent(all => all.filter(entry => entry.card.id !== cardId));

  const send = (card: Types.HandCard, answer: Promise<boolean>) => {
    // The card you were carrying, or else the card in your hand.
    const from = (
      board.current?.querySelector('.dragged-card') ??
      board.current?.querySelector(`[data-slide="card:${card.id}"] .hand-card`)
    )?.getBoundingClientRect();
    if (!from) return;
    setSent(all => [...all, { card, from }]);
    void answer.then(ok => {
      if (!ok) forget(card.id);
    });
  };

  return { sent, send, forget };
}
