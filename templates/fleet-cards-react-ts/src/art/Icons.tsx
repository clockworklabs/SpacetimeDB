import './art.css';

// Small shapes that sit behind a number or fill a meter. They are drawn in
// `currentColor`, so CSS decides the colour.

// Energy: a cut crystal.
export function EnergyCrystal() {
  return (
    <svg className="icon" viewBox="0 0 24 24" aria-hidden="true">
      <polygon className="icon-body" points="12,1 20,8 20,16 12,23 4,16 4,8" />
      <polygon className="icon-shade" points="12,1 12,23 4,16 4,8" />
      <path className="icon-line" d="M4 8L12 11L20 8M12 11V23" />
    </svg>
  );
}

// Attack: a weapon burst.
export function AttackMark() {
  return (
    <svg className="icon" viewBox="0 0 24 24" aria-hidden="true">
      <polygon
        className="icon-body"
        points="12,0 15.5,6 23,5 19,12 23,19 15.5,18 12,24 8.5,18 1,19 5,12 1,5 8.5,6"
      />
      <polygon
        className="icon-shade"
        points="12,0 12,24 8.5,18 1,19 5,12 1,5 8.5,6"
      />
    </svg>
  );
}

// Hull: an armour plate. It cracks once the ship has taken damage.
export function HullPlate({ damaged }: { damaged?: boolean }) {
  return (
    <svg className="icon" viewBox="0 0 24 24" aria-hidden="true">
      <polygon
        className="icon-body"
        points="5,1 19,1 23,5 23,15 12,23 1,15 1,5"
      />
      <polygon className="icon-shade" points="5,1 12,1 12,23 1,15 1,5" />
      {damaged && (
        <path className="icon-crack" d="M18 1L15.5 5.5L19.5 8L17.5 11" />
      )}
    </svg>
  );
}

// Shield: a hexagonal field drawn around a ship.
export function ShieldField() {
  return (
    <svg className="shield-field" viewBox="0 0 100 100" aria-hidden="true">
      <polygon
        className="shield-wall"
        points="50,3 91,26.5 91,73.5 50,97 9,73.5 9,26.5"
      />
      <path
        className="shield-cells"
        d="M50 3V20M91 26.5L76 35M91 73.5L76 65M50 97V80M9 73.5L24 65M9 26.5L24 35M50 20L76 35V65L50 80L24 65V35Z"
      />
    </svg>
  );
}
