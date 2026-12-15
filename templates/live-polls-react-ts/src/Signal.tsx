import { useId } from 'react';

export function Signal() {
  const gradient = useId();
  return (
    <svg
      className="signal"
      viewBox="0 0 720 160"
      preserveAspectRatio="none"
      aria-hidden="true"
    >
      <defs>
        <linearGradient id={gradient}>
          <stop stopColor="#4cf490" stopOpacity="0" />
          <stop offset=".38" stopColor="#4cf490" />
          <stop offset=".75" stopColor="#92baff" />
          <stop offset="1" stopColor="#b49aff" stopOpacity="0" />
        </linearGradient>
      </defs>
      <g stroke={`url(#${gradient})`} fill="none" strokeWidth=".85">
        {Array.from({ length: 24 }, (_, i) => (
          <path
            key={i}
            d={`M0 80 C145 80 187 ${118 + i} 280 ${43 + 3 * i} S420 ${195 - 8 * i} 532 85 S650 80 720 78`}
          />
        ))}
      </g>
    </svg>
  );
}
