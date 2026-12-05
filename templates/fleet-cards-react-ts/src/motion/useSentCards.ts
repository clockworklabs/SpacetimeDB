import { useState, type RefObject } from 'react';
import type * as Types from '../module_bindings/types';
import type { Box } from './animate';

export function useSentCards(board: RefObject<HTMLElement>) {
  const [sent, setSent] = useState<{ card: Types.HandCard; from: Box }[]>([]);

  const forget = (cardId: bigint) =>
    setSent(all => all.filter(entry => entry.card.id !== cardId));

  const send = (card: Types.HandCard, answer: Promise<boolean>) => {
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
