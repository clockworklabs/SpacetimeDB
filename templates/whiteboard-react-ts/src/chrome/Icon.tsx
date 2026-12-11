export const ICONS = {
  leave: 'M15 6l-6 6 6 6',
  link: 'M10 14a4 4 0 0 0 6 0l3-3a4 4 0 0 0-6-6l-1 1M14 10a4 4 0 0 0-6 0l-3 3a4 4 0 0 0 6 6l1-1',
  spotlight:
    'M12 10a2 2 0 1 0 0 4a2 2 0 1 0 0-4M7.8 7.8a6 6 0 0 0 0 8.4M16.2 7.8a6 6 0 0 1 0 8.4M5 5a10 10 0 0 0 0 14M19 5a10 10 0 0 1 0 14',
  export: 'M12 4v11M7 10l5 5 5-5M5 20h14',
  undo: 'M9 14L4 9l5-5M4 9h11a5 5 0 0 1 0 10h-3',
  redo: 'M15 14l5-5-5-5M20 9H9a5 5 0 0 0 0 10h3',
  zoomOut: 'M5 12h14',
  zoomIn: 'M12 5v14M5 12h14',
  fit: 'M4 9V4h5M15 4h5v5M20 15v5h-5M9 20H4v-5',
  react:
    'M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18zM8.5 14a4 4 0 0 0 7 0M9 9.5h.01M15 9.5h.01',
  chat: 'M4 5h16v11H9l-5 4z',
  image: 'M4 5h16v14H4zM4 16l5-5 5 5 2-2 4 4M15 9.5h.01',
  line: 'M5 15c3-6 6 2 9-3s4-2 5-2',
  rect: 'M4 6h16v12H4z',
  frame: 'M7 3v18M17 3v18M3 7h18M3 17h18',
  column: 'M5 3h14v18H5zM8 7h8M8 11h8M8 15h8',
  ellipse: 'M3 12a9 6.5 0 1 0 18 0a9 6.5 0 1 0-18 0',
  menu: 'M4 7h16M4 12h16M4 17h16',
  timer:
    'M12 6a7.5 7.5 0 1 0 0 15a7.5 7.5 0 1 0 0-15zM12 10v3.5l2.5 1.5M9.5 2.5h5',
  stop: 'M7 7l10 10M17 7L7 17',
  vote: 'M4 13h16v7H4zM8 13V6l4-3 4 3v7M10 9l1.5 1.5L14 8',
  plus: 'M12 7v10M7 12h10',
  minus: 'M7 12h10',
} as const;

export const Icon = ({
  d,
  size = 22,
  width = 1.75,
}: {
  d: string;
  size?: number;
  width?: number;
}) => (
  <svg
    aria-hidden="true"
    width={size}
    height={size}
    viewBox="0 0 24 24"
    fill="none"
    stroke="currentColor"
    strokeWidth={width}
    strokeLinecap="round"
    strokeLinejoin="round"
  >
    <path d={d} />
  </svg>
);
