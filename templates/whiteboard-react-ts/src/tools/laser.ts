import type { Point } from '../board/geometry.ts';
import type { Session } from '../board/session.ts';
import type { Tool } from './types.ts';

const point = (s: Session, at: Point) => {
  s.live.myLaser.push({ x: at.x, y: at.y, t: performance.now() });
  s.live.wake();
  s.pointer.move(at.x, at.y, { tag: 'Laser' });
};

export const laserTool: Tool = {
  label: 'Laser',
  key: 'L',
  icon: 'M10 12a2 2 0 1 0 4 0a2 2 0 1 0-4 0M12 3v3M12 18v3M3 12h3M18 12h3M5.6 5.6l2.1 2.1M16.3 16.3l2.1 2.1',
  cursor: 'crosshair',
  down(s, { at }) {
    point(s, at);
    return {
      move: ({ at }) => point(s, at),
      up() {},
      cancel() {},
    };
  },
};
