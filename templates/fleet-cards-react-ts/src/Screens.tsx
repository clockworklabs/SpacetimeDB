import type { Timestamp } from 'spacetimedb';
import { MothershipArt } from './art/Motherships';
import { CardCode } from '../spacetimedb/src/codes';
import { ShipArt } from './art/Ships';
import { useTimeLeft } from './board/useTimeLeft';

export function Lockup({ hidden }: { hidden?: boolean }) {
  return (
    <div className={hidden ? 'lockup hidden' : 'lockup'}>
      <div className="lockup-fleet" aria-hidden="true">
        <span className="escort outer">
          <ShipArt card={CardCode.LaserScout} />
        </span>
        <span className="escort inner">
          <ShipArt card={CardCode.MissileFrigate} />
        </span>
        <span className="flagship">
          <MothershipArt />
        </span>
        <span className="escort inner right">
          <ShipArt card={CardCode.ArmoredCruiser} />
        </span>
        <span className="escort outer right">
          <ShipArt card={CardCode.Sniper} />
        </span>
      </div>
      <h1 className="title">
        Fleet <span>Cards</span>
      </h1>
    </div>
  );
}

export function Radar({ deadline }: { deadline: Timestamp }) {
  const seconds = Math.ceil(useTimeLeft(deadline) / 1000);
  return (
    <div className="radar">
      <span className="radar-sweep" />
      <span className="radar-blip" />
      <span className="radar-value">{seconds}</span>
    </div>
  );
}
