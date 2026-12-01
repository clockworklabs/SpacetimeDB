import type { ReactNode } from 'react';
import './art.css';

// Spells are drawn on the same 120 x 120 grid as the ships in Ships.tsx and
// with the same colour classes. On a spell card the lamps and the exhaust
// take the card's trim colour (see `.spell-art` in art.css), and two more
// classes are used:
//   heat    the hot centre of a blast or a weld
//   shock   a blast's shock wave

function Mirrored({ children }: { children: ReactNode }) {
  return (
    <>
      <g>{children}</g>
      <g transform="matrix(-1 0 0 1 120 0)">{children}</g>
    </>
  );
}

function MissileStrike() {
  return (
    <>
      <Mirrored>
        {/* Wing missile, a little behind the lead one */}
        <ellipse className="burn" cx="29" cy="103" rx="3.5" ry="9" />
        <polygon className="p3" points="25,82 19,94 19,99 25,96" />
        <polygon className="p3" points="33,82 39,94 39,99 33,96" />
        <polygon className="p2" points="25,60 33,60 34,97 24,97" />
        <polygon className="lamp" points="29,43 33,60 25,60" />
        <path className="seam" d="M24.5 76H33.5" />
      </Mirrored>
      <ellipse className="burn" cx="60" cy="103" rx="6" ry="13" />
      <Mirrored>
        <polygon className="p3" points="53,74 41,92 41,100 53,94" />
        <polygon className="p2" points="54,44 47,54 54,57" />
      </Mirrored>
      <polygon className="p1" points="54,34 66,34 67.5,94 52.5,94" />
      {/* Warhead */}
      <polygon className="lamp" points="60,6 64.5,20 66,34 54,34 55.5,20" />
      <polygon className="glint" points="60,13 62,22 58,22" />
      <rect className="p4" x="53.6" y="38" width="12.8" height="5" />
      <path className="seam" d="M53 72H67M60 72V94" />
      <polygon className="p4" points="55,94 65,94 63.5,100 56.5,100" />
    </>
  );
}

function FlakBurst() {
  return (
    <>
      <circle className="shock" cx="60" cy="60" r="48" />
      <polygon
        className="lamp"
        points="60,24 66.5,44.3 84,36 75.7,53.5 96,60 75.7,66.5 84,84 66.5,75.7 60,96 53.5,75.7 36,84 44.3,66.5 24,60 44.3,53.5 36,36 53.5,44.3"
      />
      <polygon
        className="heat"
        points="60,41 65,55 79,60 65,65 60,79 55,65 41,60 55,55"
      />
      <circle className="glint" cx="60" cy="60" r="5" />
      {/* Shrapnel thrown clear of the blast */}
      <Mirrored>
        <polygon className="p2" points="20,20 29,16 33,26 24,31" />
        <polygon className="p3" points="8,55 16,50 19,60 12,65" />
        <polygon className="p2" points="22,90 31,86 35,96 26,102" />
        <polygon className="p3" points="44,10 50,8 51,16 46,18" />
        <path className="charge" d="M38 38L33 31M24 60H21M38 82L34 87" />
      </Mirrored>
      <polygon className="p3" points="57,104 64,105 62,113 56,111" />
    </>
  );
}

function RepairDrones() {
  return (
    <>
      {/* A cracked hull plate with a patch going on */}
      <polygon className="p3" points="28,74 92,74 100,108 20,108" />
      <path className="seam" d="M40 74L44 84L38 94L42 108M20 100H100" />
      <polygon className="p1" points="50,80 72,78 74,98 52,100" />
      <circle className="rivet" cx="54.5" cy="84" r="1.2" />
      <circle className="rivet" cx="69" cy="82.5" r="1.2" />
      <circle className="rivet" cx="70" cy="94" r="1.2" />
      <circle className="rivet" cx="56" cy="95.5" r="1.2" />
      <Mirrored>
        {/* Drone with a welding arm */}
        <polygon className="gun" points="40,50 53,68 49,71 36,54" />
        <path className="charge" d="M51 70L57 77" />
        <polygon
          className="p1"
          points="24,30 38,30 44,36 44,48 38,54 24,54 18,48 18,36"
        />
        <polygon className="p2" points="31,30 38,30 44,36 44,42 31,42" />
        <polygon className="p3" points="20,28 26,22 36,22 42,28" />
        <circle className="p4" cx="31" cy="43" r="6.5" />
        <circle className="lamp" cx="31" cy="43" r="3.8" />
        <circle className="glint" cx="29.8" cy="41.8" r="1.2" />
      </Mirrored>
      {/* The weld */}
      <polygon
        className="heat"
        points="60,68 62.5,75.5 70,78 62.5,80.5 60,88 57.5,80.5 50,78 57.5,75.5"
      />
      <circle className="glint" cx="60" cy="78" r="2.6" />
      <polygon
        className="lamp"
        points="56,8 64,8 64,16 72,16 72,24 64,24 64,32 56,32 56,24 48,24 48,16 56,16"
      />
    </>
  );
}

// Like the ships, spell art is looked up by the name the server sends.
const SPELLS: Record<string, () => ReactNode> = {
  'Missile Strike': MissileStrike,
  'Flak Burst': FlakBurst,
  'Repair Drones': RepairDrones,
};

// A spell added on the server without art here still gets a drawing.
function UnknownSpell() {
  return (
    <>
      <circle className="shock" cx="60" cy="60" r="44" />
      <polygon className="lamp" points="60,22 76,60 60,98 44,60" />
      <polygon className="heat" points="60,42 68,60 60,78 52,60" />
    </>
  );
}

export function SpellArt({ name }: { name: string }) {
  const Drawing = SPELLS[name] ?? UnknownSpell;
  return (
    <svg
      className="ship-art spell-art"
      viewBox="0 0 120 120"
      aria-hidden="true"
    >
      <Drawing />
    </svg>
  );
}
