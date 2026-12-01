import type { Timestamp } from 'spacetimedb';
import { MothershipArt } from './art/Motherships';
import { ShipArt } from './art/Ships';
import { useTimeLeft } from './useTimeLeft';

// The game's title, under your mothership and four of its escorts. When
// `hidden`, it is not shown but still takes up its room.
export function Lockup({ hidden }: { hidden?: boolean }) {
  return (
    <div className={hidden ? 'lockup hidden' : 'lockup'}>
      <div className="lockup-fleet" aria-hidden="true">
        <span className="escort outer left">
          <ShipArt name="Laser Scout" />
        </span>
        <span className="escort inner left">
          <ShipArt name="Missile Frigate" />
        </span>
        <span className="flagship">
          <MothershipArt />
        </span>
        <span className="escort inner right">
          <ShipArt name="Armored Cruiser" />
        </span>
        <span className="escort outer right">
          <ShipArt name="Sniper" />
        </span>
      </div>
      <h1 className="title">
        Fleet <span>Cards</span>
      </h1>
    </div>
  );
}

// A radar that sweeps while the server looks for an opponent, with the
// seconds left until the computer takes the seat.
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
