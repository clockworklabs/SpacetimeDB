import type { ReactNode } from 'react';
import './art.css';

// The two motherships are different ships, not one ship in two colours:
// yours is a broad carrier, the enemy's is a forked dreadnought. Both are
// drawn nose up on a 240 x 150 grid and use the same colour classes as the
// ships in Ships.tsx.

function Mirrored({ children }: { children: ReactNode }) {
  return (
    <>
      <g>{children}</g>
      <g transform="matrix(-1 0 0 1 240 0)">{children}</g>
    </>
  );
}

function Carrier() {
  return (
    <>
      <ellipse className="burn" cx="120" cy="143" rx="11" ry="7" />
      <Mirrored>
        <ellipse className="burn" cx="90" cy="139" rx="6" ry="8" />
        {/* Hangar arm with a lit flight deck */}
        <polygon
          className="p2"
          points="97,42 40,62 14,96 14,121 44,129 97,121"
        />
        <polygon className="p3" points="93,55 45,72 26,98 35,103 51,81 93,66" />
        <circle className="lamp" cx="82" cy="63" r="1.8" />
        <circle className="lamp" cx="68" cy="68.5" r="1.8" />
        <circle className="lamp" cx="55" cy="75" r="1.8" />
        <circle className="lamp" cx="44" cy="86" r="1.8" />
        <circle className="lamp" cx="36" cy="97" r="1.8" />
        <polygon className="lamp" points="14,96 7,100 7,117 14,121" />
        <polygon className="p4" points="28,108 46,113 46,124 28,119" />
        <path className="charge" d="M31 112.5L43 116" />
        <path className="seam" d="M60 76V125M97 92H60" />
        <polygon className="p3" points="97,100 84,104 84,134 97,136" />
        <circle className="rivet" cx="74" cy="84" r="1.2" />
        <circle className="rivet" cx="74" cy="110" r="1.2" />
      </Mirrored>
      <path className="seam" d="M120 9V1" />
      <circle className="lamp" cx="120" cy="2" r="2" />
      <polygon
        className="p1"
        points="120,8 136,26 144,60 144,120 134,140 106,140 96,120 96,60 104,26"
      />
      <polygon
        className="p2"
        points="120,20 130,34 134,70 130,118 110,118 106,70 110,34"
      />
      <polygon className="glass" points="114,38 126,38 129,52 111,52" />
      <path
        className="seam"
        d="M106 66H134M110 106H130M96 120H106M134 120H144"
      />
      {/* Reactor */}
      <circle className="p4" cx="120" cy="86" r="13" />
      <circle className="lamp" cx="120" cy="86" r="8.5" />
      <circle className="glint" cx="120" cy="86" r="3.6" />
    </>
  );
}

function Dreadnought() {
  return (
    <>
      <ellipse className="burn" cx="120" cy="145" rx="13" ry="6" />
      <Mirrored>
        <ellipse className="burn" cx="92" cy="140" rx="6" ry="8" />
        {/* Swept blade wing */}
        <polygon
          className="p3"
          points="78,60 30,84 8,118 22,120 46,106 80,106"
        />
        <polygon className="p2" points="30,84 16,66 25,92" />
        <polygon className="p2" points="52,73 42,52 46,78" />
        <polygon className="lamp" points="12,116 21,118 42,104 37,99" />
        <path className="seam" d="M58 70V106" />
        {/* Forward prong */}
        <polygon
          className="p2"
          points="105,70 93,4 80,30 71,70 78,106 101,112"
        />
        <polygon className="lamp" points="93,4 105,70 100,70" />
        <path className="seam" d="M74 56H98M77 84H102" />
        <circle className="rivet" cx="84" cy="44" r="1.2" />
        <circle className="rivet" cx="82" cy="96" r="1.2" />
        <polygon className="p4" points="85,128 99,128 97,136 87,136" />
      </Mirrored>
      {/* Main gun charging between the prongs */}
      <circle className="burn" cx="120" cy="28" r="7" />
      <circle className="glint" cx="120" cy="28" r="2.4" />
      <polygon
        className="p1"
        points="120,38 140,57 146,96 138,134 120,143 102,134 94,96 100,57"
      />
      <polygon className="p3" points="120,38 135,53 105,53" />
      <path className="seam" d="M98 110H142M120 110V143" />
      <polygon className="p4" points="120,62 134,83 120,104 106,83" />
      <polygon className="lamp" points="120,69 129,83 120,97 111,83" />
      <polygon className="glint" points="120,77 124,83 120,89 116,83" />
    </>
  );
}

export function MothershipArt({ enemy }: { enemy?: boolean }) {
  return (
    <svg className="mothership-art" viewBox="0 0 240 150" aria-hidden="true">
      {enemy ? <Dreadnought /> : <Carrier />}
    </svg>
  );
}

// The glowing core in the prow of a mothership's hull on the board: your
// carrier's reactor, or the dreadnought's charging gun.
export function MothershipCore({ enemy }: { enemy?: boolean }) {
  return (
    <svg viewBox="0 0 52 52" aria-hidden="true">
      {enemy ? (
        <>
          <polygon className="p2" points="26,1 47,26 26,51 5,26" />
          <polygon className="p4" points="26,7 42,26 26,45 10,26" />
          <polygon className="lamp" points="26,13 35,26 26,39 17,26" />
          <polygon className="glint" points="26,20 30,26 26,32 22,26" />
        </>
      ) : (
        <>
          <polygon className="p2" points="26,1 48,14 48,38 26,51 4,38 4,14" />
          <circle className="p4" cx="26" cy="26" r="17" />
          <circle className="lamp" cx="26" cy="26" r="11" />
          <circle className="glint" cx="26" cy="26" r="4.5" />
        </>
      )}
    </svg>
  );
}
