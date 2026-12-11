import './art.css';

// The rail steps in at `middle` on each side: the middle of the card on the
// back, and of the art window on the face.
const railAt = (middle: number) =>
  `17,5 56,5 60,9 90,9 94,5 133,5 145,17 145,${middle - 16} 141,${middle - 12} 141,${middle + 12} 145,${middle + 16} 145,207 133,219 94,219 90,215 60,215 56,219 17,219 5,207 5,${middle + 16} 9,${middle + 12} 9,${middle - 12} 5,${middle - 16} 5,17`;
const EDGE = '14,.5 136,.5 149.5,14 149.5,210 136,223.5 14,223.5 .5,210 .5,14';

const BACK_MIDDLE = 112;
const FACE_MIDDLE = 106;
const FACE =
  'M22 16H128L134 22V40L128 46H97L93 50H57L53 46H22L16 40V22Z' +
  'M16 90V62L24 54H49L53 58H97L101 54H126L134 62V90M134 122V150L126 158H24L16 150V122' +
  'M16 168L20 164H130L134 168V182L130 186H20L16 182Z' +
  'M22 192H128L134 198V202L128 208H22L16 202V198Z';
const BACK =
  'M22 16H128L134 22V40L128 46H97L93 50H57L53 46H22L16 40V22Z' +
  'M22 208H128L134 202V184L128 178H97L93 174H57L53 178H22L16 184V202Z' +
  'M16 96V62L24 54H49L53 58H97L101 54H126L134 62V96M134 128V162L126 170H101L97 166H53L49 170H24L16 162V128' +
  'M75 25L81 31L75 37L69 31ZM38 31H62M88 31H112' +
  'M75 187L81 193L75 199L69 193ZM38 193H62M88 193H112';

function weightBars(weight: number) {
  return Array.from({ length: weight }, (_, index) => {
    const y = FACE_MIDDLE + (index - (weight - 1) / 2) * 5;
    return `M10.5 ${y}H14.5M135.5 ${y}H139.5`;
  }).join('');
}

export function CardFrame({
  back,
  weight,
}: {
  back?: boolean;
  weight?: number;
}) {
  const rail = railAt(back ? BACK_MIDDLE : FACE_MIDDLE);
  return (
    <svg className="card-frame" viewBox="0 0 150 224" aria-hidden="true">
      <polygon className="frame-edge" points={EDGE} />
      <polygon className="frame-rail" points={rail} />
      <polygon className="frame-channel" points={rail} />
      <path className="frame-line" d={back ? BACK : FACE} />
      {weight !== undefined && (
        <path className="frame-line bars" d={weightBars(weight)} />
      )}
    </svg>
  );
}
