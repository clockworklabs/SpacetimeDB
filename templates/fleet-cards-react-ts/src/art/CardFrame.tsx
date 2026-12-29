import './art.css';

// The line under the picture.
export function CardSeam() {
  return (
    <svg className="card-seam" viewBox="0 0 150 8" aria-hidden="true">
      <path d="M0 7.2H92L101 .8H150" />
    </svg>
  );
}

export function CardFrame() {
  return (
    <svg className="card-frame" viewBox="0 0 150 224" aria-hidden="true">
      <path
        className="frame-edge"
        d="M1.5 1.5H129.5L148.5 20.5V222.5H20.5L1.5 203.5Z"
      />
      <path
        className="frame-accent"
        d="M104 1.5H129.5L148.5 20.5V46M46 222.5H20.5L1.5 203.5V178"
      />
    </svg>
  );
}
