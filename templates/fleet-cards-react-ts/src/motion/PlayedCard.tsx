import { useLayoutEffect, useRef } from 'react';
import { LooseCard, type CardLook } from '../Cards';
import {
  calm,
  centreOf,
  drawnAt,
  fireBolt,
  IMPACT_MS,
  type Box,
} from './animate';

// A card that has just been played, drawn over the board so that both
// players see what it was and where it went.
//
// An enemy card comes out of the enemy's hand and is held up large on the
// enemy's side until it takes effect. Your own card starts where you let go
// of it, at `at`. Once `resolved`, a ship card flies to the ship it became
// and shrinks into it; a spell sends a streak of light to everything it
// hits and then fades. `aim` gives the boxes of those targets on screen.
export function PlayedCard({
  card,
  mine,
  at,
  resolved,
  aim,
}: {
  card: CardLook;
  mine: boolean;
  at?: Box;
  resolved: boolean;
  aim: () => Box[];
}) {
  const element = useRef<HTMLSpanElement>(null);
  // The effect that sends the card off only runs when `resolved` changes,
  // so it reaches the latest `aim` through a ref. This effect comes first,
  // so the ref is up to date by then.
  const latestAim = useRef(aim);
  useLayoutEffect(() => {
    latestAim.current = aim;
  });
  const kind = card.kind.tag;

  // Where the card lies before any animation moves it.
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

  // An enemy card arrives from the fan of card backs in the enemy's plate.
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

  // The card is sent off once, whatever happens to `resolved` afterwards.
  const sentOff = useRef(false);
  useLayoutEffect(() => {
    if (!resolved || sentOff.current) return;
    sentOff.current = true;
    const el = element.current!;
    const targets = latestAim.current();
    if (kind === 'Ship' && targets[0] && !calm()) {
      // Fly to the ship and shrink to less than half size, then fade out as
      // the ship lands.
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
      );
    } else {
      const layer = el.closest<HTMLElement>('.board');
      if (kind !== 'Ship' && layer) {
        const tone = card.harm ? 'var(--red)' : 'var(--green)';
        for (const target of targets) {
          fireBolt(layer, el.getBoundingClientRect(), target, tone);
        }
      }
      el.animate([{ opacity: 1, offset: 0.4 }, { opacity: 0 }], {
        duration: 450,
        fill: 'forwards',
      });
    }
  }, [resolved, kind, card.harm]);

  return (
    <LooseCard
      card={card}
      className={mine ? 'played-card ally' : 'played-card enemy'}
      ref={element}
      // Your own card is centred on where it was let go.
      style={
        at && { left: at.left + at.width / 2, top: at.top + at.height / 2 }
      }
    />
  );
}
