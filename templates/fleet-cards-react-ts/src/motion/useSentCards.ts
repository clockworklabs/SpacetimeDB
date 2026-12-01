import { useState, type RefObject } from 'react';
import type * as Types from '../module_bindings/types';
import { useLater, type Box } from './animate';
import type { Showing } from './usePlays';

// How long one of your own cards is given to fly to its result and fade,
// counting a moment it may have to wait for an attack of yours to land.
const SEND_OFF_MS = 1000;

// The cards you have played that are still to be seen off, and where on the
// screen each was when you played it. A card stays out of the hand from the
// moment you play it, and is drawn where it was instead.
//
// `send` takes a card and the server's answer to playing it. A card the
// server refuses goes back into the hand. `showing` is what usePlays is
// showing, and `playOf` finds a sent card's row in it.
export function useSentCards(
  board: RefObject<HTMLElement>,
  showing: Showing[]
) {
  const [sent, setSent] = useState<
    { card: Types.HandCard; from: Box; accepted: boolean }[]
  >([]);
  const later = useLater();

  const send = (card: Types.HandCard, answer: Promise<boolean>) => {
    // The card you were carrying, or else the card in your hand.
    const from = (
      board.current?.querySelector('.dragged-card') ??
      board.current?.querySelector(`[data-slide="card:${card.id}"] .hand-card`)
    )?.getBoundingClientRect();
    if (!from) return;
    setSent(all => [...all, { card, from, accepted: false }]);
    const forget = () =>
      setSent(all => all.filter(entry => entry.card.id !== card.id));
    void answer.then(ok => {
      if (!ok) return forget();
      setSent(all =>
        all.map(entry =>
          entry.card.id === card.id ? { ...entry, accepted: true } : entry
        )
      );
      // The card needs a moment more to fly to its result.
      later(forget, SEND_OFF_MS);
    });
  };

  // The row in `played` for one of the cards you sent. A row does not say
  // which card in your hand it was, but the server answers in the order
  // the cards were sent. So the cards it has accepted and your rows being
  // shown are paired off from the newest back: the last with the last.
  // Nothing is counted, so a row from elsewhere, such as a second tab, can
  // put the pairing out for a moment but never for good.
  const playOf = (card: Types.HandCard) => {
    const mine = showing.filter(entry => entry.mine);
    const acceptedCards = sent.filter(entry => entry.accepted);
    const fromEnd =
      acceptedCards.length -
      acceptedCards.findIndex(entry => entry.card.id === card.id);
    return fromEnd > acceptedCards.length
      ? undefined
      : mine[mine.length - fromEnd];
  };

  return { sent, send, playOf };
}
