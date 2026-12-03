import './art.css';

const RAIL =
  '17,5 56,5 60,9 90,9 94,5 133,5 145,17 145,96 141,100 141,124 145,128 145,207 133,219 94,219 90,215 60,215 56,219 17,219 5,207 5,128 9,124 9,100 5,96 5,17';
const EDGE = '14,.5 136,.5 149.5,14 149.5,210 136,223.5 14,223.5 .5,210 .5,14';

const FACE =
  'M22 16H128L134 22V40L128 46H97L93 50H57L53 46H22L16 40V22Z' +
  'M16 96V62L24 54H49L53 58H97L101 54H126L134 62V96M134 128V160L126 168H24L16 160V128' +
  'M16 178L20 174H130L134 178V192L130 196H20L16 192Z' +
  'M16 207H21M129 207H134';
const BACK =
  'M22 16H128L134 22V40L128 46H97L93 50H57L53 46H22L16 40V22Z' +
  'M22 208H128L134 202V184L128 178H97L93 174H57L53 178H22L16 184V202Z' +
  'M16 96V62L24 54H49L53 58H97L101 54H126L134 62V96M134 128V162L126 170H101L97 166H53L49 170H24L16 162V128' +
  'M75 25L81 31L75 37L69 31ZM38 31H62M88 31H112' +
  'M75 187L81 193L75 199L69 193ZM38 193H62M88 193H112';

function weightBars(weight: number) {
  return Array.from({ length: weight }, (_, index) => {
    const y = 112 + (index - (weight - 1) / 2) * 5;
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
  return (
    <svg className="card-frame" viewBox="0 0 150 224" aria-hidden="true">
      <polygon className="frame-edge" points={EDGE} />
      <polygon className="frame-rail" points={RAIL} />
      <polygon className="frame-channel" points={RAIL} />
      <path className="frame-line" d={back ? BACK : FACE} />
      {weight !== undefined && (
        <path className="frame-line bars" d={weightBars(weight)} />
      )}
    </svg>
  );
}
