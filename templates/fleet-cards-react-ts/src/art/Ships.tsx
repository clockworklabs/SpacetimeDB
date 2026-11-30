import type { ReactNode } from 'react';
import './art.css';

// Every ship is drawn top-down on a 120 x 120 grid with its nose pointing up.
// Shapes take their colours from CSS classes (see art.css), so the same
// drawing serves both sides:
//   p1..p4  hull plates, lightest to darkest
//   gun     weapon metal
//   glass   cockpit glass
//   lamp    running lights, in the side's colour
//   burn    engine exhaust
//   field   shield emitters
//   seam    panel lines

// Draws its children twice: once as given and once flipped left to right,
// so each ship only needs its left half spelled out.
function Mirrored({ children }: { children: ReactNode }) {
  return (
    <>
      <g>{children}</g>
      <g transform="matrix(-1 0 0 1 120 0)">{children}</g>
    </>
  );
}

function ScrapDrone() {
  return (
    <>
      <ellipse className="burn" cx="60" cy="97" rx="6" ry="11" />
      <Mirrored>
        {/* Grabber arm */}
        <polygon
          className="p2"
          points="44,60 29,52 24,36 30,24 37,28 33,37 37,46 47,50"
        />
        <polygon className="p3" points="30,24 35,14 40,22 37,28" />
        <polygon className="p3" points="41,70 33,73 33,88 41,90" />
      </Mirrored>
      <polygon
        className="p1"
        points="50,44 70,44 80,54 80,74 70,84 50,84 40,74 40,54"
      />
      {/* A patch plate welded over the hull */}
      <polygon className="p2" points="60,44 70,44 80,54 80,66 60,66" />
      <path className="seam" d="M40 66H60M60 66V84M47 77H55" />
      <circle className="rivet" cx="65" cy="49" r="1.1" />
      <circle className="rivet" cx="75" cy="60" r="1.1" />
      <circle className="rivet" cx="65" cy="61" r="1.1" />
      <polygon className="p4" points="53,84 67,84 65,92 55,92" />
      <path className="seam" d="M72 47L81 33" />
      <circle className="lamp" cx="81" cy="33" r="2.2" />
      <circle className="p4" cx="55" cy="57" r="7.5" />
      <circle className="lamp" cx="55" cy="57" r="4.2" />
      <circle className="glint" cx="53.6" cy="55.6" r="1.3" />
    </>
  );
}

function LaserScout() {
  return (
    <>
      <ellipse className="burn" cx="60" cy="104" rx="4" ry="12" />
      <Mirrored>
        <polygon className="p2" points="55,60 31,86 31,95 43,90 55,84" />
        <polygon className="lamp" points="31,86 27,82 27,97 31,95" />
        <path className="seam" d="M50 68L38 88" />
        <polygon className="p3" points="56,38 46,48 56,48" />
      </Mirrored>
      {/* Laser emitter */}
      <rect className="gun" x="58.4" y="6" width="3.2" height="14" />
      <circle className="lamp" cx="60" cy="6" r="3" />
      <circle className="glint" cx="60" cy="6" r="1.2" />
      <polygon
        className="p1"
        points="60,16 64.5,32 67,62 67,90 63,98 57,98 53,90 53,62 55.5,32"
      />
      <polygon
        className="glass"
        points="60,34 63.5,45 62.5,57 57.5,57 56.5,45"
      />
      <path className="seam" d="M53 68H67M60 68V92" />
      <polygon className="p4" points="56,97 64,97 63,103 57,103" />
    </>
  );
}

function ShotgunCorvette() {
  return (
    <>
      <Mirrored>
        <ellipse className="burn" cx="48" cy="103" rx="5" ry="9" />
        {/* Outer barrel, splayed outwards */}
        <polygon className="gun" points="43,44 30,19 36,16 50,42" />
        <polygon className="p4" points="28,20 37,15 35,10 26,15" />
      </Mirrored>
      <rect className="gun" x="56.5" y="10" width="7" height="34" />
      <rect className="p4" x="55" y="6" width="10" height="6" />
      <polygon className="p3" points="38,40 82,40 87,51 33,51" />
      <Mirrored>
        <polygon className="p2" points="34,51 23,63 23,85 34,93 45,93 45,51" />
        <rect className="lamp" x="25.5" y="67" width="3" height="11" />
        <polygon className="p4" points="43,95 53,95 52,101 44,101" />
      </Mirrored>
      <polygon className="p1" points="45,51 75,51 80,71 76,97 44,97 40,71" />
      <polygon className="glass" points="54,58 66,58 68,68 52,68" />
      <path className="seam" d="M42 78H78M60 78V97M38 44H82" />
    </>
  );
}

function ShieldTender() {
  return (
    <>
      <ellipse className="burn" cx="60" cy="102" rx="7" ry="9" />
      {/* Shield emitter ring */}
      <circle className="ring-edge" cx="60" cy="56" r="35" />
      <circle className="ring" cx="60" cy="56" r="35" />
      <Mirrored>
        <polygon className="p3" points="48,50 27,42 25,49 48,60" />
        <polygon className="p3" points="48,66 28,74 31,80 48,74" />
        <circle className="p4" cx="29" cy="34" r="5.5" />
        <circle className="field" cx="29" cy="34" r="3" />
        <circle className="p4" cx="31" cy="80" r="5.5" />
        <circle className="field" cx="31" cy="80" r="3" />
      </Mirrored>
      <polygon
        className="p1"
        points="60,24 72,33 77,56 72,85 65,95 55,95 48,85 43,56 48,33"
      />
      <polygon className="glass" points="55.5,30 64.5,30 66.5,39 53.5,39" />
      <path className="seam" d="M47 74H73M60 74V94" />
      <circle className="p4" cx="60" cy="56" r="11" />
      <circle className="field" cx="60" cy="56" r="7.5" />
      <circle className="glint" cx="60" cy="56" r="3" />
      <polygon className="p4" points="54,94 66,94 64,100 56,100" />
    </>
  );
}

function MissileFrigate() {
  return (
    <>
      <Mirrored>
        <ellipse className="burn" cx="54" cy="108" rx="4" ry="9" />
        {/* Missile pod with two warheads showing */}
        <polygon className="lamp" points="22.5,41 26.5,29 30.5,41" />
        <polygon className="lamp" points="31.5,41 35.5,29 39.5,41" />
        <rect className="p2" x="21" y="40" width="20" height="47" />
        <path className="seam" d="M21 52H41M21 64H41M21 76H41M31 40V87" />
        <polygon className="p3" points="41,54 49,52 49,71 41,73" />
        <polygon className="p4" points="50,99 58,99 57,105 51,105" />
      </Mirrored>
      <polygon
        className="p1"
        points="60,10 68,25 72,50 72,92 66,101 54,101 48,92 48,50 52,25"
      />
      <polygon className="glass" points="56,30 64,30 66,44 54,44" />
      <polygon className="p2" points="53,56 67,56 67,82 53,82" />
      <path className="seam" d="M53 69H67M48 88H72" />
      <circle className="lamp" cx="60" cy="62.5" r="1.8" />
      <circle className="lamp" cx="60" cy="75.5" r="1.8" />
    </>
  );
}

function Sniper() {
  return (
    <>
      <ellipse className="burn" cx="60" cy="113" rx="4" ry="7" />
      <Mirrored>
        <polygon className="p2" points="52,86 29,102 29,109 52,100" />
        <rect className="lamp" x="26" y="101" width="3" height="9" />
        <polygon className="p3" points="52,70 39,77 39,84 52,81" />
        <polygon className="p3" points="56,48 50,55 50,66 56,66" />
      </Mirrored>
      {/* Long rail barrel */}
      <rect className="gun" x="57.4" y="6" width="5.2" height="62" />
      <rect className="p4" x="55" y="3" width="10" height="7" />
      <rect className="p3" x="56" y="24" width="8" height="3.4" />
      <rect className="p3" x="56" y="40" width="8" height="3.4" />
      <path className="charge" d="M60 11V22M60 29V38M60 45V60" />
      <polygon
        className="p1"
        points="54,62 66,62 70,74 70,99 64,109 56,109 50,99 50,74"
      />
      <path className="seam" d="M50 90H70" />
      <circle className="p4" cx="60" cy="77" r="6.2" />
      <circle className="glass" cx="60" cy="77" r="4" />
      <circle className="glint" cx="58.8" cy="75.8" r="1.1" />
    </>
  );
}

function ArmoredCruiser() {
  return (
    <>
      <ellipse className="burn" cx="60" cy="113" rx="7" ry="7" />
      <Mirrored>
        <ellipse className="burn" cx="42" cy="110" rx="5" ry="7" />
        {/* Side armour slab */}
        <polygon className="p2" points="35,28 16,44 11,84 21,101 37,101" />
        <polygon className="p3" points="30,41 21,50 18,80 30,87" />
        <circle className="rivet" cx="24" cy="54" r="1.1" />
        <circle className="rivet" cx="22" cy="76" r="1.1" />
        <rect className="lamp" x="12.5" y="60" width="3" height="14" />
      </Mirrored>
      <polygon
        className="p1"
        points="48,9 72,9 84,26 88,60 84,100 72,108 48,108 36,100 32,60 36,26"
      />
      <polygon className="p2" points="48,9 72,9 79,24 41,24" />
      <polygon className="p2" points="50,33 70,33 75,60 70,93 50,93 45,60" />
      <polygon className="glass" points="54,38 66,38 68,48 52,48" />
      <path className="seam" d="M33 60H45M75 60H87M41 24H79M50 82H70" />
      <Mirrored>
        <rect className="gun" x="39.8" y="52" width="2.6" height="14" />
        <circle className="p3" cx="41" cy="70" r="5" />
      </Mirrored>
      <rect className="gun" x="56" y="54" width="2.8" height="14" />
      <rect className="gun" x="61.2" y="54" width="2.8" height="14" />
      <circle className="p3" cx="60" cy="71" r="7" />
      <circle className="lamp" cx="60" cy="71" r="2.2" />
    </>
  );
}

function Bomber() {
  return (
    <>
      <Mirrored>
        <ellipse className="burn" cx="41" cy="102" rx="5" ry="9" />
        <ellipse className="burn" cx="27" cy="97" rx="4" ry="7" />
        {/* Wing */}
        <polygon className="p2" points="56,30 20,62 4,66 4,81 24,91 56,93" />
        <polygon className="p1" points="56,30 20,62 24,69 56,43" />
        <polygon className="lamp" points="4,66 8,65 8,83 4,81" />
        <rect className="p3" x="36" y="71" width="10" height="27" />
        <rect className="p3" x="23" y="76" width="8" height="18" />
        <path className="seam" d="M12 70L33 62" />
        {/* Bomb on a wing pylon */}
        <ellipse className="lamp" cx="18" cy="76" rx="3" ry="6" />
      </Mirrored>
      <polygon
        className="p1"
        points="60,14 70,28 72,60 70,96 60,105 50,96 48,60 50,28"
      />
      <polygon className="glass" points="60,20 66,30 66,38 54,38 54,30" />
      {/* Open bomb bay */}
      <rect className="p4" x="53" y="47" width="14" height="42" />
      <circle className="lamp" cx="60" cy="55" r="4.6" />
      <circle className="lamp" cx="60" cy="68" r="4.6" />
      <circle className="lamp" cx="60" cy="81" r="4.6" />
      <path className="seam" d="M55.4 55H64.6M55.4 68H64.6M55.4 81H64.6" />
    </>
  );
}

// The server sends each card's name, so the art is looked up by name.
const SHIPS: Record<string, () => ReactNode> = {
  'Scrap Drone': ScrapDrone,
  'Laser Scout': LaserScout,
  'Shotgun Corvette': ShotgunCorvette,
  'Shield Tender': ShieldTender,
  'Missile Frigate': MissileFrigate,
  Sniper: Sniper,
  'Armored Cruiser': ArmoredCruiser,
  Bomber: Bomber,
};

// A card added on the server without art here still gets a drawing.
function UnknownShip() {
  return (
    <>
      <ellipse className="burn" cx="60" cy="100" rx="5" ry="10" />
      <polygon className="p1" points="60,18 78,84 60,94 42,84" />
      <polygon className="glass" points="60,40 65,56 55,56" />
    </>
  );
}

export function ShipArt({ name }: { name: string }) {
  const Drawing = SHIPS[name] ?? UnknownShip;
  return (
    <svg className="ship-art" viewBox="0 0 120 120" aria-hidden="true">
      <Drawing />
    </svg>
  );
}
