import './art.css';

export function EnergyCrystal() {
  return (
    <svg className="icon" viewBox="0 0 24 24" aria-hidden="true">
      <polygon className="icon-body" points="12,1 20,8 20,16 12,23 4,16 4,8" />
      <path className="icon-facets" d="M4 8L12 11L20 8M12 11V23" />
    </svg>
  );
}

export function AttackMark() {
  return (
    <svg className="icon" viewBox="0 0 24 24" aria-hidden="true">
      <polygon
        className="icon-outline"
        points="12,0 15.5,6 23,5 19,12 23,19 15.5,18 12,24 8.5,18 1,19 5,12 1,5 8.5,6"
      />
      <polygon
        className="icon-shine"
        points="12,0 15.5,6 23,5 19,12 5,12 1,5 8.5,6"
      />
    </svg>
  );
}

export function HullPlate({ damaged }: { damaged?: boolean }) {
  return (
    <svg className="icon" viewBox="0 0 24 24" aria-hidden="true">
      <polygon
        className="icon-outline"
        points="5,1 19,1 23,5 23,15 12,23 1,15 1,5"
      />
      <polygon className="icon-shine" points="5,1 19,1 23,5 23,10 1,10 1,5" />
      {damaged && (
        <path className="icon-outline" d="M18 1L15.5 5.5L19.5 8L17.5 11" />
      )}
    </svg>
  );
}
