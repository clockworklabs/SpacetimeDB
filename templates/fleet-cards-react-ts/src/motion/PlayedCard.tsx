import { useLayoutEffect, useRef } from 'react';
import { LooseCard, type CardLook } from '../board/Cards';
import {
  calm,
  centreOf,
  drawnAt,
  fireBolt,
  IMPACT_MS,
  type Box,
} from './animate';
import { play } from './sound';

export function PlayedCard({
  card,
  mine,
  at,
  resolved,
  aim,
  onGone,
}: {
  card: CardLook;
  mine: boolean;
  at?: Box;
  resolved: boolean;
  aim: () => Box[];
  onGone?: () => void;
}) {
  const element = useRef<HTMLSpanElement>(null);
  const type = card.type.tag;

  const lying = (): Box => {
    const { offsetLeft, offsetTop, offsetWidth, offsetHeight } =
      element.current!;
    return {
      left: offsetLeft,
      top: offsetTop,
      width: offsetWidth,
      height: offsetHeight,
    };
  };

  useLayoutEffect(() => {
    if (mine) return;
    const el = element.current!;
    const fan = el
      .closest('.board')
      ?.querySelector('.mothership.enemy .hand-fan')
      ?.getBoundingClientRect();
    const arrival =
      calm() || !fan || fan.width === 0
        ? el.animate([{ opacity: 0 }, {}], { duration: 160 })
        : el.animate([{ opacity: 0.5, transform: drawnAt(lying(), fan) }, {}], {
            duration: 300,
            easing: 'cubic-bezier(0.2, 0.9, 0.2, 1)',
          });
    return () => arrival.cancel();
  }, [mine]);

  const sentOff = useRef(false);
  useLayoutEffect(() => {
    if (!resolved || sentOff.current) return;
    sentOff.current = true;
    const el = element.current!;
    const targets = aim();
    if (type === 'Ship') play('whoosh');
    else if (card.harm) play('zap');
    if (type === 'Ship' && targets[0] && !calm()) {
      const ship = centreOf(targets[0]);
      const size = lying().width * 0.45;
      const landed = drawnAt(lying(), {
        left: ship.x - size / 2,
        top: ship.y - size / 2,
        width: size,
        height: size,
      });
      el.animate(
        [
          { opacity: 1, transform: landed, offset: 0.8 },
          { opacity: 0, transform: landed },
        ],
        {
          duration: IMPACT_MS / 0.8,
          easing: 'cubic-bezier(0.5, 0, 0.8, 0.5)',
          fill: 'forwards',
        }
      ).onfinish = () => onGone?.();
    } else {
      const layer = el.closest<HTMLElement>('.board');
      if (type !== 'Ship' && layer) {
        const tone = card.harm ? 'var(--red)' : 'var(--green)';
        for (const target of targets) {
          fireBolt(layer, el.getBoundingClientRect(), target, tone, card.harm);
        }
      }
      el.animate([{ opacity: 1, offset: 0.4 }, { opacity: 0 }], {
        duration: 450,
        fill: 'forwards',
      }).onfinish = () => onGone?.();
    }
  });

  return (
    <LooseCard
      card={card}
      className={mine ? 'played-card ally' : 'played-card enemy'}
      ref={element}
      style={
        at && { left: at.left + at.width / 2, top: at.top + at.height / 2 }
      }
    />
  );
}
