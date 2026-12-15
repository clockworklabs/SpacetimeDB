import type { LucideIcon } from 'lucide-react';

export function Orbit({ icon: Icon }: { icon: LucideIcon }) {
  return (
    <svg className="orbit" viewBox="0 0 156 102" fill="none" aria-hidden="true">
      <g stroke="currentColor">
        <circle cx="78" cy="51" r="45" strokeDasharray="2 5" opacity=".36" />
        <circle
          cx="78"
          cy="51"
          r="34"
          fill="currentColor"
          fillOpacity=".09"
          strokeOpacity=".4"
        />
        <ellipse
          cx="78"
          cy="51"
          rx="75"
          ry="20"
          transform="rotate(-24 78 51)"
          opacity=".5"
        />
      </g>
      <g fill="currentColor">
        <circle cx="20" cy="65" r="3" />
        <circle cx="127" cy="77" r="2" />
        <path d="M128 8l2 8 8 2-8 2-2 8-2-8-8-2 8-2zM29 20l1 5 5 1-5 1-1 5-1-5-5-1 5-1z" />
      </g>
      <circle cx="78" cy="51" r="27" fill="var(--surface)" />
      <Icon x="61" y="34" width="34" height="34" strokeWidth={1.6} />
    </svg>
  );
}
