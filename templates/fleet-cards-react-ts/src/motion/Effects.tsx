import type { CSSProperties } from 'react';
import { Emblem } from '../art/Emblem';
import { PaintedShip } from '../art/Painted';
import type * as Types from '../module_bindings/types';
import { BIG_HIT, PIECES, type Box } from './animate';
import type { Pop } from './useBoardMotion';

// Spark angles, turned a different way for each number.
const SPARKS = [0, 75, 140, 215, 290];
const HEAVY_SPARKS = [0, 40, 95, 140, 190, 235, 280, 325];

export function ShipWreck({
  ship,
  box,
  delay,
}: {
  ship: Types.Ship;
  box: Box;
  delay: number;
}) {
  return (
    <span
      aria-hidden="true"
      className={ship.holo ? 'wreck holo' : 'wreck'}
      style={
        {
          left: box.left,
          top: box.top,
          width: box.width,
          '--delay': `${delay}ms`,
          '--power': Math.min(1, ship.maxHull / 6),
        } as CSSProperties
      }
    >
      <span className="wreck-ship">
        <Emblem
          seed={ship.name}
          hull={0}
          maxHull={ship.maxHull}
          holo={ship.holo}
        >
          <PaintedShip card={ship.definitionId} />
        </Emblem>
      </span>
      <span className="wreck-glow" />
      <span className="wreck-burst" />
      <span className="wreck-shock" />
      {PIECES.map(({ x, y, turn }, index) => (
        <span
          className="wreck-piece"
          key={index}
          style={
            { '--x': x, '--y': y, '--turn': `${turn}deg` } as CSSProperties
          }
        />
      ))}
    </span>
  );
}

export function DamagePops({ pops }: { pops: Pop[] }) {
  return pops.map(({ key, x, y, kind, amount, delay }) => (
    <span
      aria-hidden="true"
      className={`pop ${kind.toLowerCase()}${kind === 'Damage' && amount >= BIG_HIT ? ' big' : ''}`}
      key={key}
      style={
        {
          left: x,
          top: y,
          '--delay': `${delay}ms`,
          '--spin': `${(key * 67) % 360}deg`,
        } as CSSProperties
      }
    >
      <span className="pop-burst" />
      {kind === 'Damage' &&
        (amount >= BIG_HIT ? HEAVY_SPARKS : SPARKS).map(turn => (
          <span
            className="pop-spark"
            key={turn}
            style={
              {
                '--turn': `${turn + ((key * 47) % 360)}deg`,
              } as CSSProperties
            }
          />
        ))}
      <span className="pop-number">
        {kind === 'Damage'
          ? `-${amount}`
          : kind === 'Boost'
            ? `+${amount}/+${amount}`
            : `+${amount}`}
      </span>
    </span>
  ));
}
