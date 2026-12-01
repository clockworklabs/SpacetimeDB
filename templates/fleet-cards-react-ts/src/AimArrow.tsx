// The arrow drawn from an attacking ship or a spell card to the pointer
// while you drag. It covers the window and lets every pointer event through.
// `locked` is true while the pointer is over a valid target.
export function AimArrow({
  from,
  to,
  locked,
}: {
  from: { x: number; y: number };
  to: { x: number; y: number };
  locked: boolean;
}) {
  // The line bows a little to one side of the straight path.
  const bendX = (from.x + to.x) / 2 + (to.y - from.y) * 0.15;
  const bendY = (from.y + to.y) / 2 - (to.x - from.x) * 0.15;
  return (
    <svg
      className={locked ? 'aim-arrow locked' : 'aim-arrow'}
      aria-hidden="true"
    >
      <defs>
        <marker
          id="aim-head"
          markerHeight="30"
          markerUnits="userSpaceOnUse"
          markerWidth="30"
          orient="auto"
          refX="26"
          refY="15"
        >
          <polygon className="aim-head" points="2,2 30,15 2,28 9,15" />
        </marker>
      </defs>
      <path
        className="aim-line"
        d={`M${from.x} ${from.y}Q${bendX} ${bendY} ${to.x} ${to.y}`}
        markerEnd="url(#aim-head)"
      />
    </svg>
  );
}
